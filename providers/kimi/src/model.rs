//! The agent file and `.kimi-code/mcp.json` read back into what Escadre writes (M8 spec §8.9, M7
//! §4): `normalize` renders what fits, and `list` turns it back into an agent and names what
//! doesn't. A parse error gives a line and a column, never text from the file.

use std::collections::BTreeMap;

use escadre_provider::ToolSpec;
use escadre_provider::kit::import::instruction_body;
use escadre_provider::kit::skills::{node_end, split_front_matter};
use saphyr_parser::{Event, Parser, ScalarStyle};
use serde_json::{Map, Value as Json};

use crate::agent_file::{self, flow, is_kimi_name, quote};
use crate::tools;

/// Where a file that doesn't parse goes wrong, 1-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Invalid {
    pub line: usize,
    pub column: usize,
}

/// The agent file's front matter keys, in the order Escadre writes them (§8.3).
pub(crate) const KEYS: [&str; 5] = [
    "name",
    "description",
    "tools",
    "disallowedTools",
    "subagents",
];

/// A front matter value, in the shapes the agent file's keys take.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Value {
    /// A scalar other than a plain null.
    Text(String),
    /// A sequence of such scalars.
    List(Vec<String>),
    /// A plain null: empty, `~`, `null`.
    Null,
    /// Anything else: a map, a nested sequence, an alias.
    Other,
}

impl Value {
    /// The items of a list key, in either form Kimi's `parseStringList` accepts: a sequence, or
    /// a string of items separated by commas (each trimmed, empty ones dropped). `None` for
    /// anything else, a blank string included, since what Kimi makes of one isn't verified.
    pub(crate) fn items(&self) -> Option<Vec<String>> {
        match self {
            Value::List(items) => Some(items.clone()),
            Value::Text(text) if !text.trim().is_empty() => Some(
                text.split(',')
                    .map(str::trim)
                    .filter(|item| !item.is_empty())
                    .map(String::from)
                    .collect(),
            ),
            _ => None,
        }
    }

    /// The text of a scalar that isn't blank.
    pub(crate) fn text(&self) -> Option<&str> {
        match self {
            Value::Text(text) if !text.trim().is_empty() => Some(text),
            _ => None,
        }
    }
}

/// An agent file as written.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AgentFile {
    /// The front matter's keys in file order; `None` without front matter, or with one that
    /// isn't a mapping of names.
    pub keys: Option<Vec<(String, Value)>>,
    /// What follows the front matter and the blank line after it.
    pub body: String,
}

impl AgentFile {
    /// The last value of `key`.
    pub(crate) fn get(&self, key: &str) -> Option<&Value> {
        let keys = self.keys.as_deref().unwrap_or_default();
        keys.iter().rev().find(|(k, _)| k == key).map(|(_, v)| v)
    }

    /// The role: the body without Escadre's instruction header (M7's instruction rule).
    pub(crate) fn role(&self) -> String {
        instruction_body(&self.body).to_string()
    }
}

/// Reads an agent file: the YAML between a first line `---` and the next `---` line, with
/// `saphyr-parser`, then the body.
pub(crate) fn agent_file(text: &str) -> Result<AgentFile, Invalid> {
    let Some((yaml, rest)) = split_front_matter(text) else {
        return Ok(AgentFile {
            keys: None,
            body: text.to_string(),
        });
    };
    Ok(AgentFile {
        keys: front_matter(yaml)?,
        body: rest.strip_prefix('\n').unwrap_or(rest).to_string(),
    })
}

/// The top-level keys of `yaml` with their values: `None` when it holds anything but one
/// mapping whose keys are scalars.
fn front_matter(yaml: &str) -> Result<Option<Vec<(String, Value)>>, Invalid> {
    let mut events = Vec::new();
    for next in Parser::new_from_str(yaml) {
        match next {
            Ok((Event::StreamEnd, _)) => break,
            Ok((Event::StreamStart | Event::DocumentStart(_) | Event::DocumentEnd, _)) => {}
            Ok((event, _)) => events.push(event),
            // YAML line 1 is line 2 of the file.
            Err(e) => {
                return Err(Invalid {
                    line: e.marker().line() + 1,
                    column: e.marker().col() + 1,
                });
            }
        }
    }
    if events.is_empty() {
        return Ok(Some(Vec::new()));
    }
    if !matches!(events[0], Event::MappingStart(..)) || node_end(&events, 0) != events.len() {
        return Ok(None);
    }
    let mut keys = Vec::new();
    let mut at = 1;
    while at < events.len() && !matches!(events[at], Event::MappingEnd) {
        let Event::Scalar(key, ..) = &events[at] else {
            return Ok(None);
        };
        let value_at = node_end(&events, at);
        keys.push((key.to_string(), value(&events, value_at)));
        at = node_end(&events, value_at);
    }
    Ok(Some(keys))
}

