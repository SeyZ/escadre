//! What `import` finds for `claude-managed-agents` (M7 spec §7.3): the account's live agents,
//! read through the same projection `read` gives, turned back into agents.
//!
//! Everything here comes from the account, where anyone may have typed it. A row quotes API text
//! only when it fits a grammar (agent and server names, policy words) or, for a tool name that
//! doesn't, when it doesn't look like a secret (DECISIONS 80, 82); values are never quoted.

use escadre_provider::kit::grammar::{is_mcp_tool_name, is_tool_name};
use escadre_provider::kit::import::{
    NOT_SHOWN, agent_name, literal_url, looks_secret, url_has_credential,
};
use escadre_provider::{Diagnostic, ImportedAgent, ImportedRights, ToolSpec, Unsupported};
use serde_json::Value;

use crate::P;
use crate::account::{Listing, is_id};
use crate::document::{id_of, is_name};
use crate::projection;
use crate::rights::TOOLS;

const SETTINGS_FIX: &str = "leave it out of Escadre for now if they restrict it; otherwise remove them in the account, then rerun escadre import";
const POLICIES_FIX: &str = "leave it out of Escadre for now, or set them the same way in the account, then rerun escadre import";
const RENAME_SERVER: &str = "rename it in the account with lowercase letters, digits and dashes (not shell, files or web), then rerun escadre import";
const KEEP_OUT: &str = "leave it out of Escadre for now";

/// A level: `allow`, `ask` or `deny`.
type Level = &'static str;

/// `allow`, `ask` or `deny` for a setting of the projection, or the policy it names instead, as
/// a row may show it: a plain word that doesn't look like a secret, else `another policy`.
fn level(setting: &Value) -> Result<Level, String> {
    if setting["enabled"] == Value::Bool(false) {
        return Ok("deny");
    }
    match setting["permission_policy"]["type"].as_str() {
        Some("always_allow") => Ok("allow"),
        Some("always_ask") => Ok("ask"),
        Some(policy) if is_word(policy) && !looks_secret(policy) => Err(policy.to_string()),
        _ => Err("another policy".into()),
    }
}

