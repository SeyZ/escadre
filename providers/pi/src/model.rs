//! `W/.pi/settings.json` and `W/.pi/mcp.json` read back (M8 spec §7.9): the model, rights and
//! tools `list` maps them to, the rows of what it can't import, and their normal forms, which are
//! what Escadre writes for the values a file holds. Text from a file is quoted only once it
//! doesn't look like a secret (DECISIONS 80), and what does is never turned into a tool, a right
//! or a fix (DECISIONS 82, 94).

use escadre_provider::kit::diagnostics::{
    LEAVE_OUT, export_fix, invalid_json, literal_secret, unmanaged,
};
use escadre_provider::kit::grammar::is_mcp_tool_name;
use escadre_provider::kit::import::{
    NOT_SHOWN, SecretSlot, args_secret, bad_server_name, command_secret, command_warnings,
    credential_in_url, is_literal, is_secret_name, listed, literal_url, literal_value,
    looks_secret, push_once, quotable, secret_beside_references, secret_rule, variable_candidates,
};
use escadre_provider::kit::json_keys::{Syntax, value_at};
use escadre_provider::{AgentSpec, Diagnostic, Right, Rights, ToolSpec, Unsupported};
use serde_json::{Map, Value};

use crate::rights::ENTRIES;
use crate::settings::split;

pub const SETTINGS: &str = ".pi/settings.json";
pub const SERVERS: &str = ".pi/mcp.json";

const REMOVE_THEM: &str = "remove them, then rerun escadre import";
const REMOVE_IT: &str = "remove it, then rerun escadre import";

/// What one of the two files gives the agent.
#[derive(Debug, Default)]
pub struct Read {
    /// `defaultProvider/defaultModel`.
    pub model: Option<String>,
    /// The servers Escadre can write, in file order.
    pub tools: Vec<ToolSpec>,
    /// The allowed built-ins in the order `shell`, `files.read`, `files.write`, then each
    /// server's rights in file order.
    pub rights: Rights,
    /// What keeps the agent out of Escadre, in the order of §7.9's table.
    pub rows: Vec<Unsupported>,
    pub warnings: Vec<Diagnostic>,
    /// The file holds only what Escadre writes for these values.
    exact: bool,
}

impl Read {
    fn agent(&self) -> AgentSpec {
        AgentSpec {
            model: self.model.clone(),
            tools: self.tools.clone(),
            rights: self.rights.clone(),
            ..AgentSpec::default()
        }
    }
}

/// The model rule for `.pi/settings.json`: what Escadre writes for the model and tools it holds,
/// or `text` itself when it holds anything else or nothing Escadre writes.
pub fn normalize_settings(text: &str) -> String {
    let read = settings(text);
    read.exact
        .then(|| crate::settings::render(&read.agent()))
        .flatten()
        .unwrap_or_else(|| text.to_string())
}

/// The model rule for `.pi/mcp.json`: what Escadre writes for the servers and rights it holds,
/// or `text` itself when it holds anything else or no server.
pub fn normalize_servers(text: &str) -> String {
    let read = servers(text);
    if read.exact && !read.tools.is_empty() {
        crate::servers::render(&read.agent())
    } else {
        text.to_string()
    }
}

/// Keys Escadre doesn't write, in file order, and whether removing one could let the agent do
/// more, in which case the fix leaves the agent out (M8 spec §3.5, "No fix widens").
#[derive(Default)]
struct Other {
    keys: Vec<String>,
    restricts: bool,
}

impl Other {
    fn add(&mut self, key: impl Into<String>, restricts: bool) {
        self.keys.push(key.into());
        self.restricts |= restricts;
    }

    fn fix(&self) -> &'static str {
        match self.restricts {
            true => LEAVE_OUT,
            false => REMOVE_THEM,
        }
    }

    /// `<label> holds settings Escadre doesn't manage: …`, each key quoted only when it doesn't
    /// look like a secret.
    fn row(&self, label: &str) -> Option<Unsupported> {
        (!self.keys.is_empty()).then(|| unmanaged(label, &self.keys).with_fix(self.fix()))
    }
}

/// The top-level object of `text` (`{}` when it holds only whitespace), or the row that says why
/// there is none: where it stops parsing, never what it says (R15).
fn object(label: &str, text: &str) -> Result<Map<String, Value>, Unsupported> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match value_at(text, Syntax::Json) {
        Ok(Value::Object(file)) => Ok(file),
        Ok(_) => Err(unmanaged(label, &["the whole file"]).with_fix(LEAVE_OUT)),
        Err((line, column)) => Err(invalid_json(label, line, column)),
    }
}

fn strings(value: &Value) -> Option<Vec<&str>> {
    value.as_array()?.iter().map(Value::as_str).collect()
}

