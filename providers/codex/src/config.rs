//! `W/.codex/config.toml` (M3 spec §3).

use escadre_provider::AgentSpec;

use crate::toml::{self, Table, Value};
use crate::{rights, tools};

/// The first line of the file, after `# `.
pub(crate) const HEADER: &str = "Managed by Escadre. Edit escadre.yaml instead.";

pub fn render(agent: &AgentSpec) -> String {
    let sandbox = rights::sandbox(&agent.rights);
    let mut top: Vec<(String, Value)> = Vec::new();
    if let Some(model) = &agent.model {
        top.push(("model".into(), toml::str(model)));
    }
    let policy = if sandbox.never { "never" } else { "on-request" };
    top.push(("approval_policy".into(), toml::str(policy)));
    if !sandbox.never {
        // So "ask" means a person approves.
        top.push(("approvals_reviewer".into(), toml::str("user")));
    }
    let mode = if sandbox.write {
        "workspace-write"
    } else {
        "read-only"
    };
    top.push(("sandbox_mode".into(), toml::str(mode)));
    let search = if sandbox.search { "live" } else { "disabled" };
    top.push(("web_search".into(), toml::str(search)));

    let mut tables = Vec::new();
    let flag = |path: &str, key: &str, value: bool| Table {
        path: vec![path.into()],
        entries: vec![(key.into(), Value::Bool(value))],
    };
    if sandbox.write {
        tables.push(flag(
            "sandbox_workspace_write",
            "network_access",
            sandbox.network,
        ));
    }
    if sandbox.no_shell {
        tables.push(flag("features", "shell_tool", false));
    }
    tables.extend(tools::tables(agent));
    toml::document(HEADER, &top, &tables)
}
