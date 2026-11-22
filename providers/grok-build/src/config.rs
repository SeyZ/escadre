//! `W/.grok/config.toml` (M8 spec §9.3): `[permission]`, then one `[mcp_servers.<tool>]` per
//! tool.

use escadre_provider::AgentSpec;
use escadre_provider::kit::toml_write::{self as toml, HEADER, Table};

use crate::{rights, tools};

/// The file, or `None` when the agent has no rule and no tool to write.
pub fn render(agent: &AgentSpec) -> Option<String> {
    let permission = rights::permission(&agent.rights);
    let mut tables = Vec::new();
    if !permission.is_empty() {
        tables.push(Table {
            path: vec!["permission".into()],
            entries: permission,
        });
    }
    tables.extend(tools::tables(agent));
    (!tables.is_empty()).then(|| toml::document(HEADER, &[], &tables))
}
