//! `W/.codex/config.toml` read back into the keys and tables M3 writes (M7 spec §4, M3 §3),
//! parsed with `toml_edit`: `normalize` renders what fits with M3's serializer, and `import`
//! names what doesn't.

use toml_edit::{DocumentMut, Item, Key, TableLike};

use crate::config::HEADER;
use crate::line_and_column;
use crate::toml::{self, Table, Value};

/// A value as TOML wrote it, in the shapes M3 writes.
#[derive(Clone, Debug, PartialEq)]
pub enum Scalar {
    Str(String),
    Bool(bool),
    List(Vec<String>),
    Map(Vec<(String, String)>),
    /// Anything else: a number, a date, a nested table where a value goes.
    Other,
}

/// One `[mcp_servers.<name>]` table.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Server {
    pub name: String,
    /// Its keys in file order, `tools` aside.
    pub entries: Vec<(String, Scalar)>,
    /// `[mcp_servers.<name>.tools.<tool>]` tables in file order, their keys in file order.
    pub tools: Vec<(String, Vec<(String, Scalar)>)>,
}

impl Server {
    pub fn get(&self, key: &str) -> Option<&Scalar> {
        self.entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

/// The file, sorted into M3's parts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    /// Top-level keys in file order.
    pub top: Vec<(String, Scalar)>,
    pub sandbox_workspace_write: Vec<(String, Scalar)>,
    pub features: Vec<(String, Scalar)>,
    pub servers: Vec<Server>,
    /// Top-level tables M3 never writes, in file order.
    pub other_tables: Vec<String>,
    /// The file uses syntax only TOML 1.1 has (see `table_is_newer`).
    pub newer_syntax: bool,
}

impl Config {
    pub fn get(&self, key: &str) -> Option<&Scalar> {
        self.top.iter().find(|(k, _)| k == key).map(|(_, v)| v)
    }
}

/// Where a file that doesn't parse goes wrong, 1-based; never its text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Invalid {
    pub line: usize,
    pub column: usize,
}

fn scalar(item: &Item) -> Scalar {
    if let Some(table) = item.as_table_like() {
        let entries: Option<Vec<(String, String)>> = table
            .iter()
            .map(|(k, v)| Some((k.to_string(), v.as_str()?.to_string())))
            .collect();
        return entries.map_or(Scalar::Other, Scalar::Map);
    }
    if let Some(text) = item.as_str() {
        return Scalar::Str(text.to_string());
    }
    if let Some(flag) = item.as_bool() {
        return Scalar::Bool(flag);
    }
    if let Some(array) = item.as_array() {
        let items: Option<Vec<String>> =
            array.iter().map(|v| v.as_str().map(String::from)).collect();
        return items.map_or(Scalar::Other, Scalar::List);
    }
    Scalar::Other
}

fn entries(table: &dyn TableLike) -> Vec<(String, Scalar)> {
    table
        .iter()
        .map(|(k, v)| (k.to_string(), scalar(v)))
        .collect()
}

/// TOML 1.1 syntax, which `toml_edit` reads but a Codex built on a TOML 1.0 parser refuses: a
/// `\x` or `\e` escape in a basic string or key, and an inline table that spans lines or ends
/// with a comma. (1.1's times without seconds aren't a value M3 writes, so they stay outside the
/// model anyway.) A parsed document holds the text as written, so the raw forms tell.
fn table_is_newer(table: &dyn TableLike) -> bool {
    table.iter().any(|(name, item)| {
        table
            .get_key_value(name)
            .is_some_and(|(key, _)| key_is_newer(key))
            || item_is_newer(item)
    })
}

fn item_is_newer(item: &Item) -> bool {
    match item {
        Item::Value(value) => value_is_newer(value),
        Item::Table(table) => table_is_newer(table),
        Item::ArrayOfTables(tables) => tables.iter().any(|t| table_is_newer(t)),
        Item::None => false,
    }
}