/// `[a-z][a-z0-9_]{0,31}`: how the API spells a policy (`always_allow`, `auto`).
fn is_word(s: &str) -> bool {
    s.len() <= 32
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

fn push(rights: &mut ImportedRights, level: Level, right: String) {
    match level {
        "allow" => rights.allow.push(right),
        "ask" => rights.ask.push(right),
        _ => rights.deny.push(right),
    }
}

/// `read`, `glob` and `grep` as `read, glob and grep`.
fn joined(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// How an agent shows: `<id> (<API name>)`, leaving out what can't be shown.
fn native(id: Option<&str>, api_name: Option<&str>) -> String {
    match (id, api_name) {
        (Some(id), Some(name)) => format!("{id} ({name})"),
        (Some(id), None) => id.to_string(),
        (None, Some(name)) => format!("agent ({name})"),
        (None, None) => "agent".into(),
    }
}

/// `live`'s id, when it can go in a path and be shown.
fn shown_id(live: &Value) -> Option<&str> {
    live["id"]
        .as_str()
        .filter(|id| is_id(id) && !looks_secret(id))
}

/// Each live agent of the listing: tagged ones under their tag, untagged ones blocked.
pub fn agents(listing: &Listing) -> Vec<ImportedAgent> {
    // Valid tags, to find those two agents share. A tag that looks like a secret is never a
    // name, a row or a warning (DECISIONS 95 (c)).
    let tags: Vec<Option<&str>> = listing
        .agents
        .iter()
        .map(|live| {
            live["metadata"]["escadre_agent"]
                .as_str()
                .filter(|t| is_name(t) && !looks_secret(t))
        })
        .collect();
    listing
        .agents
        .iter()
        .enumerate()
        .map(|(i, live)| {
            let others: Vec<&str> = listing
                .agents
                .iter()
                .enumerate()
                .filter(|(j, _)| *j != i && tags[i].is_some() && tags[*j] == tags[i])
                .map(|(_, other)| shown_id(other).unwrap_or("another agent"))
                .collect();
            agent(live, tags[i], shown_id(live), &others, listing)
        })
        .collect()
}

/// One live agent. `tag` is its valid `escadre_agent`, `id` its id when it can be shown, and
/// `others` the agents sharing its tag.
fn agent(
    live: &Value,
    tag: Option<&str>,
    id: Option<&str>,
    others: &[&str],
    listing: &Listing,
) -> ImportedAgent {
    let api_name = live["name"]
        .as_str()
        .filter(|n| !looks_secret(n) && !looks_secret(&agent_name(n)));
    let native = native(id, api_name);
    let name = match (tag, api_name, id) {
        (Some(tag), _, _) => tag.to_string(),
        (None, Some(n), _) => agent_name(n),
        (None, None, Some(id)) => agent_name(id),
        (None, None, None) => "agent".into(),
    };
    let row = |message: &str| Unsupported::new(&native, message);
    let mut rows = Vec::new();
    let mut warnings = Vec::new();
    if id.is_none() {
        rows.push(row("has an id Escadre can't use"));
    }
    match tag {
        Some(tag) if others.is_empty() => warnings.push(
            Diagnostic::warning(
                format!("{P}/tagged"),
                format!("{tag} carries Escadre's tag, so another Escadre state may manage it"),
            )
            .with_fix("import it only if no other Escadre state manages it; otherwise apply from that state, or share it"),
        ),
        Some(tag) => rows.push(
            row(&format!(
                "shares the tag escadre_agent={tag} with {}",
                joined(others)
            ))
            .with_fix("keep the tag on one of them only, then rerun escadre import"),
        ),
        None if live["metadata"]["escadre_agent"].is_null() => rows.push(
            row("isn't tagged for Escadre").with_fix(format!(
                "add the metadata key escadre_agent with the value {name} to it, then rerun escadre import"
            )),
        ),
        None => {
            let message = match live["metadata"]["escadre_agent"].as_str() {
                Some(t) if is_name(t) => {
                    "has an escadre_agent tag that looks like it holds a secret, so it isn't shown"
                }
                _ => "has an escadre_agent tag that isn't an agent name",
            };
            rows.push(row(message).with_fix(format!(
                "set the metadata key escadre_agent to {name} on it, then rerun escadre import"
            )));
        }
    }
    let document = projection::project(live, listing);
    // The projection names a skill Escadre uploaded for this agent by its label. `escadre.yaml`'s
    // agent has its files, so such an agent is adopted (§7.5 rule 1): a warning, never a row,
    // says what importing it needs instead (DECISIONS 88 N1).
    let ours = |skill: &Value| {
        tag.zip(skill["display_name"].as_str())
            .is_some_and(|(tag, label)| label.starts_with(&format!("escadre:{tag}/")))
    };
    let skills = document["skills"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if skills.iter().any(|s| !ours(s)) {
        rows.push(row("has skills, and Escadre can't download them"));
    }
    // Said once every row is known: with one, restoring escadre.yaml wouldn't adopt it.
    let own_skills = tag.filter(|_| skills.iter().any(ours)).map(|tag| {
        Diagnostic::warning(
            format!("{P}/own-skills"),
            format!("{tag} uses skills Escadre uploaded, and import can't download them"),
        )
        .with_fix(
            "restore escadre.yaml and its skills folder, then rerun escadre import to adopt it",
        )
    });
    // Decision 33: settings outside M6, named, never with their values.
    let mut other: Vec<&str> = Vec::new();
    if !document["multiagent"].is_null() {
        other.push("multiagent");
    }
    let tools = document["tools"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default();
    if tools.iter().any(|t| {
        !matches!(
            t["type"].as_str(),
            Some("agent_toolset_20260401" | "mcp_toolset")
        )
    }) {
        other.push("custom tools");
    }
    if live["model"].is_object() {
        for (key, label) in [
            ("effort", "model effort"),
            ("speed", "speed"),
            ("inference_geo", "inference_geo"),
        ] {
            let value = &live["model"][key];
            // `standard` is the API's default speed, which Escadre never changes.
            if !(value.is_null() || key == "speed" && value == "standard") {
                other.push(label);
            }
        }
    }
    // Escadre always writes the service account (R10).
    if document["execution_identity"]["type"] != "service_account" {
        other.push("execution identity");
    }
    if !other.is_empty() {
        rows.push(
            row(&format!(
                "has settings Escadre doesn't manage: {}",
                other.join(", ")
            ))
            .with_fix(SETTINGS_FIX),
        );
    }
    // Servers whose name and url can go into `escadre.yaml`, in name order.
    let mut server_rows = Vec::new();
    let mut servers: Vec<(&str, &str)> = Vec::new();
    for server in document["mcp_servers"].as_array().into_iter().flatten() {
        let Some(name) = server["name"]
            .as_str()
            .filter(|n| is_tool_name(n) && !looks_secret(n))
        else {
            let shown = match server["name"].as_str() {
                Some(n) if !looks_secret(n) => format!(": {}", Value::from(n)),
                _ => format!(" {NOT_SHOWN}"),
            };
            server_rows.push(
                row(&format!("has an mcp server name Escadre can't use{shown}"))
                    .with_fix(RENAME_SERVER),
            );
            continue;
        };
        // The API holds url servers only, the kind Escadre writes.
        let Some(url) = server["url"].as_str().filter(|_| server["type"] == "url") else {
            server_rows
                .push(row("has an mcp server of a type Escadre doesn't write").with_fix(KEEP_OUT));
            continue;
        };
        if url_has_credential(url) {
            server_rows.push(
                row(&format!("has a credential in the url of mcp server {name}")).with_fix(
                    "move it to a vault credential in the account, then rerun escadre import",
                ),
            );
            continue;
        }
        servers.push((name, url));
    }
    let mut rights = ImportedRights::default();
    let mut odd: Vec<String> = Vec::new();
    let mut tool_rows = Vec::new();
    // Escadre writes one agent toolset, allowing by default (M6 §5.6); any other differs from
    // what it would write.
    let agent_set = tools.iter().find(|t| t["type"] == "agent_toolset_20260401");
    if agent_set.is_none() {
        // Adding one would widen the agent.
        rows.push(row("has no agent toolset, and Escadre always writes one").with_fix(KEEP_OUT));
    }
    let default = agent_set.map(|set| level(&set["default_config"]));
    match &default {
        None | Some(Ok("allow")) => {}
        Some(Ok("ask")) => odd.push("always_ask as the default".into()),
        Some(Ok(_)) => odd.push("off as the default".into()),
        Some(Err(policy)) => odd.push(format!("{policy} as the default")),
    }
    if let (Some(set), Some(Ok("allow"))) = (agent_set, &default) {
        let configs = set["configs"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        let setting = |tool: &str| match configs.iter().find(|c| c["name"] == tool) {
            Some(config) => level(config),
            None => level(&set["default_config"]),
        };
        for (right, names) in TOOLS {
            let found: Vec<(&str, Result<Level, String>)> =
                names.iter().map(|t| (*t, setting(t))).collect();
            let mut levels: Vec<Level> = Vec::new();
            for (tool, found) in &found {
                match found {
                    Ok(level) => levels.push(level),
                    Err(policy) => odd.push(format!("{policy} on {tool}")),
                }
            }
            if levels.len() < names.len() {
                continue;
            }
            if levels.windows(2).any(|w| w[0] != w[1]) {
                odd.push(format!("{} set differently", joined(names)));
                continue;
            }
            // M6 §5.6's "not listed" level renders the same, so it isn't listed (§7.2).
            let unlisted = match right.as_str() {
                "files.read" => "allow",
                "web.search" => "deny",
                _ => "ask",
            };
            if levels[0] != unlisted {
                push(&mut rights, levels[0], right.as_str().to_string());
            }
        }
    }
    for (server, _) in &servers {
        // The projection sorts MCP toolsets by server; Escadre writes one per server.
        let Some(set) = tools
            .iter()
            .find(|t| t["type"] == "mcp_toolset" && t["mcp_server_name"] == *server)
        else {
            continue;
        };
        match level(&set["default_config"]) {
            Ok("ask") => {}
            Ok("deny") => {
                tool_rows.push(
                    row(&format!(
                        "turns mcp server {server} off, and Escadre leaves such a server out of the agent"
                    ))
                    .with_fix(
                        "remove the server from the agent in the account, then rerun escadre import",
                    ),
                );
                continue;
            }
            Ok(level) => push(&mut rights, level, format!("{server}.*")),
            Err(policy) => odd.push(format!("{policy} on {server}")),
        }
        for config in set["configs"].as_array().into_iter().flatten() {
            let tool = config["name"].as_str().unwrap_or_default();
            if looks_secret(tool) {
                tool_rows.push(
                    row(&format!(
                        "sets a tool of mcp server {server} whose name looks like it holds a secret, so it isn't shown"
                    ))
                    .with_fix(KEEP_OUT),
                );
                continue;
            }
            if !is_mcp_tool_name(tool) {
                tool_rows.push(
                    row(&format!(
                        "sets the tool {} of mcp server {server}, and a right can't name it",
                        Value::from(tool)
                    ))
                    .with_fix(KEEP_OUT),
                );
                continue;
            }
            match level(config) {
                Ok(level) => push(&mut rights, level, format!("{server}.{tool}")),
                Err(policy) => odd.push(format!("{policy} on {server}.{tool}")),
            }
        }
    }
    if !odd.is_empty() {
        rows.push(
            row(&format!(
                "has tool settings Escadre can't express: {}",
                odd.join(", ")
            ))
            .with_fix(POLICIES_FIX),
        );
    }
    rows.extend(server_rows);
    rows.extend(tool_rows);
    warnings.extend(own_skills.filter(|_| rows.is_empty()));
    let mut tools = Vec::new();
    for (name, url) in servers {
        // Text in its query string goes into `escadre.yaml`: you check it isn't a secret.
        warnings.extend(literal_url(name, url));
        // Its headers live in a vault, never in the agent (M6 spec §5.3).
        tools.push(ToolSpec::Http {
            name: name.to_string(),
            url: url.to_string(),
            headers: Default::default(),
        });
    }
    let system = document["system"].as_str().unwrap_or_default();
    ImportedAgent {
        files: vec![id_of(&name)],
        name,
        identity: tag.map(String::from).unwrap_or_default(),
        native,
        name_is_native: true,
        model: document["model"].as_str().map(String::from),
        role: match system.is_empty() {
            true => String::new(),
            false => format!("{system}\n"),
        },
        tools,
        rights,
        unsupported: rows,
        warnings,
        ..ImportedAgent::default()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    /// Ids the API never gives, which the fake can't make either.
    #[test]
    fn never_shows_an_id_it_cant_use() {
        let listing = Listing {
            agents: vec![
                json!({ "id": "agent/../x", "name": "writer", "metadata": {} }),
                json!({ "id": "ghp_testtoken0123456789abcdefABCD", "name": "ghp_testtoken0123456789abcdefABCD", "metadata": {} }),
            ],
            skills: Vec::new(),
        };
        let agents = agents(&listing);
        let shown: Vec<(&str, &str, &str)> = agents
            .iter()
            .map(|a| {
                (
                    a.name.as_str(),
                    a.native.as_str(),
                    a.unsupported[0].message.as_str(),
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("writer", "agent (writer)", "has an id Escadre can't use"),
                ("agent", "agent", "has an id Escadre can't use"),
            ]
        );
        assert!(!format!("{agents:?}").contains("testtoken"));
    }
}