/// The value of the node that starts at `at`.
fn value(events: &[Event], at: usize) -> Value {
    match events.get(at) {
        Some(Event::Scalar(text, ScalarStyle::Plain, ..))
            if matches!(text.as_ref(), "" | "~" | "null" | "Null" | "NULL") =>
        {
            Value::Null
        }
        // A boolean or a number to YAML's core schema, which Kimi wouldn't read as a string.
        Some(Event::Scalar(text, ScalarStyle::Plain, ..)) if not_a_string(text) => Value::Other,
        Some(Event::Scalar(text, ..)) => Value::Text(text.to_string()),
        Some(Event::SequenceStart(..)) => {
            let items: Option<Vec<String>> = (at + 1..node_end(events, at) - 1)
                .map(|i| match value(events, i) {
                    Value::Text(text) => Some(text),
                    _ => None,
                })
                .collect();
            items.map_or(Value::Other, Value::List)
        }
        _ => Value::Other,
    }
}

/// Whether YAML's core schema reads the plain scalar `text` as a boolean or a number:
/// `true`/`false` in its three cases, an integer (decimal, `0o`, `0x`), a float, `.inf` or `.nan`.
fn not_a_string(text: &str) -> bool {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let float = || {
        let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
            Some((m, e)) => (m, Some(e.strip_prefix(['+', '-']).unwrap_or(e))),
            None => (unsigned, None),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let mantissa_ok = (digits(whole) && (fraction.is_empty() || digits(fraction)))
            || (whole.is_empty() && digits(fraction));
        mantissa_ok && exponent.is_none_or(digits)
    };
    matches!(text, "true" | "True" | "TRUE" | "false" | "False" | "FALSE")
        || matches!(unsigned, ".inf" | ".Inf" | ".INF")
        || matches!(text, ".nan" | ".NaN" | ".NAN")
        || text
            .strip_prefix("0o")
            .is_some_and(|o| !o.is_empty() && o.bytes().all(|b| (b'0'..=b'7').contains(&b)))
        || text
            .strip_prefix("0x")
            .is_some_and(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_hexdigit()))
        || float()
}

/// The front matter model rule: the keys of §8.3 in Escadre's order and form, then a blank line
/// and the body by the instruction rule. `None` when the file holds anything else: no front
/// matter, another key, a key twice, or a value of another shape. An absent key stays absent.
fn render_agent_file(file: &AgentFile) -> Option<String> {
    let mut written: [Option<String>; 5] = Default::default();
    for (key, value) in file.keys.as_ref()? {
        let at = KEYS.iter().position(|k| k == key)?;
        if written[at].is_some() {
            return None;
        }
        written[at] = Some(match (at, value) {
            (0, Value::Text(name)) if is_kimi_name(name) => agent_file::name(name),
            (0 | 1, Value::Text(text)) => quote(text),
            (2.., value) => flow(&value.items()?),
            _ => return None,
        });
    }
    let mut out = String::from("---\n");
    for (key, value) in KEYS.iter().zip(written) {
        if let Some(value) = value {
            out.push_str(&format!("{key}: {value}\n"));
        }
    }
    let body = instruction_body(&file.body).trim_end_matches('\n');
    out.push_str(&format!("---\n\n{body}\n"));
    Some(out)
}

/// What a server of `mcp.json` holds beyond what Escadre writes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Beyond {
    /// A `transport` Escadre doesn't write, `sse` say: nothing else about the server counts.
    pub transport: Option<String>,
    /// `enabledTools` and `disabledTools`, in file order.
    pub filters: Vec<String>,
    /// Every other key outside the model, in file order.
    pub other: Vec<String>,
    /// Whether removing one of `other` could widen the agent: `enabled` other than `true`, or an
    /// `executor` other than `"local"` and its `environment_id`, whose behavior isn't verified.
    pub restricts: bool,
}

/// Why a server of `mcp.json` isn't a tool Escadre writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Problem {
    /// Not a JSON object.
    NotObject,
    /// Neither a `command` nor a `url` string.
    Neither,
    /// Both a `command` and a `url` string.
    Both,
    /// Keys or a transport outside the model.
    Beyond(Beyond),
}

/// `text` as JSON.
pub(crate) fn parse_json(text: &str) -> Result<Json, Invalid> {
    serde_json::from_str(text).map_err(|e| Invalid {
        line: e.line(),
        column: e.column().max(1),
    })
}