fn value_is_newer(value: &toml_edit::Value) -> bool {
    match value {
        toml_edit::Value::String(text) => text
            .as_repr()
            .and_then(|repr| repr.as_raw().as_str())
            .is_some_and(newer_escape),
        toml_edit::Value::Array(items) => items.iter().any(value_is_newer),
        toml_edit::Value::InlineTable(inline) => {
            let mut bare = inline.clone();
            bare.decor_mut().clear();
            // Also flags a multi-line string or array inside the inline table, which TOML 1.0
            // allows: M3 never writes one, and a difference is the safe side to err on.
            inline.trailing_comma() || bare.to_string().contains('\n') || table_is_newer(inline)
        }
        _ => false,
    }
}

fn key_is_newer(key: &Key) -> bool {
    key.as_repr()
        .and_then(|repr| repr.as_raw().as_str())
        .is_some_and(newer_escape)
}

/// A basic string (`"…"` or `"""…"""`) as written, holding a `\x` or `\e` escape.
fn newer_escape(raw: &str) -> bool {
    if !raw.starts_with('"') {
        return false;
    }
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' && matches!(chars.next(), Some('x' | 'e')) {
            return true;
        }
    }
    false
}

/// Reads `text`. Key order inside each table is the file's; tables are sorted into M3's parts.
pub fn parse(text: &str) -> Result<Config, Invalid> {
    let doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
        let (line, column) = line_and_column(text, e.span().map_or(0, |span| span.start));
        Invalid { line, column }
    })?;
    let mut config = Config {
        newer_syntax: table_is_newer(doc.as_table()),
        ..Config::default()
    };
    for (key, item) in doc.as_table().iter() {
        match (key, item.as_table_like()) {
            ("sandbox_workspace_write", Some(t)) => config.sandbox_workspace_write = entries(t),
            ("features", Some(t)) => config.features = entries(t),
            ("mcp_servers", Some(t)) => {
                for (name, server) in t.iter() {
                    let Some(server) = server.as_table_like() else {
                        config.servers.push(Server {
                            name: name.to_string(),
                            entries: vec![(String::new(), Scalar::Other)],
                            tools: Vec::new(),
                        });
                        continue;
                    };
                    let mut found = Server {
                        name: name.to_string(),
                        ..Server::default()
                    };
                    for (k, v) in server.iter() {
                        match (k, v.as_table_like()) {
                            ("tools", Some(tools)) => {
                                for (tool, keys) in tools.iter() {
                                    let keys = keys
                                        .as_table_like()
                                        .map(entries)
                                        .unwrap_or_else(|| vec![(String::new(), Scalar::Other)]);
                                    found.tools.push((tool.to_string(), keys));
                                }
                            }
                            _ => found.entries.push((k.to_string(), scalar(v))),
                        }
                    }
                    config.servers.push(found);
                }
            }
            // A `[table]` M3 never writes; an inline table under another key is a value.
            (_, Some(_)) if item.is_table() => config.other_tables.push(key.to_string()),
            _ => config.top.push((key.to_string(), scalar(item))),
        }
    }
    Ok(config)
}

/// The values M3 writes for each top-level key.
pub const TOP: [(&str, &[&str]); 5] = [
    ("model", &[]),
    ("approval_policy", &["on-request", "never"]),
    ("approvals_reviewer", &["user"]),
    ("sandbox_mode", &["workspace-write", "read-only"]),
    ("web_search", &["live", "disabled"]),
];

/// The keys M3 writes in a server table, in its order.
pub const SERVER_KEYS: [&str; 11] = [
    "command",
    "args",
    "env",
    "env_vars",
    "url",
    "bearer_token_env_var",
    "env_http_headers",
    "http_headers",
    "enabled",
    "default_tools_approval_mode",
    "disabled_tools",
];

