//! `W/.gemini/settings.json` (M8 spec §4.3): `model`, `general`, then `mcpServers`, in that
//! order.

use escadre_provider::AgentSpec;
use escadre_provider::kit::workspace;
use serde_json::{Map, Value};

use crate::rights::approval_mode;
use crate::tools::servers;

/// `model` only when the agent sets one; `general.defaultApprovalMode` always, so a user-level
/// `auto_edit` can't cancel an `ask`; `mcpServers` when a tool is kept.
pub fn render(agent: &AgentSpec) -> String {
    let mut settings = Map::new();
    if let Some(model) = &agent.model {
        settings.insert("model".into(), object("name", model.as_str().into()));
    }
    settings.insert(
        "general".into(),
        object("defaultApprovalMode", approval_mode(&agent.rights).into()),
    );
    if let Some(servers) = servers(agent) {
        settings.insert("mcpServers".into(), servers);
    }
    workspace::json(&Value::Object(settings))
}

fn object(key: &str, value: Value) -> Value {
    Value::Object(Map::from_iter([(key.to_string(), value)]))
}
