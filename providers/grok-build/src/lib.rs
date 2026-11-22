//! The `grok-build` provider: an agent is a dedicated workspace directory `W`, and running `grok`
//! in `W` runs it. Grok Build reads its settings per working directory, and its own agent files
//! have no documented format, so Escadre writes `W/AGENTS.md`, `W/.grok/config.toml` (permission
//! rules and MCP servers) and `W/.grok/skills/`, and nothing outside `W`.
#![forbid(unsafe_code)]

mod config;
mod inspect;
mod rights;
mod sources;
mod tools;

use escadre_provider::kit::diagnostics;
use escadre_provider::kit::workspace::{self, Layout, Shape};
use escadre_provider::{
    AgentSpec, Capabilities, Diagnostic, Error, HostInfo, ListPaths, Provider, ProviderContext,
    Resource, Result,
};

pub struct GrokBuild;

/// The provider's name, which starts every diagnostic code.
const NAME: &str = "grok-build";

/// The files `grok-build` writes in `W` (M8 spec §9.2), and the only ids it owns.
const LAYOUT: Layout = Layout {
    provider: NAME,
    shapes: &[
        Shape::File("AGENTS.md"),
        Shape::File(".grok/config.toml"),
        Shape::Skills(".grok/skills"),
    ],
};

impl Provider for GrokBuild {
    fn name(&self) -> &str {
        NAME
    }

    /// `GROK_SANDBOX` names a sandbox profile, not a secret, so its value is read.
    fn env(&self) -> Vec<String> {
        vec!["GROK_HOME".into(), "GROK_SANDBOX".into()]
    }

    /// Either one can change Grok Build's settings in ways Escadre can't read.
    fn env_presence(&self) -> Vec<String> {
        vec!["GROK_CONFIG".into(), "GROK_CONFIG_PATH".into()]
    }

    /// Grok Build keeps no list of its workspaces, so `list` needs `--path` (M8 spec §3.1).
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_paths: ListPaths::Required,
            ..Capabilities::default()
        }
    }

    /// M8 spec §9.7: the workspace, budget and model, then the rights, then the tools.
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
            found.push(diagnostics::no_model(
                NAME,
                name,
                "grok",
                Some("grok -m <model>"),
            ));
        }
        found.extend(rights::check(agent));
        found.extend(tools::check(agent));
        found
    }

    /// `AGENTS.md`, `.grok/config.toml` when the agent has a rule or a tool, then every skill
    /// file (M8 spec §9.2).
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        let w = agent
            .workspace
            .as_deref()
            .ok_or_else(|| Error::from(diagnostics::needs_workspace(NAME, &agent.name)))?;
        let mut resources = vec![workspace::file(
            w,
            "AGENTS.md",
            workspace::instruction(&agent.role),
        )];
        if let Some(config) = config::render(agent) {
            resources.push(workspace::file(w, ".grok/config.toml", config));
        }
        resources.extend(workspace::skill_files(w, ".grok/skills", &agent.skills));
        Ok(resources)
    }

    /// What Grok Build loads besides `W`, and the settings that would run asked rights without
    /// asking (M8 spec §9.8). Reads only, through `ctx.fs`; what it can't read is a row.
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        Ok(inspect::inspect(agent, ctx))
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

    /// Prunes the directories it empties under `W/.grok/`, never `W` itself.
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        LAYOUT.remove(id, ctx)
    }
}