/// `value` is one M3 writes for `key` of a server table.
pub fn server_value(key: &str, value: &Scalar) -> bool {
    match (key, value) {
        ("command" | "url" | "bearer_token_env_var", Scalar::Str(_)) => true,
        ("args" | "env_vars" | "disabled_tools", Scalar::List(_)) => true,
        ("env" | "env_http_headers" | "http_headers", Scalar::Map(_)) => true,
        ("enabled", Scalar::Bool(false)) => true,
        ("default_tools_approval_mode", Scalar::Str(mode)) => mode == "approve" || mode == "prompt",
        _ => false,
    }
}

fn to_value(value: &Scalar) -> Option<Value> {
    match value {
        Scalar::Str(text) => Some(Value::Str(text.clone())),
        Scalar::Bool(flag) => Some(Value::Bool(*flag)),
        Scalar::List(items) if !items.is_empty() => Some(Value::List(items.clone())),
        Scalar::Map(entries) if !entries.is_empty() => Some(Value::Map(entries.clone())),
        _ => None,
    }
}

/// `config` as M3's serializer writes it, header included; `None` when it holds anything M3
/// never writes: another key or table, or another value.
pub fn render(config: &Config) -> Option<String> {
    if !config.other_tables.is_empty() || config.newer_syntax {
        return None;
    }
    let mut top = Vec::new();
    for (key, value) in &config.top {
        let allowed = TOP.iter().find(|(k, _)| k == key)?.1;
        match value {
            Scalar::Str(text) if allowed.is_empty() || allowed.contains(&text.as_str()) => {}
            _ => return None,
        }
    }
    for (key, _) in TOP {
        if let Some(value) = config.get(key).and_then(to_value) {
            top.push((key.to_string(), value));
        }
    }
    let mut tables = Vec::new();
    // M3 writes `network_access` either way, and `shell_tool` only as `false`.
    for (path, entries, key, written) in [
        (
            "sandbox_workspace_write",
            &config.sandbox_workspace_write,
            "network_access",
            &[true, false][..],
        ),
        ("features", &config.features, "shell_tool", &[false][..]),
    ] {
        match entries.as_slice() {
            [] => {}
            [(k, Scalar::Bool(flag))] if k == key && written.contains(flag) => tables.push(Table {
                path: vec![path.into()],
                entries: vec![(key.into(), Value::Bool(*flag))],
            }),
            _ => return None,
        }
    }
    for server in &config.servers {
        if server.entries.iter().any(|(k, v)| !server_value(k, v)) {
            return None;
        }
        let entries = SERVER_KEYS
            .iter()
            .filter_map(|key| Some((key.to_string(), to_value(server.get(key)?)?)))
            .collect();
        let path = vec!["mcp_servers".to_string(), server.name.clone()];
        tables.push(Table {
            path: path.clone(),
            entries,
        });
        let mut approve = Vec::new();
        let mut prompt = Vec::new();
        for (tool, keys) in &server.tools {
            match keys.as_slice() {
                [(k, Scalar::Str(mode))] if k == "approval_mode" && mode == "approve" => {
                    approve.push(tool)
                }
                [(k, Scalar::Str(mode))] if k == "approval_mode" && mode == "prompt" => {
                    prompt.push(tool)
                }
                _ => return None,
            }
        }
        for (tools, mode) in [(approve, "approve"), (prompt, "prompt")] {
            for tool in tools {
                let mut path = path.clone();
                path.extend(["tools".to_string(), tool.clone()]);
                tables.push(Table {
                    path,
                    entries: vec![("approval_mode".into(), toml::str(mode))],
                });
            }
        }
    }
    Some(toml::document(HEADER, &top, &tables))
}

/// The model rule for `.codex/config.toml`: the text as M3 would write the values it holds, or
/// the text itself when it holds anything else or doesn't parse.
pub fn normalize(text: &str) -> String {
    parse(text)
        .ok()
        .as_ref()
        .and_then(render)
        .unwrap_or_else(|| text.to_string())
}