fn pairs(value: &Value) -> Option<Vec<(&str, &str)>> {
    value
        .as_object()?
        .iter()
        .map(|(k, v)| Some((k.as_str(), v.as_str()?)))
        .collect()
}

/// ` (a, b)` for the `defaultTools` entries a row lists, each quoted only when it doesn't look
/// like a secret (R10), then [`NOT_SHOWN`] when it left one out.
fn in_parentheses(entries: &[&str]) -> String {
    let (shown, hidden) = quotable(entries);
    match shown.is_empty() {
        true => hidden,
        false => format!(" ({shown}){hidden}"),
    }
}

/// `.pi/settings.json` (§7.3): the model from `defaultProvider` and `defaultModel`, and each
/// built-in whose `+` entries of §7.4 are all in `defaultTools`.
pub fn settings(text: &str) -> Read {
    let mut read = Read::default();
    let file = match object(SETTINGS, text) {
        Ok(file) => file,
        Err(row) => {
            read.rows.push(row);
            return read;
        }
    };
    let provider = file.get("defaultProvider");
    let model = file.get("defaultModel");
    let mut other = Other::default();
    let mut tools: Vec<&str> = Vec::new();
    for (key, value) in &file {
        match key.as_str() {
            "defaultProvider" | "defaultModel" => {
                if !value.is_string() && provider.is_some() && model.is_some() {
                    other.add(key, false);
                }
            }
            // An empty list may replace Pi's tools with none.
            "defaultTools" => match strings(value) {
                Some(entries) if !entries.is_empty() => tools = entries,
                _ => other.add(key, true),
            },
            // Extensions and packages can gate tools or turn Pi's MCP support off.
            "extensions" | "packages" => other.add(key, true),
            _ => other.add(key, false),
        }
    }
    read.rows.extend(other.row(SETTINGS));
    let plain: Vec<&str> = tools
        .iter()
        .copied()
        .filter(|entry| !entry.starts_with(['+', '-']))
        .collect();
    if !plain.is_empty() {
        read.rows.push(
            Unsupported::new(
                SETTINGS,
                format!("replaces pi's tool list{}", in_parentheses(&plain)),
            )
            .with_fix(LEAVE_OUT),
        );
    }
    for entry in &tools {
        let Some(name) = entry.strip_prefix('-') else {
            continue;
        };
        let message = match looks_secret(entry) || looks_secret(name) {
            true => format!("turns off a tool, and Escadre can't deny tools on pi {NOT_SHOWN}"),
            false => format!("turns off {name} ({entry}), and Escadre can't deny tools on pi"),
        };
        push_once(
            &mut read.rows,
            Unsupported::new(SETTINGS, message).with_fix(LEAVE_OUT),
        );
    }
    // A `+` entry of no right only adds a tool, so removing it narrows (DECISIONS 111).
    let unwritten: Vec<&str> = tools
        .iter()
        .copied()
        .filter(|entry| entry.starts_with('+') && !ENTRIES.iter().any(|(_, e)| e.contains(entry)))
        .collect();
    if !unwritten.is_empty() {
        read.rows.push(
            Unsupported::new(
                SETTINGS,
                format!(
                    "turns on tools Escadre doesn't write{}",
                    in_parentheses(&unwritten)
                ),
            )
            .with_fix(REMOVE_THEM),
        );
    }
    // Some of a right's entries only is outside the model too; `check` says so (`pi/unlisted`).
    let mut exact = true;
    for (right, entries) in ENTRIES {
        let found = entries.iter().filter(|e| tools.contains(*e)).count();
        if found == entries.len() {
            read.rights.allow.push(Right::Builtin(right));
        }
        exact &= found == 0 || found == entries.len();
    }
    let only_one = |set: &str, missing: &str| {
        Unsupported::new(
            SETTINGS,
            format!("sets {set} without {missing}, and Escadre writes both"),
        )
        .with_fix(format!("add {missing}"))
    };
    match (provider, model) {
        (Some(Value::String(p)), Some(Value::String(m))) => {
            let joined = format!("{p}/{m}");
            exact &= split(&joined) == Some((p.as_str(), m.as_str()));
            if p.contains('/') {
                read.rows.push(
                    Unsupported::new(
                        SETTINGS,
                        "has a defaultProvider with a / in it, and Escadre splits a model at its first /",
                    )
                    .with_fix(LEAVE_OUT),
                );
            }
            read.model = Some(joined);
        }
        (Some(_), None) => read.rows.push(only_one("defaultProvider", "defaultModel")),
        (None, Some(_)) => read.rows.push(only_one("defaultModel", "defaultProvider")),
        _ => {}
    }
    read.exact = exact && read.rows.is_empty();
    read
}

