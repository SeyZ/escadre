//! The in-memory model Escadre renders `.claude/settings.json` and `.mcp.json` from (M7 spec §4,
//! M1 §6), read back from a file: `normalize` renders what fits it, and `import` names what
//! doesn't.

use serde_json::{Map, Value};

use crate::render::json;

/// `.claude/settings.json` as far as it fits the model.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub model: Option<String>,
    /// `None` when the file has no `permissions`.
    pub permissions: Option<Permissions>,
    pub enabled: Option<Vec<String>>,
    /// Members outside the model, in file order: top-level keys, or `permissions.<key>`.
    pub other: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Permissions {
    pub default_mode: Option<String>,
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

/// A JSON file that doesn't parse: where, never what.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid {
    pub line: usize,
    pub column: usize,
}

pub fn parse_json(text: &str) -> Result<Value, Invalid> {
    serde_json::from_str(text).map_err(|e| Invalid {
        line: e.line(),
        column: e.column(),
    })
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|v| v.as_str().map(String::from))
        .collect()
}

fn string_map(value: &Value) -> Option<Vec<(String, String)>> {
    value
        .as_object()?
        .iter()
        .map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect()
}

/// The settings `value` holds; a member of the wrong type counts as outside the model.
pub fn settings(value: &Value) -> Option<Settings> {
    let object = value.as_object()?;
    let mut settings = Settings::default();
    for (key, member) in object {
        match (key.as_str(), member) {
            ("model", Value::String(model)) => settings.model = Some(model.clone()),
            ("permissions", Value::Object(permissions)) => {
                let mut found = Permissions::default();
                for (key, member) in permissions {
                    let list = strings(member);
                    match (key.as_str(), member, list) {
                        ("defaultMode", Value::String(mode), _) => {
                            found.default_mode = Some(mode.clone())
                        }
                        ("allow", _, Some(list)) => found.allow = list,
                        ("ask", _, Some(list)) => found.ask = list,
                        ("deny", _, Some(list)) => found.deny = list,
                        _ => settings.other.push(format!("permissions.{key}")),
                    }
                }
                settings.permissions = Some(found);
            }
            ("enabledMcpjsonServers", member) if strings(member).is_some() => {
                settings.enabled = strings(member);
            }
            _ => settings.other.push(key.clone()),
        }
    }
    Some(settings)
}

/// M1 §6's JSON of `settings`, empty members omitted.
pub fn render_settings(settings: &Settings) -> escadre_provider::Result<String> {
    let mut out = Map::new();
    if let Some(model) = &settings.model {
        out.insert("model".into(), Value::from(model.as_str()));
    }
    if let Some(p) = &settings.permissions {
        let mut permissions = Map::new();
        if let Some(mode) = &p.default_mode {
            permissions.insert("defaultMode".into(), Value::from(mode.as_str()));
        }
        for (key, list) in [("allow", &p.allow), ("ask", &p.ask), ("deny", &p.deny)] {
            if !list.is_empty() {
                permissions.insert(key.into(), Value::from(list.clone()));
            }
        }
        if !permissions.is_empty() {
            out.insert("permissions".into(), Value::Object(permissions));
        }
    }
    if let Some(enabled) = settings.enabled.as_ref().filter(|e| !e.is_empty()) {
        out.insert("enabledMcpjsonServers".into(), Value::from(enabled.clone()));
    }
    json(&Value::Object(out))
}

/// One `.mcp.json` server as far as it fits the model.
#[derive(Clone, Debug, PartialEq)]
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

/// What a server holds beyond the model: its keys outside it, or its `type`.
#[derive(Clone, Debug, PartialEq)]
pub enum Beyond {
    Keys(Vec<String>),
    Type(String),
}

