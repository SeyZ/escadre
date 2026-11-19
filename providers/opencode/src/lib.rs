//! The `opencode` provider: an agent is a workspace directory `W` whose `opencode.json` holds a
//! primary agent named like the Escadre agent and selects it with `default_agent`, so running
//! `opencode` in `W` runs it. Escadre writes OpenCode's V1 format, which 1.1.53 and 2.x both
//! read, and nothing outside `W`.
#![forbid(unsafe_code)]

mod config;
mod detect;
mod inspect;
mod json;
mod list;
mod model;
mod rights;
mod tools;

use escadre_provider::kit::diagnostics::{agent_path, experimental, needs_workspace, no_budget};
use escadre_provider::kit::import::{NOT_SHOWN, instruction_normal_form, looks_secret};
use escadre_provider::kit::skills::{self, NameRule};
use escadre_provider::kit::workspace::{self, Layout, Shape};
use escadre_provider::{
    AgentSpec, Capabilities, DetectContext, Detection, Diagnostic, Error, HostInfo, ImportedAgent,
    ListContext, ListPaths, Provider, ProviderContext, Resource, Result, Starter,
};

pub struct Opencode;

const NAME: &str = "opencode";

/// The files an `opencode` agent has in `W` (§6.2).
const LAYOUT: Layout = Layout {
    provider: NAME,
    shapes: &[
        Shape::File("AGENTS.md"),
        Shape::File("opencode.json"),
        Shape::Skills(".opencode/skills"),
    ],
};

/// OpenCode's built-in agents, which an entry of the same name would override (§6.6).
const BUILT_IN_AGENTS: [&str; 7] = [
    "build",
    "plan",
    "general",
    "explore",
    "title",
    "summary",
    "compaction",
];

impl Provider for Opencode {
    fn name(&self) -> &str {
        NAME
    }

    fn env(&self) -> Vec<String> {
        vec![
            "OPENCODE_CONFIG".into(),
            "OPENCODE_CONFIG_DIR".into(),
            "XDG_CONFIG_HOME".into(),
        ]
    }

    fn env_presence(&self) -> Vec<String> {
        vec![
            "OPENCODE_CONFIG_CONTENT".into(),
            "OPENCODE_DISABLE_CLAUDE_CODE_PROMPT".into(),
        ]
    }

    /// OpenCode keeps no list of its workspaces, so `list` needs `--path` (M8 spec §3.1).
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_paths: ListPaths::Required,
            ..Capabilities::default()
        }
    }

    /// §6.7's rows, in its table's order.
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        let name = agent.name.as_str();
        let mut found = Vec::new();
        if agent.workspace.is_none() {
            found.push(needs_workspace(NAME, name));
        }
        if agent.budget.is_some() {
            found.push(no_budget(NAME, name));
        }
        found.extend(skills::check(NAME, agent, NameRule::Folder));
        found.extend(rights::check(agent));
        if let Some(model) = agent.model.as_deref().filter(|m| !is_provider_model(m)) {
            // DECISIONS 80: the model is quoted only when it doesn't look like a secret.
            let shown = match looks_secret(model) {
                true => format!("the one escadre.yaml sets {NOT_SHOWN}"),
                false => serde_json::Value::from(model).to_string(),
            };
            found.push(
                Diagnostic::error(
                    "opencode/model-format",
                    format!(
                        "opencode needs a model like anthropic/claude-sonnet-4-20250514, not {shown}"
                    ),
                )
                .with_fix("use provider/model")
                .with_agent(name)
                .with_path(agent_path(name, &["model"])),
            );
        }
        // DECISIONS 104 (b): `#variant` is V2's form only; the variant is never quoted. A model
        // `model-format` refuses gets that row alone.
        if agent
            .model
            .as_deref()
            .is_some_and(|m| is_provider_model(m) && m.contains('#'))
        {
            found.push(experimental(
                NAME,
                name,
                "model variants (#…)",
                "it works on opencode 2.x; on 1.x, remove the #… from model",
                agent_path(name, &["model"]),
            ));
        }
        if BUILT_IN_AGENTS.contains(&name) {
            found.push(
                Diagnostic::error(
                    "opencode/reserved-name",
                    format!("opencode already has an agent named {name}"),
                )
                .with_fix("rename this agent")
                .with_agent(name)
                .with_path(agent_path(name, &[])),
            );
        }
        found.extend(tools::check(agent));
        found
    }

    /// `AGENTS.md`, `opencode.json`, then every skill file under `.opencode/skills/` (§6.2).
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        let w = agent
            .workspace
            .as_deref()
            .ok_or_else(|| Error::from(needs_workspace(NAME, &agent.name)))?;
        let mut resources = vec![
            workspace::file(w, "AGENTS.md", workspace::instruction(&agent.role)),
            workspace::file(w, "opencode.json", config::render(agent)),
        ];
        resources.extend(workspace::skill_files(w, ".opencode/skills", &agent.skills));
        Ok(resources)
    }

    /// What OpenCode loads besides `W` (§6.8): read through `ctx.fs` only, never written.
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

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        LAYOUT.remove(id, ctx)
    }

    /// The binary `opencode`, its version from a line like `1.1.53`, and either `G` (§6.9).
    fn detect(&self, ctx: &DetectContext) -> Detection {
        detect::detect(ctx)
    }

    /// Reads allowed; edits, shell commands and fetches asked (M8 spec §3.5): no `check`
    /// diagnostic.
    fn starter(&self) -> Option<Starter> {
        Some(Starter {
            workspace: true,
            allow: vec!["files.read".into()],
            ask: vec!["files.write".into(), "shell".into(), "web.fetch".into()],
            ..Starter::default()
        })
    }

    /// Only the `--path` directories (§6.9): OpenCode keeps no list of its workspaces. Never
    /// fails: what can't be read is a row on its workspace.
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        Ok(list::list(ctx))
    }

    /// §6.9: the instruction rule for `AGENTS.md`, the model rule for `opencode.json`; skill
    /// files and anything else are compared as they are.
    fn normalize(&self, id: &str, text: &str) -> Result<String> {
        Ok(if id.ends_with("/AGENTS.md") {
            instruction_normal_form(text)
        } else if id.ends_with("/opencode.json") {
            model::normalize(text)
        } else {
            text.to_string()
        })
    }
}

/// `^[^\s/#]+/[^\s#]+(#[^\s#]+)?$`: `provider/model`, with an optional `#variant`. Not the kit's
/// `is_provider_model` (OpenClaw's and Hermes's form): M4's pattern `^[^\s/]+/\S+$` (M8 spec
/// §6.6) narrowed by V2's schema pattern `^[^/#]+\/[^#]+(?:#[^#]+)?$`, so a model passes only
/// when both accept it.
fn is_provider_model(model: &str) -> bool {
    let (path, variant) = match model.split_once('#') {
        Some((path, variant)) => (path, Some(variant)),
        None => (model, None),
    };
    let Some((provider, name)) = path.split_once('/') else {
        return false;
    };
    let word =
        |text: &str| !text.is_empty() && !text.contains(|c: char| c.is_whitespace() || c == '#');
    word(provider) && word(name) && variant.is_none_or(word)
}
