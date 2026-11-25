//! `W/.cursor/cli.json` and `W/.cursor/mcp.json` read back into the values §5.3 and §5.5 write
//! them from (M8 spec §5.9, M7 spec §4): `normalize` writes what fits the way `render` does, and
//! `list` names what doesn't. Both are plain JSON, read through the kit's position reader (R15),
//! so a file that doesn't parse gives a line and column, never its text.

use escadre_provider::kit::json_keys::{Syntax, value_at};
use escadre_provider::kit::workspace;
use escadre_provider::{BuiltinRight, Right};
use serde_json::{Map, Value};

use crate::rights;

/// Where a file that doesn't parse goes wrong, 1-based, in characters; never its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid {
    pub line: usize,
    pub column: usize,
}

pub fn parse(text: &str) -> Result<Value, Invalid> {
    value_at(text, Syntax::Json).map_err(|(line, column)| Invalid { line, column })
}

/// One list of `permissions`, its entries in file order: a string as it is, `None` for anything
/// else, whose JSON text no row shows (DECISIONS 80).
#[derive(Clone, Debug, PartialEq)]
pub enum Rules {
    List(Vec<Option<String>>),
    /// A value that isn't an array.
    NotAList,
}

impl Rules {
    fn of(value: &Value) -> Rules {
        match value {
            Value::Array(entries) => Rules::List(
                entries
                    .iter()
                    .map(|entry| entry.as_str().map(String::from))
                    .collect(),
            ),
            _ => Rules::NotAList,
        }
    }

    /// The rules as Escadre writes them: an array of strings, or `None`.
    fn strings(&self) -> Option<Vec<String>> {
        match self {
            Rules::List(entries) => entries.iter().cloned().collect(),
            Rules::NotAList => None,
        }
    }
}

/// `permissions`' two lists, each when the file has it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Permissions {
    pub allow: Option<Rules>,
    pub deny: Option<Rules>,
}

/// `.cursor/cli.json` as far as it fits §5.3.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Cli {
    /// `None` when the file has no `permissions` object.
    pub permissions: Option<Permissions>,
    /// Keys outside the model in file order: top-level ones, and `permissions.<key>`.
    pub other: Vec<String>,
}

/// `None` when the top level isn't an object.
pub fn cli(value: &Value) -> Option<Cli> {
    let mut cli = Cli::default();
    for (key, member) in value.as_object()? {
        match (key.as_str(), member) {
            ("permissions", Value::Object(lists)) => {
                let mut found = Permissions::default();
                for (key, list) in lists {
                    match key.as_str() {
                        "allow" => found.allow = Some(Rules::of(list)),
                        "deny" => found.deny = Some(Rules::of(list)),
                        _ => cli.other.push(format!("permissions.{key}")),
                    }
                }
                cli.permissions = Some(found);
            }
            _ => cli.other.push(key.clone()),
        }
    }
    Some(cli)
}

/// The model rule for `.cursor/cli.json`: two string arrays under `permissions`, `allow` then
/// `deny`, each in render order (DECISIONS 103). An absent list stays absent, and so does an
/// absent `permissions`; anything outside the model is its own normal form.
pub fn normalize_cli(text: &str) -> String {
    let Some(cli) = parse(text).ok().as_ref().and_then(cli) else {
        return text.to_string();
    };
    if !cli.other.is_empty() {
        return text.to_string();
    }
    let mut out = Map::new();
    if let Some(found) = &cli.permissions {
        let mut lists = Map::new();
        for (key, rules) in [("allow", &found.allow), ("deny", &found.deny)] {
            let Some(rules) = rules else {
                continue;
            };
            let Some(strings) = rules.strings() else {
                return text.to_string();
            };
            lists.insert(key.into(), in_render_order(strings).into());
        }
        out.insert("permissions".into(), lists.into());
    }
    workspace::json(&Value::Object(out))
}

/// `rules` in the order render writes them (§5.3): the built-in rules first, in `shell`,
/// `files.read`, `files.write`, `web.fetch` order, then the others in file order, each once. The
/// same rights in another order or twice are only a formatting difference.
fn in_render_order(rules: Vec<String>) -> Vec<String> {
    let mut ordered: Vec<String> = BuiltinRight::ALL
        .into_iter()
        .filter_map(|builtin| rights::rule(&Right::Builtin(builtin), false))
        .filter(|rule| rules.contains(rule))
        .collect();
    for rule in rules {
        if !ordered.contains(&rule) {
            ordered.push(rule);
        }
    }
    ordered
}

/// One server in §5.5's shapes, its values as the file has them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    Stdio {
        command: String,
        args: Vec<String>,
        env: Vec<(String, String)>,
    },
    Http {
        url: String,
        headers: Vec<(String, String)>,
    },
}

