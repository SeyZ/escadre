//! The `cursor` provider: an agent is a workspace directory `W` that you run Cursor's CLI,
//! `agent`, in. `W/AGENTS.md` holds its role, `W/.cursor/cli.json` its rights,
//! `W/.cursor/mcp.json` its tools and `W/.cursor/skills/` its skills. Cursor's editor loads the
//! same files but applies its own approvals, so the rights hold for `agent` only. No subagent can
//! be made the main agent, so Escadre writes none.
#![forbid(unsafe_code)]

mod inspect;
mod rights;
mod tools;

use escadre_provider::kit::diagnostics;
use escadre_provider::kit::skills::{self, NameRule};
use escadre_provider::kit::workspace::{self, Layout, Shape};
use escadre_provider::{
    AgentSpec, Capabilities, Diagnostic, Error, HostInfo, ListPaths, Provider, ProviderContext,
    Resource, Result,
};

pub struct Cursor;

const NAME: &str = "cursor";

/// The files a `cursor` agent has in `W` (M8 spec §5.2).
const LAYOUT: Layout = Layout {
    provider: NAME,
    shapes: &[
        Shape::File("AGENTS.md"),
        Shape::File(".cursor/cli.json"),
        Shape::File(".cursor/mcp.json"),
        Shape::Skills(".cursor/skills"),
    ],
};

impl Provider for Cursor {
    fn name(&self) -> &str {
        NAME
    }

    fn env(&self) -> Vec<String> {
        vec!["CURSOR_CONFIG_DIR".into(), "XDG_CONFIG_HOME".into()]
    }

    /// Cursor keeps no list of its workspaces, so `list` needs `--path` (M8 spec §3.1).
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_paths: ListPaths::Required,
            ..Capabilities::default()
        }
    }

    /// §5.6 and §5.7: the workspace, budget, model and skills rows, then the rights.
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        let name = agent.name.as_str();
        let mut found = Vec::new();
        if agent.workspace.is_none() {
            found.push(diagnostics::needs_workspace(NAME, name));
        }
        if agent.budget.is_some() {
            found.push(diagnostics::no_budget(NAME, name));
        }
        if agent.model.is_some() {
            // `agent --model` is documented for print mode only, so the fix names no flag.
            found.push(diagnostics::no_model(NAME, name, "agent", None));
        }
        found.extend(skills::check(NAME, agent, NameRule::Folder));
        found.extend(rights::check(agent));
        found
    }

    /// §5.2's files, in that table's order.
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        let w = agent
            .workspace
            .as_deref()
            .ok_or_else(|| Error::from(diagnostics::needs_workspace(NAME, &agent.name)))?;
        let mut resources = vec![
            workspace::file(w, "AGENTS.md", workspace::instruction(&agent.role)),
            workspace::file(w, ".cursor/cli.json", rights::cli_json(&agent.rights)),
        ];
        if let Some(servers) = tools::mcp_json(agent) {
            resources.push(workspace::file(w, ".cursor/mcp.json", servers));
        }
        resources.extend(workspace::skill_files(w, ".cursor/skills", &agent.skills));
        Ok(resources)
    }

    /// §5.8: what Cursor's CLI loads besides `W`'s files, read through `ctx.fs` only.
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        inspect::inspect(agent, ctx)
    }

    fn owns(&self, id: &str) -> bool {
        LAYOUT.owns(id)
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        LAYOUT.read(id, ctx)
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        LAYOUT.write(resource, ctx)
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        LAYOUT.remove(id, ctx)
    }
}
