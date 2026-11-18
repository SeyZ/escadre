//! The `cursor` provider: an agent is a workspace directory `W` that you run Cursor's CLI,
//! `agent`, in. `W/AGENTS.md` holds its role, `W/.cursor/cli.json` its rights,
//! `W/.cursor/mcp.json` its tools and `W/.cursor/skills/` its skills. Cursor's editor loads the
//! same files but applies its own approvals, so the rights hold for `agent` only. No subagent can
//! be made the main agent, so Escadre writes none.
#![forbid(unsafe_code)]

mod detect;
mod inspect;
mod list;
mod model;
mod rights;
mod tools;

use escadre_provider::kit::diagnostics;
use escadre_provider::kit::import::instruction_normal_form;
use escadre_provider::kit::skills::{self, NameRule};
use escadre_provider::kit::workspace::{self, Layout, Shape};
use escadre_provider::{
    AgentSpec, Capabilities, DetectContext, Detection, Diagnostic, Error, HostInfo, ImportedAgent,
    ListContext, ListPaths, Provider, ProviderContext, Resource, Result,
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

    // No starter (M8 spec §3.5): every agent gets `cursor/unlisted-unverified`, so `starter`
    // keeps its default.
    /// §5.9: `agent --version` runs only from `~/.local/bin`; an `agent` found elsewhere counts
    /// when Cursor's directory exists.
    fn detect(&self, ctx: &DetectContext) -> Detection {
        detect::detect(ctx)
    }

    /// The `--path` directories holding `AGENTS.md` or `.cursor/cli.json` (§5.9).
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        Ok(list::list(ctx))
    }

    /// §5.9: the instruction rule for `AGENTS.md`, the model rule for `.cursor/cli.json` and
    /// `.cursor/mcp.json`; skill files, whatever their names, as they are. Never an error: text
    /// the model can't read is its own normal form.
    fn normalize(&self, id: &str, text: &str) -> Result<String> {
        Ok(if workspace::is_skill_file(id, ".cursor/skills") {
            text.to_string()
        } else if id.ends_with("/AGENTS.md") {
            instruction_normal_form(text)
        } else if id.ends_with("/.cursor/cli.json") {
            model::normalize_cli(text)
        } else if id.ends_with("/.cursor/mcp.json") {
            model::normalize_servers(text)
        } else {
            text.to_string()
        })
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
