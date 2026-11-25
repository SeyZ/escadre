//! `.gemini/settings.json` as the values Escadre writes (M8 spec §4.3, §4.5): `render` gives
//! Escadre's bytes for them, `parse` reads a file back into them and names what lies outside
//! them, and `normalize` is M7's model rule (§4.9).

use escadre_provider::kit::json_keys::{Syntax, value_at};
use escadre_provider::kit::workspace;
use serde_json::{Map, Value};

/// How Gemini CLI reaches a server.
#[derive(Clone, Debug, PartialEq)]
pub enum Transport {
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

/// One `mcpServers` entry.
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    pub name: String,
    pub transport: Transport,
    /// `excludeTools`.
    pub exclude: Vec<String>,
}

/// The values of the file: `model.name`, `general.defaultApprovalMode` and `mcpServers`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    pub model: Option<String>,
    pub mode: Option<String>,
    pub servers: Vec<Server>,
}

/// `model`, `general`, then `mcpServers`, each only when it holds something; in a server,
/// `command`, `args`, `env` or `httpUrl`, `headers`, then `excludeTools`, each only when it isn't
/// empty.
pub fn render(settings: &Settings) -> String {
    let mut out = Map::new();
    if let Some(model) = &settings.model {
        out.insert("model".into(), object([("name", model.as_str().into())]));
    }
    if let Some(mode) = &settings.mode {
        out.insert(
            "general".into(),
            object([("defaultApprovalMode", mode.as_str().into())]),
        );
    }
    if !settings.servers.is_empty() {
        let servers = settings
            .servers
            .iter()
            .map(|server| (server.name.clone(), entry(server)))
            .collect();
        out.insert("mcpServers".into(), Value::Object(servers));
    }
    workspace::json(&Value::Object(out))
}

fn entry(server: &Server) -> Value {
    let mut out = Map::new();
    let pairs = |entries: &[(String, String)]| {
        Value::Object(
            entries
                .iter()
                .map(|(key, value)| (key.clone(), value.as_str().into()))
                .collect(),
        )
    };
    match &server.transport {
        Transport::Stdio { command, args, env } => {
            out.insert("command".into(), command.as_str().into());
            if !args.is_empty() {
                out.insert("args".into(), args.clone().into());
            }
            if !env.is_empty() {
                out.insert("env".into(), pairs(env));
            }
        }
        Transport::Http { url, headers } => {
            out.insert("httpUrl".into(), url.as_str().into());
            if !headers.is_empty() {
                out.insert("headers".into(), pairs(headers));
            }
        }
    }
    if !server.exclude.is_empty() {
        out.insert("excludeTools".into(), server.exclude.clone().into());
    }
    Value::Object(out)
}

fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.to_string(), value))
            .collect(),
    )
}

/// One `mcpServers` entry as the file holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub name: String,
    /// `None` when the entry isn't an object, or has neither a `command` nor an `httpUrl` string.
    pub transport: Option<Transport>,
    pub exclude: Vec<String>,
    /// Its keys outside the model for its transport, or of the wrong type, in file order.
    pub beyond: Vec<String>,
}

/// The file sorted into the model and what lies outside it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct File {
    pub model: Option<String>,
    /// `general.defaultApprovalMode` as written.
    pub mode: Option<Value>,
    pub servers: Vec<Entry>,
    /// Members outside the model, in file order: top-level keys, `model.<key>` and
    /// `general.<key>`, or `the whole file` when it isn't an object.
    pub other: Vec<String>,
}

/// Where a file that isn't JSON goes wrong, 1-based and counted in characters; never its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid {
    pub line: usize,
    pub column: usize,
}

/// Reads `text` as strict JSON, so a comment or a trailing comma is an error and import never
/// drops one silently. Blank text is an empty file.
pub fn parse(text: &str) -> Result<File, Invalid> {
    // A blank file holds nothing, as `json_keys::parse` reads one.
    if text.trim().is_empty() {
        return Ok(File::default());
    }
    let value = value_at(text, Syntax::Json).map_err(|(line, column)| Invalid { line, column })?;
    let mut file = File::default();
    let Value::Object(top) = value else {
        file.other.push("the whole file".into());
        return Ok(file);
    };
    for (key, member) in top {
        match (key.as_str(), member) {
            ("model", Value::Object(model)) => {
                for (k, v) in model {
                    match v {
                        Value::String(name) if k == "name" => file.model = Some(name),
                        _ => file.other.push(format!("model.{k}")),
                    }
                }
            }
            ("general", Value::Object(general)) => {
                for (k, v) in general {
                    match k.as_str() {
                        "defaultApprovalMode" => file.mode = Some(v),
                        _ => file.other.push(format!("general.{k}")),
                    }
                }
            }
            ("mcpServers", Value::Object(servers)) => {
                file.servers = servers
                    .into_iter()
                    .map(|(name, entry)| parse_entry(name, &entry))
                    .collect();
            }
            _ => file.other.push(key),
        }
    }
    Ok(file)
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

/// A server is stdio when it has a `command` string, else http when it has an `httpUrl` string.
fn parse_entry(name: String, value: &Value) -> Entry {
    let mut entry = Entry {
        name,
        transport: None,
        exclude: Vec::new(),
        beyond: Vec::new(),
    };
    let Some(fields) = value.as_object() else {
        return entry;
    };
    let text = |key: &str| fields.get(key).and_then(Value::as_str).map(String::from);
    let (command, url) = (text("command"), text("httpUrl"));
    let (stdio, http) = (command.is_some(), command.is_none() && url.is_some());
    let (mut args, mut env, mut headers) = (Vec::new(), Vec::new(), Vec::new());
    for (key, member) in fields {
        let managed = match key.as_str() {
            "command" => stdio,
            "httpUrl" => http,
            "args" if stdio => take(strings(member), &mut args),
            "env" if stdio => take(string_map(member), &mut env),
            "headers" if http => take(string_map(member), &mut headers),
            "excludeTools" => take(strings(member), &mut entry.exclude),
            _ => false,
        };
        if !managed {
            entry.beyond.push(key.clone());
        }
    }
    entry.transport = match (command, url) {
        (Some(command), _) => Some(Transport::Stdio { command, args, env }),
        (None, Some(url)) => Some(Transport::Http { url, headers }),
        (None, None) => None,
    };
    entry
}

/// Puts `found` in `into`; whether there was something to put.
fn take<T>(found: Option<T>, into: &mut T) -> bool {
    match found {
        Some(value) => {
            *into = value;
            true
        }
        None => false,
    }
}

/// The model rule for `.gemini/settings.json`: Escadre's bytes for the values `text` holds, an
/// absent value staying absent; `text` itself when it isn't JSON or holds anything else.
pub fn normalize(text: &str) -> String {
    // Escadre never writes a blank file, so a blank one stays itself.
    if text.trim().is_empty() {
        return text.to_string();
    }
    let Ok(file) = parse(text) else {
        return text.to_string();
    };
    let mode = match &file.mode {
        None => None,
        Some(Value::String(mode)) if mode == "default" || mode == "auto_edit" => Some(mode.clone()),
        Some(_) => return text.to_string(),
    };
    let servers: Option<Vec<Server>> = file
        .servers
        .into_iter()
        .map(|entry| match entry.transport {
            Some(transport) if entry.beyond.is_empty() => Some(Server {
                name: entry.name,
                transport,
                exclude: entry.exclude,
            }),
            _ => None,
        })
        .collect();
    match servers {
        Some(servers) if file.other.is_empty() => render(&Settings {
            model: file.model,
            mode,
            servers,
        }),
        _ => text.to_string(),
    }
}