/// `.pi/mcp.json` (§7.5): each server of `mcpServers` as a tool, with the rights its `enabled`,
/// `exposure` and `toolExposure` write (§7.4).
pub fn servers(text: &str) -> Read {
    let mut read = Read::default();
    let file = match object(SERVERS, text) {
        Ok(file) => file,
        Err(row) => {
            read.rows.push(row);
            return read;
        }
    };
    let mut other = Other::default();
    let mut servers = None;
    for (key, value) in &file {
        match (key.as_str(), value) {
            ("mcpServers", Value::Object(found)) => servers = Some(found),
            ("mcpServers", _) => other.add(key, true),
            // Without codemode, tools of the default exposure aren't reachable.
            ("autoEnableCodemode", _) => other.add(key, value.as_bool() != Some(true)),
            _ => other.add(key, false),
        }
    }
    read.rows.extend(other.row(SERVERS));
    for (name, value) in servers.into_iter().flatten() {
        server(&mut read, name, value);
    }
    read.exact = read.rows.is_empty();
    read
}

/// Whether an entry of `toolExposure` is one Escadre writes (`None`), or else whether removing it
/// could let the agent do more.
fn override_restricts(tool: &str, how: &Value, hidden: bool) -> Option<bool> {
    match how.as_str() {
        Some("hidden") if is_mcp_tool_name(tool) => None,
        Some("codemode") if is_mcp_tool_name(tool) && hidden => None,
        Some("codemode" | "direct" | "deferred") => Some(false),
        _ => Some(true),
    }
}

fn row(message: String, fix: &str) -> Unsupported {
    Unsupported::new(SERVERS, message).with_fix(fix)
}

