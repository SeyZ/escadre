//! The projection (M6 spec §5.7 `read`): the document §5.3 would produce for an agent the API
//! returned, in either response shape.

use serde_json::{Map, Value, json};

use crate::account::Listing;
use crate::normalize_url;

/// A tool's setting in canonical form: `{"enabled": false}` or `{"enabled": true,
/// "permission_policy": {"type": <policy>}}`.
fn setting(enabled: bool, policy: &Value) -> Value {
    match enabled {
        false => json!({ "enabled": false }),
        true => json!({ "enabled": true, "permission_policy": { "type": policy } }),
    }
}

/// A toolset rebuilt in canonical form: the effective default, then each config whose setting
/// differs from it, sorted by name.
fn toolset(tool: &Value, kind: &str, policy_default: &str) -> Value {
    let default = &tool["default_config"];
    let enabled = default["enabled"].as_bool().unwrap_or(true);
    let policy = match &default["permission_policy"]["type"] {
        Value::String(p) => json!(p),
        _ => json!(policy_default),
    };
    let base = setting(enabled, &policy);
    let mut configs: Vec<(String, Value)> = tool["configs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let name = c["name"].as_str()?.to_string();
            let own_enabled = c["enabled"].as_bool().unwrap_or(enabled);
            let own_policy = match &c["permission_policy"]["type"] {
                Value::String(p) => json!(p),
                _ => policy.clone(),
            };
            let own = setting(own_enabled, &own_policy);
            (own != base).then_some((name, own))
        })
        .collect();
    configs.sort_by(|a, b| a.0.cmp(&b.0));
    let configs: Vec<Value> = configs
        .into_iter()
        .map(|(name, mut entry)| {
            entry["name"] = json!(name);
            entry
        })
        .collect();
    let mut out = json!({ "configs": configs, "default_config": base, "type": kind });
    if kind == "mcp_toolset" {
        out["mcp_server_name"] = tool["mcp_server_name"].clone();
    }
    out
}

/// The document §5.3 would produce for `agent`.
pub fn project(agent: &Value, listing: &Listing) -> Value {
    let system = agent["system"].as_str().unwrap_or_default();
    let model = match &agent["model"] {
        Value::Object(model) => model.get("id").cloned().unwrap_or(Value::Null),
        other => other.clone(),
    };
    let identity = match &agent["execution_identity"] {
        Value::Null => json!({ "type": "service_account" }),
        identity => {
            let mut kept = Map::new();
            kept.insert("type".into(), identity["type"].clone());
            if identity["type"] == "aws_role" {
                kept.insert("role_arn".into(), identity["role_arn"].clone());
            }
            Value::Object(kept)
        }
    };
    let mut servers: Vec<Value> = agent["mcp_servers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|s| {
            let url = s["url"].as_str().map(normalize_url);
            json!({ "name": s["name"], "type": s["type"], "url": url })
        })
        .collect();
    servers.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let mut skills: Vec<Value> = agent["skills"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|reference| {
            let ours = (reference["type"] == "custom")
                .then(|| {
                    reference["skill_id"]
                        .as_str()
                        .and_then(|id| listing.skill(id))
                })
                .flatten()
                .filter(|skill| {
                    skill["display_name"]
                        .as_str()
                        .is_some_and(|d| d.starts_with("escadre:"))
                        && reference["version"].is_string()
                        && reference["version"] == skill["latest_version_id"]
                });
            match ours {
                Some(skill) => json!({ "display_name": skill["display_name"], "type": "custom" }),
                None => json!({
                    "skill_id": reference["skill_id"],
                    "type": reference["type"],
                    "version": reference["version"],
                }),
            }
        })
        .collect();
    skills.sort_by_key(|s| {
        s["display_name"]
            .as_str()
            .or(s["skill_id"].as_str())
            .unwrap_or_default()
            .to_string()
    });
    let mut agent_sets = Vec::new();
    let mut mcp_sets = Vec::new();
    let mut custom = Vec::new();
    let mut other = Vec::new();
    for tool in agent["tools"].as_array().into_iter().flatten() {
        match tool["type"].as_str() {
            Some(kind @ "agent_toolset_20260401") => {
                agent_sets.push(toolset(tool, kind, "always_allow"))
            }
            Some(kind @ "mcp_toolset") => mcp_sets.push(toolset(tool, kind, "always_ask")),
            Some("custom") => custom.push(json!({ "name": tool["name"], "type": "custom" })),
            _ => other.push(tool.clone()),
        }
    }
    mcp_sets.sort_by(|a, b| {
        a["mcp_server_name"]
            .as_str()
            .cmp(&b["mcp_server_name"].as_str())
    });
    custom.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let tools: Vec<Value> = agent_sets
        .into_iter()
        .chain(mcp_sets)
        .chain(custom)
        .chain(other)
        .collect();
    json!({
        "execution_identity": identity,
        "mcp_servers": servers,
        "model": model,
        "multiagent": agent.get("multiagent").cloned().unwrap_or(Value::Null),
        "skills": skills,
        "system": system,
        "tools": tools,
    })
}

/// The settings a toolset config holds that Escadre doesn't write, by tool, keys in M6 spec
/// §5.9's order; `null`, `[]` and `{}` hold none.
pub fn other_options(agent: &Value) -> Vec<(String, Vec<&'static str>)> {
    const KEYS: [&str; 5] = [
        "allowed_domains",
        "blocked_domains",
        "url_sources",
        "max_content_tokens",
        "user_location",
    ];
    let empty = |v: &Value| match v {
        Value::Null => true,
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
        _ => false,
    };
    let mut found = Vec::new();
    for tool in agent["tools"].as_array().into_iter().flatten() {
        for config in tool["configs"].as_array().into_iter().flatten() {
            let keys: Vec<&'static str> = KEYS
                .into_iter()
                .filter(|k| config.get(*k).is_some_and(|v| !empty(v)))
                .collect();
            if let (false, Some(name)) = (keys.is_empty(), config["name"].as_str()) {
                found.push((name.to_string(), keys));
            }
        }
    }
    found
}