fn strings(value: &Json) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(String::from))
        .collect()
}

fn string_map(value: &Json) -> Option<Vec<(String, String)>> {
    value
        .as_object()?
        .iter()
        .map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect()
}

/// One server, as the tool Escadre would write it from (stdio: `command`, `args`, `env`; http:
/// `url`, `headers`; `transport` absent or what Kimi infers from `command` or `url`), or why it
/// isn't one.
pub(crate) fn server(name: &str, value: &Json) -> Result<ToolSpec, Problem> {
    let Some(object) = value.as_object() else {
        return Err(Problem::NotObject);
    };
    let mut beyond = Beyond::default();
    if let Some(Json::String(transport)) = object.get("transport")
        && transport != "stdio"
        && transport != "http"
    {
        beyond.transport = Some(transport.clone());
        return Err(Problem::Beyond(beyond));
    }
    let has = |key: &str| object.get(key).is_some_and(Json::is_string);
    let kind = match (has("command"), has("url")) {
        (true, true) => return Err(Problem::Both),
        (false, false) => return Err(Problem::Neither),
        (true, false) => "stdio",
        (false, true) => "http",
    };
    let (mut command, mut args, mut env, mut url, mut headers) = (None, None, None, None, None);
    for (key, member) in object {
        match (kind, key.as_str()) {
            (_, "transport") if member.as_str() == Some(kind) => {}
            (_, "enabledTools" | "disabledTools") => beyond.filters.push(key.clone()),
            ("stdio", "command") => command = member.as_str(),
            ("stdio", "args") if strings(member).is_some() => args = strings(member),
            ("stdio", "env") if string_map(member).is_some() => env = string_map(member),
            ("http", "url") => url = member.as_str(),
            ("http", "headers") if string_map(member).is_some() => headers = string_map(member),
            _ => {
                beyond.restricts |= match key.as_str() {
                    "enabled" => member != &Json::Bool(true),
                    "executor" => member != "local",
                    "environment_id" => true,
                    _ => false,
                };
                beyond.other.push(key.clone());
            }
        }
    }
    if !beyond.filters.is_empty() || !beyond.other.is_empty() {
        return Err(Problem::Beyond(beyond));
    }
    match (command, url) {
        (Some(command), _) => Ok(ToolSpec::Stdio {
            name: name.to_string(),
            command: command.to_string(),
            args: args.unwrap_or_default(),
            env: env.unwrap_or_default().into_iter().collect(),
        }),
        (_, Some(url)) => Ok(ToolSpec::Http {
            name: name.to_string(),
            url: url.to_string(),
            headers: headers.unwrap_or_default().into_iter().collect(),
        }),
        // `kind` comes from a `command` or `url` string.
        _ => Err(Problem::Neither),
    }
}

/// The servers of an `mcpServers` object, in file order.
pub(crate) fn servers(servers: &Map<String, Json>) -> Vec<(String, Result<ToolSpec, Problem>)> {
    servers
        .iter()
        .map(|(name, value)| (name.clone(), server(name, value)))
        .collect()
}

/// The model rule for `mcp.json`: its servers as Escadre writes them, or `None` when the file
/// holds anything else.
fn render_mcp_json(text: &str) -> Option<String> {
    let root = parse_json(text).ok()?;
    let root = root.as_object()?;
    if root.keys().any(|key| key != "mcpServers") {
        return None;
    }
    let found: Option<Vec<ToolSpec>> = servers(root.get("mcpServers")?.as_object()?)
        .into_iter()
        .map(|(_, server)| server.ok())
        .collect();
    Some(tools::document(&found?, &BTreeMap::new()))
}

/// The normal form of `text` as the content of `id` (§8.9): the front matter model rule and the
/// instruction rule for an agent file, the model rule for `mcp.json`, identity for the rest.
/// Anything under a `.kimi-code/skills/` folder is a skill file, whatever its name.
pub(crate) fn normalize(id: &str, text: &str) -> String {
    let path = id.strip_prefix("file:").unwrap_or(id);
    let normal = match path.rsplit_once('/') {
        _ if path.contains("/.kimi-code/skills/") => None,
        Some((dir, name))
            if dir.ends_with("/.kimi-code/agents") && name.len() > 3 && name.ends_with(".md") =>
        {
            agent_file(text).ok().as_ref().and_then(render_agent_file)
        }
        Some((dir, "mcp.json")) if dir.ends_with("/.kimi-code") => render_mcp_json(text),
        _ => None,
    };
    normal.unwrap_or_else(|| text.to_string())
}
