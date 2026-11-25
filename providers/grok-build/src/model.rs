//! `W/.grok/config.toml` read back into what `render` writes from (M8 spec §9.3, §9.9; M7 spec
//! §4), parsed with `toml_edit`: `list` maps it to the agent's rights and tools and names what
//! doesn't fit, and `normalize` renders it again when everything fits. A rule or a server name
//! that looks like it holds a secret is only counted, never kept (DECISIONS 80, 82, 94).

use escadre_provider::kit::grammar::{is_mcp_tool_name, is_tool_name};
use escadre_provider::kit::import::looks_secret;
use escadre_provider::kit::rights::{Level, level};
use escadre_provider::kit::toml_write::position;
use escadre_provider::{AgentSpec, BuiltinRight, Right, Rights, ToolSpec};
use indexmap::IndexMap;
use toml_edit::{DocumentMut, Item, TableLike};

use crate::config;
use crate::sources::At;

/// One `[mcp_servers.<name>]` table with exactly one of `command` and `url`.
#[derive(Clone, Debug, PartialEq)]
pub struct Server {
    /// Its `command`, `args` and `env`, or its `url` and `headers`, as written.
    pub tool: ToolSpec,
    /// `enabled = false`.
    pub off: bool,
}

impl Server {
    /// Its `env` or `headers`.
    pub fn values(&self) -> &IndexMap<String, String> {
        match &self.tool {
            ToolSpec::Stdio { env, .. } => env,
            ToolSpec::Http { headers, .. } => headers,
        }
    }
}

/// What the file holds, sorted into what `render` writes and what it doesn't.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Config {
    /// The rules `render` writes, as rights, each list in file order and each rule once: `Bash`
    /// and `Edit` in `allow`, `MCPTool(<tool>__<name>)` in any list.
    pub rights: Rights,
    /// The servers whose names Escadre can use, in file order.
    pub servers: Vec<Server>,
    /// `permission.rules` is there.
    pub structured: bool,
    /// Rules in `ask` or `deny` that `render` never writes there, in file order.
    pub unwritable: Vec<(Level, String)>,
    /// Rules in `allow` that `render` never writes, in file order.
    pub inexpressible: Vec<String>,
    /// A rule looks like it holds a secret: it's in none of the lists above.
    pub secret_rule: bool,
    /// Keys `render` never writes, dotted (`plugins`, `mcp_servers.github.cwd`), in file order.
    pub other: Vec<String>,
    /// One of `other` can restrict the agent, so removing it could let the agent do more.
    pub restricts: bool,
    /// `[mcp_servers]` names that aren't M1 tool names or look like a secret, in file order,
    /// each with whether its table sets `enabled = false`.
    pub bad_names: Vec<(String, bool)>,
}

impl Config {
    fn other(&mut self, key: String, restricts: bool) {
        self.other.push(key);
        self.restricts |= restricts;
    }

    fn permission(&mut self, table: &dyn TableLike) {
        for (key, item) in table.iter() {
            let at = match key {
                "allow" => Level::Allow,
                "ask" => Level::Ask,
                "deny" => Level::Deny,
                "rules" => {
                    self.structured = true;
                    continue;
                }
                // `permission_mode` may live here, and nothing else is documented.
                _ => {
                    self.other(format!("permission.{key}"), true);
                    continue;
                }
            };
            let Some(rules) = strings(item) else {
                self.other(format!("permission.{key}"), at != Level::Allow);
                continue;
            };
            for rule in rules {
                self.rule(at, rule);
            }
        }
    }

    fn rule(&mut self, at: Level, rule: String) {
        // DECISIONS 82: never quoted, never a right.
        if looks_secret(&rule) {
            self.secret_rule = true;
            return;
        }
        let right =
            right_of(&rule).filter(|r| at == Level::Allow || matches!(r, Right::Mcp { .. }));
        let Some(right) = right else {
            match at {
                Level::Allow => self.inexpressible.push(rule),
                _ => self.unwritable.push((at, rule)),
            }
            return;
        };
        let list = match at {
            Level::Allow => &mut self.rights.allow,
            Level::Ask => &mut self.rights.ask,
            _ => &mut self.rights.deny,
        };
        // A rule twice in one list is the same rule (as DECISIONS 103 reads cursor's).
        if !list.contains(&right) {
            list.push(right);
        }
    }

    fn server(&mut self, name: &str, item: &Item) {
        // DECISIONS 87 R2, 94: the one gate on server names, before anything else is read.
        if !is_tool_name(name) || looks_secret(name) {
            let off = item
                .as_table_like()
                .and_then(|table| table.get("enabled"))
                .and_then(Item::as_bool)
                == Some(false);
            self.bad_names.push((name.to_string(), off));
            return;
        }
        let at = format!("mcp_servers.{name}");
        let Some(table) = item.as_table_like() else {
            self.other(at, false);
            return;
        };
        let text = |key: &str| table.get(key).and_then(Item::as_str).map(String::from);
        let off = table.get("enabled").and_then(Item::as_bool) == Some(false);
        let mut tool = match (text("command"), text("url")) {
            (Some(command), None) => ToolSpec::Stdio {
                name: name.into(),
                command,
                args: Vec::new(),
                env: IndexMap::new(),
            },
            (None, Some(url)) => ToolSpec::Http {
                name: name.into(),
                url,
                headers: IndexMap::new(),
            },
            // Not a server Escadre can write; turned off, it overrides one defined elsewhere.
            _ => {
                let restricts = off || table.contains_key("disabled_tools");
                self.other(at, restricts);
                return;
            }
        };
        for (key, value) in table.iter() {
            let fits = match (&mut tool, key) {
                (_, "enabled") => value.as_bool() == Some(false),
                (ToolSpec::Stdio { .. }, "command") | (ToolSpec::Http { .. }, "url") => true,
                (ToolSpec::Stdio { args, .. }, "args") => {
                    strings(value).map(|found| *args = found).is_some()
                }
                (ToolSpec::Stdio { env: map, .. }, "env")
                | (ToolSpec::Http { headers: map, .. }, "headers") => {
                    pairs(value).map(|found| *map = found).is_some()
                }
                _ => false,
            };
            if !fits {
                let restricts =
                    key == "disabled_tools" || (key == "enabled" && value.as_bool().is_none());
                self.other(format!("{at}.{key}"), restricts);
            }
        }
        self.servers.push(Server { tool, off });
    }

