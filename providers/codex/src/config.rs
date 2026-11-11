//! `W/.codex/config.toml` (M3 spec §3).

use escadre_provider::AgentSpec;

use crate::toml::{self, Value};

/// The first line of the file, after `# `.
const HEADER: &str = "Managed by Escadre. Edit escadre.yaml instead.";

pub fn render(agent: &AgentSpec) -> String {
    let mut top: Vec<(String, Value)> = Vec::new();
    if let Some(model) = &agent.model {
        top.push(("model".into(), toml::str(model)));
    }
    for (key, value) in [
        ("approval_policy", "on-request"),
        ("approvals_reviewer", "user"),
        ("sandbox_mode", "read-only"),
        ("web_search", "disabled"),
    ] {
        top.push((key.into(), toml::str(value)));
    }
    toml::document(HEADER, &top, &[])
}
