//! The `pi` provider (M8 spec §7). An agent is a workspace directory `W`: Pi runs one agent with
//! no profiles, so running `pi` in `W` runs the agent. Escadre writes its role to `W/AGENTS.md`,
//! which Pi loads right away, and its model, built-in tools, MCP servers and skills under
//! `W/.pi/`, which Pi loads only once you trust the workspace. Nothing is written outside `W`.
#![forbid(unsafe_code)]

mod detect;
mod inspect;
mod list;
mod model;
mod rights;
mod servers;
mod settings;

use escadre_provider::kit::diagnostics::{needs_workspace, no_budget};
use escadre_provider::kit::import::instruction_normal_form;
use escadre_provider::kit::skills::{self, NameRule};
use escadre_provider::kit::workspace::{
    Layout, Shape, file, instruction, is_skill_file, skill_files,
};
use escadre_provider::{
    AgentSpec, Capabilities, DetectContext, Detection, Diagnostic, Error, HostInfo, ImportedAgent,
    ListContext, ListPaths, Provider, ProviderContext, Resource, Result, Starter,
};

pub struct Pi;

/// The files `pi` writes in `W` (§7.2).
const LAYOUT: Layout = Layout {
    provider: "pi",
    shapes: &[
        Shape::File("AGENTS.md"),
        Shape::File(".pi/settings.json"),
        Shape::File(".pi/mcp.json"),
        Shape::Skills(".pi/skills"),
    ],
};

impl Provider for Pi {
    fn name(&self) -> &str {
        "pi"
    }

    /// Pi's agent directory, `~/.pi/agent` unless this moves it (§7.1).
    fn env(&self) -> Vec<String> {
        vec!["PI_CODING_AGENT_DIR".into()]
    }

    /// Pi keeps no list of its workspaces, so `list` needs `--path` (§3.1).
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_paths: ListPaths::Required,
            ..Capabilities::default()
        }
    }

    /// The binary `pi`, its version, and Pi's agent directory (§7.9).
    fn detect(&self, ctx: &DetectContext) -> Detection {
        detect::detect(ctx)
    }

    /// Reads, edits and shell allowed: Pi never asks and can't deny a built-in (§7.4), so the
    /// starter allows what it needs, and `check` gives it no diagnostic (§3.5).
    fn starter(&self) -> Option<Starter> {
        Some(Starter {
            workspace: true,
            allow: vec!["files.read".into(), "files.write".into(), "shell".into()],
            ..Starter::default()
        })
    }

    /// The `--path` directories that hold `AGENTS.md` or `.pi/` (§7.9). Never fails: what
    /// can't be read is a row on its workspace.
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        Ok(list::list(ctx))
    }

    /// §7.9: skill files as they are; the instruction rule for `AGENTS.md`, the model rule for
    /// `.pi/settings.json` and `.pi/mcp.json`; anything else as it is.
    fn normalize(&self, id: &str, text: &str) -> Result<String> {
        Ok(if is_skill_file(id, ".pi/skills") {
            text.to_string()
        } else if id.ends_with("/AGENTS.md") {
            instruction_normal_form(text)
        } else if id.ends_with("/.pi/settings.json") {
            model::normalize_settings(text)
        } else if id.ends_with("/.pi/mcp.json") {
            model::normalize_servers(text)
        } else {
            text.to_string()
        })
    }

    /// §7.7, in the agent's order: workspace, budget, model, skills, rights, then tools.
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        let name = agent.name.as_str();
        let mut found = Vec::new();
        if agent.workspace.is_none() {
            found.push(needs_workspace("pi", name));
        }
        if agent.budget.is_some() {
            found.push(no_budget("pi", name));
        }
        found.extend(settings::check(agent));
        found.extend(skills::check("pi", agent, NameRule::Any));
        found.extend(rights::check(agent));
        found.extend(servers::check(agent));
        found
    }

    /// §7.2's files, in its order: `AGENTS.md`, `.pi/settings.json` when it holds a key,
    /// `.pi/mcp.json` with at least one tool, then every skill file.
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        let w = agent
            .workspace
            .as_deref()
            .ok_or_else(|| Error::from(needs_workspace("pi", &agent.name)))?;
        let mut resources = vec![file(w, "AGENTS.md", instruction(&agent.role))];
        resources.extend(settings::render(agent).map(|text| file(w, ".pi/settings.json", text)));
        if !agent.tools.is_empty() {
            resources.push(file(w, ".pi/mcp.json", servers::render(agent)));
        }
        resources.extend(skill_files(w, ".pi/skills", &agent.skills));
        Ok(resources)
    }

    /// What Pi loads besides the files Escadre writes in `W` (§7.8), read through `ctx.fs`.
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        Ok(inspect::inspect(agent, ctx))
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        LAYOUT.read(id, ctx)
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        LAYOUT.write(resource, ctx)
    }

    /// A file under `W/.pi/` prunes the directories it leaves empty, up to `W` (§2.2).
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        LAYOUT.remove(id, ctx)
    }

    fn owns(&self, id: &str) -> bool {
        LAYOUT.owns(id)
    }
}
