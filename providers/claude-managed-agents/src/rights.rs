//! Rights as permission policies (M6 spec §5.6). Every right is expressible; an unlisted one
//! gets the narrowest behavior any built-in file provider gives it, so a switch never widens it.

use escadre_provider::{AgentSpec, BuiltinRight, Right, ToolSpec};
use serde_json::{Value, json};

/// How a tool may run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Setting {
    Off,
    Allow,
    Ask,
}

impl Setting {
    /// `{"enabled": false}` or `{"enabled": true, "permission_policy": {"type": <policy>}}`.
    pub fn json(self) -> Value {
        match self {
            Setting::Off => json!({ "enabled": false }),
            Setting::Allow => {
                json!({ "enabled": true, "permission_policy": { "type": "always_allow" } })
            }
            Setting::Ask => {
                json!({ "enabled": true, "permission_policy": { "type": "always_ask" } })
            }
        }
    }
}

/// The built-in tools each built-in right sets (verified names).
pub const TOOLS: [(BuiltinRight, &[&str]); 5] = [
    (BuiltinRight::Shell, &["bash"]),
    (BuiltinRight::FilesRead, &["read", "glob", "grep"]),
    (BuiltinRight::FilesWrite, &["write", "edit"]),
    (BuiltinRight::WebFetch, &["web_fetch"]),
    (BuiltinRight::WebSearch, &["web_search"]),
];

/// The agent's level for `right`: `Allow`, `Ask`, `Off` for deny, `None` when not listed.
pub fn level(agent: &AgentSpec, right: &Right) -> Option<Setting> {
    let rights = &agent.rights;
    if rights.deny.contains(right) {
        Some(Setting::Off)
    } else if rights.ask.contains(right) {
        Some(Setting::Ask)
    } else if rights.allow.contains(right) {
        Some(Setting::Allow)
    } else {
        None
    }
}

/// Reads stay allowed, web search stays off, the rest asks (M6 spec §5.6's "not listed").
fn unlisted(right: BuiltinRight) -> Setting {
    match right {
        BuiltinRight::FilesRead => Setting::Allow,
        BuiltinRight::WebSearch => Setting::Off,
        _ => Setting::Ask,
    }
}

fn server_right(tool: &str, name: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    }
}

/// Whether `<tool>.*` is denied: the server is left out.
pub fn server_denied(agent: &AgentSpec, tool: &str) -> bool {
    level(agent, &server_right(tool, "*")) == Some(Setting::Off)
}

/// The url tools the agent keeps: every `url` tool whose `<tool>.*` isn't denied, agent order.
pub fn kept_tools(agent: &AgentSpec) -> Vec<(&str, &str)> {
    agent
        .tools
        .iter()
        .filter_map(|tool| match tool {
            ToolSpec::Http { name, url, .. } if !server_denied(agent, name) => {
                Some((name.as_str(), url.as_str()))
            }
            _ => None,
        })
        .collect()
}

/// A toolset in canonical form: one config per tool whose setting differs from the default,
/// sorted by name.
fn toolset(kind: &str, default: Setting, settings: Vec<(String, Setting)>) -> Value {
    let mut configs: Vec<(String, Setting)> = settings
        .into_iter()
        .filter(|(_, setting)| *setting != default)
        .collect();
    configs.sort_by(|a, b| a.0.cmp(&b.0));
    let configs: Vec<Value> = configs
        .into_iter()
        .map(|(name, setting)| {
            let mut entry = setting.json();
            entry["name"] = json!(name);
            entry
        })
        .collect();
    json!({ "configs": configs, "default_config": default.json(), "type": kind })
}

/// The agent toolset, then one MCP toolset per kept tool, sorted by server name.
pub fn toolsets(agent: &AgentSpec) -> Vec<Value> {
    let mut settings = Vec::new();
    for (right, tools) in TOOLS {
        let setting = level(agent, &Right::Builtin(right)).unwrap_or_else(|| unlisted(right));
        settings.extend(tools.iter().map(|t| (t.to_string(), setting)));
    }
    let mut out = vec![toolset("agent_toolset_20260401", Setting::Allow, settings)];
    let mut kept: Vec<&str> = kept_tools(agent)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    kept.sort();
    let rights = &agent.rights;
    for server in kept {
        let default = level(agent, &server_right(server, "*")).unwrap_or(Setting::Ask);
        let mut named: Vec<(String, Setting)> = Vec::new();
        for right in rights.allow.iter().chain(&rights.ask).chain(&rights.deny) {
            if let Right::Mcp { tool, name } = right
                && tool == server
                && name != "*"
                && let Some(setting) = level(agent, right)
            {
                named.push((name.clone(), setting));
            }
        }
        let mut set = toolset("mcp_toolset", default, named);
        set["mcp_server_name"] = json!(server);
        out.push(set);
    }
    out
}
