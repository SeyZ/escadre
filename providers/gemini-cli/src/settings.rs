//! `W/.gemini/settings.json` (M8 spec §4.3): `model`, `general`, then `mcpServers`, in that
//! order.

use escadre_provider::AgentSpec;

use crate::model::{self, Settings};
use crate::rights::approval_mode;
use crate::tools::servers;

/// `model` only when the agent sets one; `general.defaultApprovalMode` always, so a user-level
/// `auto_edit` can't cancel an `ask`; `mcpServers` when a tool is kept.
pub fn render(agent: &AgentSpec) -> String {
    model::render(&Settings {
        model: agent.model.clone(),
        mode: Some(approval_mode(&agent.rights).into()),
        servers: servers(agent),
    })
}
