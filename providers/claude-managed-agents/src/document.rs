//! The agent document (M6 spec §5.3): what Escadre sends on create, skills named by their
//! label, without `name` and `metadata`. A resource's content is its canonical JSON.

pub(crate) use escadre_provider::kit::grammar::is_name;
use escadre_provider::kit::json_keys::canonical;
use escadre_provider::{AgentSpec, Error, Resource, Result};
use serde_json::{Value, json};

use crate::check::check;
use crate::normalize_url;
use crate::rights::{kept_tools, toolsets};
use crate::skills::{display_name, uploads};

/// `check`'s errors for a tool that would need a command, a variable or a header value to reach
/// the account, and for a skill name that would break its upload. `render` refuses them too, so
/// no document ever holds such a tool (M6 spec §5.5, §8) and no upload such a name (§5.7).
const UNSENDABLE: [&str; 4] = [
    "claude-managed-agents/stdio-tool",
    "claude-managed-agents/variable",
    "claude-managed-agents/tool-headers",
    "claude-managed-agents/skill-path",
];

/// The members of every agent document (M6 spec §5.3).
pub const MEMBERS: [&str; 7] = [
    "execution_identity",
    "mcp_servers",
    "model",
    "multiagent",
    "skills",
    "system",
    "tools",
];

/// `claude-managed-agents://agents/<agent>`.
pub fn id_of(agent: &str) -> String {
    format!("claude-managed-agents://agents/{agent}")
}

/// The agent named in an id this provider renders: `claude-managed-agents://agents/<agent>`, with
/// `<agent>` an agent name. Any other id is refused before anything is sent.
pub fn agent_of(id: &str) -> Result<&str> {
    id.strip_prefix("claude-managed-agents://agents/")
        .filter(|a| is_name(a))
        .ok_or_else(|| Error::Message(format!("{id} isn't a claude-managed-agents id")))
}

/// The document Escadre wants for `agent`.
pub fn document(agent: &AgentSpec) -> Result<Value> {
    if let Some(refused) = check(agent)
        .into_iter()
        .find(|d| d.is_error() && UNSENDABLE.contains(&d.code.as_str()))
    {
        return Err(refused.into());
    }
    let model = agent
        .model
        .clone()
        .ok_or_else(|| Error::Message(format!("{} has no model", agent.name)))?;
    let mut servers: Vec<Value> = kept_tools(agent)
        .into_iter()
        .map(|(name, url)| json!({ "name": name, "type": "url", "url": normalize_url(url) }))
        .collect();
    servers.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let mut skills: Vec<String> = agent
        .skills
        .iter()
        .map(|s| display_name(&agent.name, s))
        .collect();
    skills.sort();
    let skills: Vec<Value> = skills
        .into_iter()
        .map(|label| json!({ "display_name": label, "type": "custom" }))
        .collect();
    Ok(json!({
        "execution_identity": { "type": "service_account" },
        "mcp_servers": servers,
        "model": model,
        "multiagent": null,
        "skills": skills,
        "system": agent.role.trim_end_matches('\n'),
        "tools": toolsets(agent),
    }))
}

/// The one resource of an agent: its document, with every skill file to upload.
pub fn render(agent: &AgentSpec) -> Result<Vec<Resource>> {
    Ok(vec![Resource {
        id: id_of(&agent.name),
        label: format!("agents/{}", agent.name),
        content: canonical(&document(agent)?),
        channel: None,
        uploads: uploads(&agent.skills),
    }])
}
