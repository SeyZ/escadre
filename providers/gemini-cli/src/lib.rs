//! The `gemini-cli` provider: an agent is a workspace directory `W`, and running `gemini` in `W`
//! runs it. Gemini CLI has no named agents, and its workspace settings override your user
//! settings, so Escadre writes the agent's instructions, settings and skills in `W` and nothing
//! outside it.
#![forbid(unsafe_code)]

mod detect;
mod inspect;
mod list;
mod model;
mod policies;
mod rights;
mod role;
mod settings;
mod tools;

use escadre_provider::kit::diagnostics;
use escadre_provider::kit::import::instruction_normal_form;
use escadre_provider::kit::skills::{self, NameRule};
use escadre_provider::kit::workspace::{self, Layout, Shape};
use escadre_provider::{
    AgentSpec, Capabilities, DetectContext, Detection, Diagnostic, Error, HostInfo, ImportedAgent,
    ListContext, ListPaths, Provider, ProviderContext, Resource, Result,
};

pub struct GeminiCli;

const NAME: &str = "gemini-cli";

/// The files Escadre writes in `W` (M8 spec §4.2).
const LAYOUT: Layout = Layout {
    provider: NAME,
    shapes: &[
        Shape::File("GEMINI.md"),
        Shape::File(".gemini/settings.json"),
        Shape::Skills(".agents/skills"),
    ],
};

impl Provider for GeminiCli {
    fn name(&self) -> &str {
        NAME
    }

    fn env(&self) -> Vec<String> {
        vec!["GEMINI_CLI_SYSTEM_SETTINGS_PATH".into()]
    }

    /// Gemini CLI keeps no list of its workspaces, so `list` needs `--path` (M8 spec §3.1).
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_paths: ListPaths::Required,
            ..Capabilities::default()
        }
    }

    // No starter (M8 spec §3.5): every agent gets `gemini-cli/unlisted-unverified`, so `starter`
    // keeps its default.
    fn detect(&self, ctx: &DetectContext) -> Detection {
        detect::detect(ctx)
    }

    /// The `--path` directories that hold an agent's files (M8 spec §4.9).
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        Ok(list::list(ctx))
    }

    /// The instruction rule for `GEMINI.md`, the model rule for `.gemini/settings.json`; skill
    /// files, whatever their names, as they are (M8 spec §4.9). Never an error: text the model
    /// can't read is its own normal form.
    fn normalize(&self, id: &str, text: &str) -> Result<String> {
        Ok(if is_skill_file(id) {
            text.to_string()
        } else if id.ends_with("/GEMINI.md") {
            instruction_normal_form(text)
        } else if id.ends_with("/.gemini/settings.json") {
            model::normalize(text)
        } else {
            text.to_string()
        })
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        let mut found = Vec::new();
        if agent.workspace.is_none() {
            found.push(diagnostics::needs_workspace(NAME, &agent.name));
        }
        if agent.budget.is_some() {
            found.push(diagnostics::no_budget(NAME, &agent.name));
        }
        found.extend(rights::check(agent));
        found.extend(tools::check(agent));
        found.extend(skills::check(NAME, agent, NameRule::Any));
        found.extend(role::check(agent));
        found
    }

    /// `GEMINI.md`, `.gemini/settings.json`, then every skill file, all in `W`.
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        let w = agent
            .workspace
            .as_deref()
            .ok_or_else(|| Error::from(diagnostics::needs_workspace(NAME, &agent.name)))?;
        let mut resources = vec![
            workspace::file(w, "GEMINI.md", workspace::instruction(&agent.role)),
            workspace::file(w, ".gemini/settings.json", settings::render(agent)),
        ];
        resources.extend(workspace::skill_files(w, ".agents/skills", &agent.skills));
        Ok(resources)
    }

    /// What Gemini CLI loads besides `W` that can change what the agent does (M8 spec §4.8).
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

/// Whether `id` is a file of a skill: `/.agents/skills/` after some workspace, then a skill
/// folder (never a hidden one, DECISIONS 81) and a path in it. A workspace that is itself a
/// `.agents/skills` folder keeps its own `GEMINI.md` and `.gemini/settings.json`.
fn is_skill_file(id: &str) -> bool {
    const MARKER: &str = "/.agents/skills/";
    id.match_indices(MARKER).any(|(at, _)| {
        let rest = &id[at + MARKER.len()..];
        at > "file:".len()
            && rest.split_once('/').is_some_and(|(skill, path)| {
                !skill.is_empty() && !skill.starts_with('.') && !path.is_empty()
            })
    })
}