impl Server {
    /// Its entry in `mcpServers` (§5.5): stdio `"type": "stdio"`, `command`, then `args` and
    /// `env` when not empty; http `url`, then `headers` when not empty, with no `type`.
    pub fn to_json(&self) -> Value {
        let mut out = Map::new();
        match self {
            Server::Stdio { command, args, env } => {
                out.insert("type".into(), "stdio".into());
                out.insert("command".into(), command.as_str().into());
                if !args.is_empty() {
                    out.insert("args".into(), args.clone().into());
                }
                if !env.is_empty() {
                    out.insert("env".into(), object(env));
                }
            }
            Server::Http { url, headers } => {
                out.insert("url".into(), url.as_str().into());
                if !headers.is_empty() {
                    out.insert("headers".into(), object(headers));
                }
            }
        }
        Value::Object(out)
    }
}

fn object(pairs: &[(String, String)]) -> Value {
    pairs
        .iter()
        .map(|(key, value)| (key.clone(), Value::from(value.as_str())))
        .collect::<Map<String, Value>>()
        .into()
}

/// `.cursor/mcp.json` as far as it fits §5.5.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Servers {
    /// `mcpServers` in file order, `None` when the file has no `mcpServers` object. A server is
    /// `None` without the `command` or `url` its shape needs, or when it isn't an object.
    pub servers: Option<Vec<(String, Option<Server>)>>,
    /// Keys outside the model in file order, each once: top-level ones and the servers' (a
    /// server that isn't an object counts as its name).
    pub other: Vec<String>,
}

/// `None` when the top level isn't an object.
pub fn servers(value: &Value) -> Option<Servers> {
    let mut found = Servers::default();
    for (key, member) in value.as_object()? {
        match (key.as_str(), member) {
            ("mcpServers", Value::Object(entries)) => {
                let mut servers = Vec::new();
                for (name, entry) in entries {
                    let (server, other) = server(name, entry);
                    for key in other {
                        push_once(&mut found.other, key);
                    }
                    servers.push((name.clone(), server));
                }
                found.servers = Some(servers);
            }
            _ => push_once(&mut found.other, key.clone()),
        }
    }
    Some(found)
}

/// A server and its keys outside §5.5's. It's stdio when `type` is `"stdio"`, or absent with a
/// `command`; http otherwise, where any `type` is outside. A key of the wrong type is outside,
/// and so is a missing `command` or `url`.
fn server(name: &str, entry: &Value) -> (Option<Server>, Vec<String>) {
    let Some(keys) = entry.as_object() else {
        return (None, vec![name.to_string()]);
    };
    let stdio = match keys.get("type") {
        Some(kind) => kind == "stdio",
        None => keys.contains_key("command"),
    };
    let mut other = Vec::new();
    let (mut command, mut url) = (None, None);
    let (mut args, mut env, mut headers) = (Vec::new(), Vec::new(), Vec::new());
    for (key, member) in keys {
        let fits = match (stdio, key.as_str()) {
            (true, "type") => true,
            (true, "command") => {
                command = member.as_str();
                command.is_some()
            }
            (true, "args") => strings(member).map(|list| args = list).is_some(),
            (true, "env") => string_map(member).map(|map| env = map).is_some(),
            (false, "url") => {
                url = member.as_str();
                url.is_some()
            }
            (false, "headers") => string_map(member).map(|map| headers = map).is_some(),
            _ => false,
        };
        if !fits {
            other.push(key.clone());
        }
    }
    let server = match (stdio, command, url) {
        (true, Some(command), _) => Some(Server::Stdio {
            command: command.to_string(),
            args,
            env,
        }),
        (false, _, Some(url)) => Some(Server::Http {
            url: url.to_string(),
            headers,
        }),
        (true, None, _) => {
            push_once(&mut other, "command".into());
            None
        }
        (false, _, None) => {
            push_once(&mut other, "url".into());
            None
        }
    };
    (server, other)
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(String::from))
        .collect()
}

fn string_map(value: &Value) -> Option<Vec<(String, String)>> {
    value
        .as_object()?
        .iter()
        .map(|(key, item)| Some((key.clone(), item.as_str()?.to_string())))
        .collect()
}

fn push_once(list: &mut Vec<String>, key: String) {
    if !list.contains(&key) {
        list.push(key);
    }
}

/// The model rule for `.cursor/mcp.json`: every server as §5.5 writes it, in file order, a stdio
/// server without `type` included. An absent `mcpServers` stays absent; anything outside the
/// model is its own normal form.
pub fn normalize_servers(text: &str) -> String {
    let Some(found) = parse(text).ok().as_ref().and_then(servers) else {
        return text.to_string();
    };
    if !found.other.is_empty() {
        return text.to_string();
    }
    let mut out = Map::new();
    if let Some(servers) = &found.servers {
        let mut entries = Map::new();
        for (name, server) in servers {
            // A server without its `command` or `url` has that key in `other`.
            let Some(server) = server else {
                return text.to_string();
            };
            entries.insert(name.clone(), server.to_json());
        }
        out.insert("mcpServers".into(), entries.into());
    }
    workspace::json(&Value::Object(out))
}
