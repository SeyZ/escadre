//! The files `inspect` reads besides the workspace (M8 spec §9.8), parsed into what its rows
//! check. TOML goes through `toml_edit`, JSON through the kit's `value_at`. A file that doesn't
//! parse keeps only where it stops, never its text, since it can hold secrets.

use escadre_provider::kit::json_keys::{Syntax, value_at};
use escadre_provider::kit::toml_write::position;
use toml_edit::{DocumentMut, Item, TableLike, Value};

/// Where a file stops parsing, 1-based, the column in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct At {
    pub line: usize,
    pub column: usize,
}

/// What `inspect`'s rows read in one file. Empty for what the file doesn't hold.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Settings {
    /// Every `permission_mode` key, in any table, in file order: a string's text, any other
    /// value as TOML writes it.
    pub modes: Vec<String>,
    /// `[sandbox] profile`, as `modes` writes a value.
    pub profile: Option<String>,
    /// `[sandbox] auto_allow_bash` when it's set. A value that isn't a boolean counts as `true`,
    /// since only `false` keeps the prompts.
    pub auto_allow_bash: Option<bool>,
    /// The allow rules in the file's compact form (`Bash(git *)`), in file order.
    pub allows: Vec<String>,
    /// The names of the MCP servers the file defines, in file order.
    pub servers: Vec<String>,
}

/// The permission filters Grok Build documents, as compact rules spell them.
const FILTERS: [&str; 7] = [
    "Bash",
    "Edit",
    "Read",
    "Grep",
    "MCPTool",
    "WebFetch",
    "WebSearch",
];

/// A Grok Build TOML file: a config layer or a project's `.grok/config.toml`.
pub fn toml(text: &str) -> Result<Settings, At> {
    let doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
        let (line, column) = position(text, e.span().map_or(0, |span| span.start));
        At { line, column }
    })?;
    let root = doc.as_table();
    let mut settings = Settings::default();
    modes(root, &mut settings.modes);
    if let Some(sandbox) = root.get("sandbox").and_then(Item::as_table_like) {
        settings.profile = sandbox.get("profile").map(written);
        settings.auto_allow_bash = sandbox
            .get("auto_allow_bash")
            .map(|item| item.as_bool().unwrap_or(true));
    }
    if let Some(permission) = root.get("permission").and_then(Item::as_table_like) {
        for (key, item) in permission.iter() {
            match key {
                "allow" => settings.allows.extend(strings(item)),
                "rules" => settings.allows.extend(rules(item)),
                _ => {}
            }
        }
    }
    if let Some(servers) = root.get("mcp_servers").and_then(Item::as_table_like) {
        settings.servers = servers.iter().map(|(name, _)| name.to_string()).collect();
    }
    Ok(settings)
}

/// A file Grok Build reads MCP servers from for compatibility: `mcpServers`' names.
pub fn mcp_json(text: &str) -> Result<Settings, At> {
    let value = json(text)?;
    let servers = value
        .get("mcpServers")
        .and_then(serde_json::Value::as_object)
        .map(|servers| servers.keys().cloned().collect())
        .unwrap_or_default();
    Ok(Settings {
        servers,
        ..Settings::default()
    })
}

/// `.claude/settings.local.json`: the strings of `permissions.allow`.
pub fn claude_settings(text: &str) -> Result<Settings, At> {
    let value = json(text)?;
    let allows = value
        .pointer("/permissions/allow")
        .and_then(serde_json::Value::as_array)
        .map(|rules| {
            rules
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    Ok(Settings {
        allows,
        ..Settings::default()
    })
}

/// Plain JSON, with the kit's line and column (characters) where it stops (R15). Blank text
/// holds nothing, as M4 reads a blank settings file.
fn json(text: &str) -> Result<serde_json::Value, At> {
    if text.trim().is_empty() {
        return Ok(serde_json::Value::Null);
    }
    value_at(text, Syntax::Json).map_err(|(line, column)| At { line, column })
}

/// A value as `Settings` keeps it: a string's text, anything else as TOML writes the value alone,
/// without the comment or blanks around it.
fn written(item: &Item) -> String {
    match (item.as_str(), item.as_value()) {
        (Some(text), _) => text.to_string(),
        (None, Some(value)) => value.clone().decorated("", "").to_string(),
        (None, None) => item.to_string().trim().to_string(),
    }
}

/// Every `permission_mode` in `table` and the tables inside it, in file order.
fn modes(table: &dyn TableLike, found: &mut Vec<String>) {
    for (key, item) in table.iter() {
        if key == "permission_mode" {
            found.push(written(item));
        } else {
            item_modes(item, found);
        }
    }
}

fn item_modes(item: &Item, found: &mut Vec<String>) {
    if let Some(table) = item.as_table_like() {
        modes(table, found);
    } else if let Some(tables) = item.as_array_of_tables() {
        for table in tables.iter() {
            modes(table, found);
        }
    } else if let Some(array) = item.as_array() {
        array.iter().for_each(|value| value_modes(value, found));
    }
}

fn value_modes(value: &Value, found: &mut Vec<String>) {
    match value {
        Value::InlineTable(table) => modes(table, found),
        Value::Array(array) => array.iter().for_each(|value| value_modes(value, found)),
        _ => {}
    }
}

/// The strings of an array.
fn strings(item: &Item) -> Vec<String> {
    item.as_array()
        .map(|array| {
            array
                .iter()
                .filter_map(Value::as_str)
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// `permission.rules`' allow rules (`{ action = "allow", tool = "bash", pattern = "git *" }`),
/// in the compact form: `Bash(git *)`, or `Read` without a pattern. A tool Grok Build documents
/// takes the filter's spelling; another keeps its own.
fn rules(item: &Item) -> Vec<String> {
    let tables: Vec<&dyn TableLike> = if let Some(tables) = item.as_array_of_tables() {
        tables.iter().map(|t| t as &dyn TableLike).collect()
    } else if let Some(array) = item.as_array() {
        array
            .iter()
            .filter_map(Value::as_inline_table)
            .map(|t| t as &dyn TableLike)
            .collect()
    } else {
        Vec::new()
    };
    tables
        .into_iter()
        .filter(|rule| rule.get("action").and_then(Item::as_str) == Some("allow"))
        .filter_map(|rule| {
            let tool = rule.get("tool").and_then(Item::as_str)?;
            let filter = FILTERS
                .into_iter()
                .find(|filter| filter.eq_ignore_ascii_case(tool))
                .unwrap_or(tool);
            Some(match rule.get("pattern").and_then(Item::as_str) {
                Some(pattern) => format!("{filter}({pattern})"),
                None => filter.to_string(),
            })
        })
        .collect()
}