/// One server entry: the model, or what's beyond it.
pub fn server(value: &Value) -> Result<Server, Beyond> {
    let Some(object) = value.as_object() else {
        return Err(Beyond::Keys(Vec::new()));
    };
    let kind = match object.get("type") {
        None => "stdio",
        Some(Value::String(kind)) if kind == "stdio" || kind == "http" => kind.as_str(),
        Some(Value::String(kind)) => return Err(Beyond::Type(kind.clone())),
        Some(_) => return Err(Beyond::Keys(vec!["type".into()])),
    };
    let mut extra = Vec::new();
    let (mut command, mut args, mut env, mut url, mut headers) = (None, None, None, None, None);
    for (key, member) in object {
        match (kind, key.as_str()) {
            (_, "type") => {}
            ("stdio", "command") if member.is_string() => command = member.as_str(),
            ("stdio", "args") if strings(member).is_some() => args = strings(member),
            ("stdio", "env") if string_map(member).is_some() => env = string_map(member),
            ("http", "url") if member.is_string() => url = member.as_str(),
            ("http", "headers") if string_map(member).is_some() => headers = string_map(member),
            _ => extra.push(key.clone()),
        }
    }
    match (kind, command, url) {
        _ if !extra.is_empty() => Err(Beyond::Keys(extra)),
        ("stdio", Some(command), _) => Ok(Server::Stdio {
            command: command.to_string(),
            args: args.unwrap_or_default(),
            env: env.unwrap_or_default(),
        }),
        ("http", _, Some(url)) => Ok(Server::Http {
            url: url.to_string(),
            headers: headers.unwrap_or_default(),
        }),
        ("stdio", None, _) => Err(Beyond::Keys(vec!["command".into()])),
        _ => Err(Beyond::Keys(vec!["url".into()])),
    }
}

/// `mcpServers` of `.mcp.json`, in file order; `None` when the file holds anything else.
pub fn servers(value: &Value) -> Option<Vec<(String, Result<Server, Beyond>)>> {
    let object = value.as_object()?;
    if object.keys().any(|k| k != "mcpServers") {
        return None;
    }
    let servers = match object.get("mcpServers") {
        Some(Value::Object(servers)) => servers,
        None => return Some(Vec::new()),
        Some(_) => return None,
    };
    Some(
        servers
            .iter()
            .map(|(name, v)| (name.clone(), server(v)))
            .collect(),
    )
}

/// M1 §6's `.mcp.json` of `servers`.
pub fn render_servers(servers: &[(String, Server)]) -> escadre_provider::Result<String> {
    let mut out = Map::new();
    for (name, server) in servers {
        let mut entry = Map::new();
        match server {
            Server::Stdio { command, args, env } => {
                entry.insert("command".into(), Value::from(command.as_str()));
                if !args.is_empty() {
                    entry.insert("args".into(), Value::from(args.clone()));
                }
                if !env.is_empty() {
                    entry.insert("env".into(), object(env));
                }
            }
            Server::Http { url, headers } => {
                entry.insert("type".into(), Value::from("http"));
                entry.insert("url".into(), Value::from(url.as_str()));
                if !headers.is_empty() {
                    entry.insert("headers".into(), object(headers));
                }
            }
        }
        out.insert(name.clone(), Value::Object(entry));
    }
    let mut file = Map::new();
    file.insert("mcpServers".into(), Value::Object(out));
    json(&Value::Object(file))
}

fn object(entries: &[(String, String)]) -> Value {
    Value::Object(
        entries
            .iter()
            .map(|(k, v)| (k.clone(), Value::from(v.as_str())))
            .collect(),
    )
}

/// The model rule for `.claude/settings.json`: the text as Escadre would write the values it
/// holds, or the text itself when it holds anything else or doesn't parse.
pub fn normalize_settings(text: &str) -> escadre_provider::Result<String> {
    match parse_json(text).ok().as_ref().and_then(settings) {
        Some(found) if found.other.is_empty() => render_settings(&found),
        _ => Ok(text.to_string()),
    }
}

/// The model rule for `.mcp.json`.
pub fn normalize_servers(text: &str) -> escadre_provider::Result<String> {
    let Some(found) = parse_json(text).ok().as_ref().and_then(servers) else {
        return Ok(text.to_string());
    };
    let fits: Option<Vec<(String, Server)>> = found
        .into_iter()
        .map(|(name, server)| server.ok().map(|s| (name, s)))
        .collect();
    match fits {
        Some(servers) => render_servers(&servers),
        None => Ok(text.to_string()),
    }
}