    /// Everything the file holds is something `render` writes, the way it writes it: no other
    /// key or rule, server names Escadre accepts, and a server turned off exactly when its
    /// `<tool>.*` is denied, then without `env` or `headers`.
    fn fits(&self) -> bool {
        let clean = !self.structured
            && !self.secret_rule
            && self.unwritable.is_empty()
            && self.inexpressible.is_empty()
            && self.other.is_empty()
            && self.bad_names.is_empty();
        clean
            && self.servers.iter().all(|server| {
                let denied = level(&self.rights, &all(server.tool.name())) == Level::Deny;
                server.off == denied && (!server.off || server.values().is_empty())
            })
    }

    /// The agent parts `render` writes this file from.
    fn agent(&self) -> AgentSpec {
        AgentSpec {
            rights: self.rights.clone(),
            tools: self.servers.iter().map(|s| s.tool.clone()).collect(),
            ..AgentSpec::default()
        }
    }
}

/// `<tool>.*`.
pub fn all(tool: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: "*".into(),
    }
}

/// Reads `text`. Each list and each table keeps the file's order. A file that doesn't parse
/// gives only where it stops, never the parser's message, which quotes the text.
pub fn parse(text: &str) -> Result<Config, At> {
    let doc: DocumentMut = text.parse().map_err(|e: toml_edit::TomlError| {
        let (line, column) = position(text, e.span().map_or(0, |span| span.start));
        At { line, column }
    })?;
    let mut config = Config::default();
    for (key, item) in doc.as_table().iter() {
        match (key, item.as_table_like()) {
            ("permission", Some(table)) => config.permission(table),
            ("mcp_servers", Some(servers)) => {
                for (name, server) in servers.iter() {
                    config.server(name, server);
                }
            }
            ("permission", None) => config.other(key.into(), true),
            // DECISIONS 123, 127 (a): a project plugin switch that may turn something off may
            // override your user config, so it restricts unless it only enables.
            ("plugins", _) => config.other(key.into(), turns_off(item)),
            _ => config.other(key.into(), false),
        }
    }
    Ok(config)
}

/// The model rule for `.grok/config.toml`: `render`'s output for what `text` holds when it holds
/// nothing else, else `text`.
pub fn normalize(text: &str) -> String {
    parse(text)
        .ok()
        .filter(Config::fits)
        .and_then(|config| config::render(&config.agent()))
        .unwrap_or_else(|| text.to_string())
}

/// The right a rule `render` writes stands for: bare `Bash` and `Edit`, `MCPTool(<tool>__<name>)`
/// and `MCPTool(<tool>__*)`, for an M1 tool name and an MCP tool name.
fn right_of(rule: &str) -> Option<Right> {
    match rule {
        "Bash" => return Some(Right::Builtin(BuiltinRight::Shell)),
        "Edit" => return Some(Right::Builtin(BuiltinRight::FilesWrite)),
        _ => {}
    }
    let inner = rule.strip_prefix("MCPTool(")?.strip_suffix(')')?;
    let (tool, name) = inner.split_once("__")?;
    (is_tool_name(tool) && (name == "*" || is_mcp_tool_name(name))).then(|| Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    })
}

/// An array of strings.
fn strings(item: &Item) -> Option<Vec<String>> {
    item.as_array()?
        .iter()
        .map(|value| value.as_str().map(String::from))
        .collect()
}

/// A table of strings, inline or not, in its order.
fn pairs(item: &Item) -> Option<IndexMap<String, String>> {
    item.as_table_like()?
        .iter()
        .map(|(key, value)| Some((key.to_string(), value.as_str()?.to_string())))
        .collect()
}

/// `plugins` holds anything but enables: each entry must be `<plugin> = true` or a
/// `[plugins.<plugin>]` table of `enabled = true`. Anything else (`lint = false`,
/// `disabled = ["lint"]`, `[plugins.lint] disabled = true`, `enabled = "false"`) may turn
/// something off; only enables are safe to remove, as that narrows the agent (DECISIONS 127 a).
fn turns_off(plugins: &Item) -> bool {
    let Some(plugins) = plugins.as_table_like() else {
        return true;
    };
    !plugins.iter().all(|(_, plugin)| {
        is_true(plugin)
            || plugin.as_table_like().is_some_and(|switches| {
                switches
                    .iter()
                    .all(|(key, value)| key == "enabled" && is_true(value))
            })
    })
}

fn is_true(item: &Item) -> bool {
    item.as_bool() == Some(true)
}