/// One server: the tool and its rights, or the rows that say why it can't be imported. A name
/// that isn't an M1 tool name or looks like a secret is never quoted nor imported (DECISIONS 87,
/// 94), and a tool name that looks like a secret never becomes a right (DECISIONS 82).
fn server(read: &mut Read, name: &str, value: &Value) {
    if let Some(found) = bad_server_name(SERVERS, name, |n| Value::from(n).to_string()) {
        read.rows.push(found);
        return;
    }
    let holder = format!("server {name}");
    let Some(entry) = value.as_object() else {
        read.rows.push(row(
            format!("{holder} isn't an object, so Escadre can't read it"),
            REMOVE_IT,
        ));
        return;
    };
    match (entry.contains_key("command"), entry.contains_key("url")) {
        (true, true) => {
            // Which one Pi uses isn't verified (DECISIONS 99).
            read.rows.push(row(
                format!("{holder} sets both command and url"),
                "keep the one the server uses, then rerun escadre import",
            ));
            return;
        }
        (false, false) => {
            // It only changes `enabled`, `exposure` and `toolExposure` of a user server.
            read.rows.push(row(
                format!(
                    "{holder} sets neither command nor url, so it only changes a server of that name from your pi settings"
                ),
                LEAVE_OUT,
            ));
            return;
        }
        _ => {}
    }
    let stdio = entry.contains_key("command");
    let off = entry.get("enabled") == Some(&Value::Bool(false));
    let (mut codemode, mut denied, mut secret) = (Vec::new(), Vec::new(), false);
    for (tool, how) in entry
        .get("toolExposure")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
    {
        let list = match how.as_str() {
            Some("codemode") => &mut codemode,
            Some("hidden") => &mut denied,
            _ => continue,
        };
        if is_mcp_tool_name(tool) {
            secret |= looks_secret(tool);
            list.push(tool.as_str());
        }
    }
    if secret {
        push_once(&mut read.rows, secret_rule(SERVERS));
        return;
    }
    // Hidden with tools brought back to codemode: what Escadre writes for a server whose `*` is
    // denied or unlisted while some of its tools are allowed.
    let hidden = !off
        && entry.get("exposure").and_then(Value::as_str) == Some("hidden")
        && !codemode.is_empty();
    let mut other = Other::default();
    for (key, value) in entry {
        let restricts = match (key.as_str(), value) {
            ("command" | "url", Value::String(_)) => None,
            ("args", _) if stdio && strings(value).is_some() => None,
            ("env", _) if stdio && pairs(value).is_some() => None,
            ("headers", _) if !stdio && pairs(value).is_some() => None,
            ("enabled", Value::Bool(enabled)) => enabled.then_some(false),
            ("exposure", Value::String(how)) => match how.as_str() {
                "hidden" if hidden => None,
                // Every tool unreachable, which Escadre writes as `enabled: false` instead.
                "hidden" => Some(!off),
                "codemode" | "direct" | "deferred" => Some(false),
                _ => Some(true),
            },
            ("toolExposure", Value::Object(tools)) => {
                for (tool, how) in tools {
                    if let Some(restricts) = override_restricts(tool, how, hidden) {
                        other.add(format!("toolExposure.{tool}"), restricts);
                    }
                }
                None
            }
            ("enabled" | "exposure" | "toolExposure", _) => Some(true),
            _ => Some(false),
        };
        if let Some(restricts) = restricts {
            other.add(key, restricts);
        }
    }
    if !other.keys.is_empty() {
        read.rows.push(row(
            format!(
                "{holder} uses settings Escadre doesn't manage{}",
                listed(&other.keys)
            ),
            other.fix(),
        ));
        return;
    }
    let before = read.rows.len();
    let text = |key: &str| {
        entry
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let values = |key: &str| entry.get(key).and_then(pairs).unwrap_or_default();
    let tool = if stdio {
        let command = text("command");
        let args: Vec<String> = entry
            .get("args")
            .and_then(strings)
            .unwrap_or_default()
            .into_iter()
            .map(String::from)
            .collect();
        // R9: a secret in the args is refused, naming only what `secret_flag` names.
        read.rows.extend(command_secret(SERVERS, &holder, &command));
        read.rows
            .extend(args_secret(SERVERS, &holder, &command, &args));
        let env = values("env");
        for (key, value) in &env {
            check_value(read, name, &holder, Field::Env, key, value);
        }
        read.warnings
            .extend(command_warnings(name, &command, &args));
        ToolSpec::Stdio {
            name: name.into(),
            command,
            args,
            env: owned(env),
        }
    } else {
        let url = text("url");
        let bearer = variable(SecretSlot::Bearer { tool: name.into() });
        let fix =
            format!("move it to a header that reads ${{{bearer}}}, then rerun escadre import");
        match credential_in_url(SERVERS, &holder, &url, &fix) {
            Some(found) => read.rows.push(found),
            None => read.warnings.extend(literal_url(name, &url)),
        }
        let headers = values("headers");
        for (key, value) in &headers {
            check_value(read, name, &holder, Field::Header, key, value);
        }
        ToolSpec::Http {
            name: name.into(),
            url,
            headers: owned(headers),
        }
    };
    if read.rows.len() > before {
        return;
    }
    let mcp = |tool: &str| Right::Mcp {
        tool: name.into(),
        name: tool.into(),
    };
    if hidden {
        read.rights.deny.push(mcp("*"));
        read.rights
            .allow
            .extend(codemode.iter().map(|tool| mcp(tool)));
    } else if off {
        read.rights.deny.push(mcp("*"));
    } else {
        read.rights.allow.push(mcp("*"));
    }
    read.rights.deny.extend(denied.iter().map(|tool| mcp(tool)));
    read.tools.push(tool);
}

fn owned<C: FromIterator<(String, String)>>(pairs: Vec<(&str, &str)>) -> C {
    pairs
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// The variable name §7.4 proposes first for `slot`, which never involves the agent's name.
fn variable(slot: SecretSlot) -> String {
    variable_candidates("", &slot)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// Where a value of a server sits.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Env,
    Header,
}

/// The rows and warnings of one `env` or `headers` value of server `t` (§7.9, M7 spec §7.4): a
/// key that looks like a secret alone (never quoted, never imported, DECISIONS 94); a value Pi
/// runs as a command (after any leading blanks, DECISIONS 108 (b)); a literal secret (a secret
/// key's literal value, any literal header, or a secret beside a reference, DECISIONS 85),
/// whose fix makes it the whole value, since Pi reads a variable only as that (§7.5); else a
/// literal `env` value stays as text (`import/literal-value`).
fn check_value(read: &mut Read, t: &str, holder: &str, field: Field, key: &str, value: &str) {
    let (kind, rename) = match field {
        Field::Env => ("env", "rename that env key, then rerun escadre import"),
        Field::Header => ("header", "rename that header, then rerun escadre import"),
    };
    let named = format!("{kind} {key}");
    if looks_secret(key) {
        push_once(
            &mut read.rows,
            literal_secret(SERVERS, holder, &named).with_fix(rename),
        );
    } else if value.trim_start().starts_with('!') {
        read.rows.push(row(
            format!("{holder} runs a command for {named}, which Escadre can't express"),
            "use ${NAME} instead",
        ));
    } else if secret_beside_references(value)
        || (is_literal(value) && (field == Field::Header || is_secret_name(key)))
    {
        let slot = match field {
            Field::Env => SecretSlot::Env {
                tool: t.into(),
                key: key.into(),
            },
            Field::Header => SecretSlot::Header {
                tool: t.into(),
                header: key.into(),
            },
        };
        let reference = format!("${{{}}}", variable(slot));
        read.rows
            .push(literal_secret(SERVERS, holder, &named).with_fix(export_fix(&reference, "pi")));
    } else if field == Field::Env && is_literal(value) {
        read.warnings
            .push(literal_value(&format!("tools.{t}.env.{key}")));
    }
}
