//! `W/opencode.json` (M8 spec §6.3), in OpenCode's V1 format, keys in the section's order.

use escadre_provider::AgentSpec;
use escadre_provider::kit::workspace;
use serde_json::{Map, Value, json};

use crate::{rights, tools};

/// 1.1.53 rewrites a config file without it, which would show as drift.
const SCHEMA: &str = "https://opencode.ai/config.json";
const DESCRIPTION: &str = "Managed by Escadre. Edit escadre.yaml instead.";
/// JSON has no comments, so the agent's description, which OpenCode shows in its agent list,
/// says why `task` is denied.
const SUBAGENTS_OFF: &str = " Subagents are turned off, so they can't get around its rules.";

pub fn render(agent: &AgentSpec) -> String {
    let rules = rights::rules(agent);
    let mut description = DESCRIPTION.to_string();
    if rules.iter().any(|(key, _)| key == "task") {
        description.push_str(SUBAGENTS_OFF);
    }
    let mut entry = json!({ "description": description, "mode": "primary" });
    if let Some(model) = &agent.model {
        entry["model"] = Value::from(model.as_str());
    }
    let mut config = json!({
        "$schema": SCHEMA,
        "default_agent": agent.name,
        "agent": { agent.name.as_str(): entry },
    });
    if !rules.is_empty() {
        // A rule's level is always `allow`, `ask` or `deny`.
        let permission: Map<String, Value> = rules
            .into_iter()
            .filter_map(|(key, level)| Some((key, Value::from(level.list()?))))
            .collect();
        config["permission"] = Value::Object(permission);
    }
    let servers = tools::servers(agent);
    if !servers.is_empty() {
        config["mcp"] = Value::Object(servers);
    }
    workspace::json(&config)
}
