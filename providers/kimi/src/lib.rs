//! The `kimi` provider: an agent is a workspace directory `W` plus a Kimi agent file,
//! `W/.kimi-code/agents/<name>.md`, that holds its role and the tools it may use. Kimi Code
//! doesn't pick that file up on its own, so you start the agent from `W` with
//! `kimi --agent-file .kimi-code/agents/<name>.md`; plain `kimi` there runs Kimi's own default
//! agent, without the rights Escadre wrote.
#![forbid(unsafe_code)]

mod agent_file;
mod check;
mod detect;
mod inspect;
mod list;
mod model;
mod rights;
mod tools;

use escadre_provider::kit::diagnostics::needs_workspace;
use escadre_provider::kit::workspace::{Layout, Shape, file, skill_files};
use escadre_provider::{
    AgentSpec, Capabilities, ChangeAction, DetectContext, Detection, Diagnostic, Error, HostInfo,
    ImportedAgent, ListContext, ListPaths, Provider, ProviderContext, Resource, Result,
};

pub struct Kimi;

/// Every file `kimi` writes, relative to `W` (§8.2).
const LAYOUT: Layout = Layout {
    provider: "kimi",
    shapes: &[
        Shape::Named {
            dir: ".kimi-code/agents",
            extension: ".md",
        },
        Shape::File(MCP_JSON),
        Shape::File(GITIGNORE),
        Shape::Skills(SKILLS),
    ],
};

const MCP_JSON: &str = ".kimi-code/mcp.json";
const GITIGNORE: &str = ".kimi-code/.gitignore";
const SKILLS: &str = ".kimi-code/skills";

/// `.kimi-code/.gitignore`, so a `git add -A` in the workspace never commits `mcp.json`'s
/// secrets.
const GITIGNORE_CONTENT: &str = "# Managed by Escadre. Edit escadre.yaml instead.\nmcp.json\n";

impl Provider for Kimi {
    fn name(&self) -> &str {
        "kimi"
    }

    /// `KIMI_CODE_HOME` moves Kimi's home `K`, `~/.kimi-code` by default (§8.1).
    fn env(&self) -> Vec<String> {
        vec!["KIMI_CODE_HOME".into()]
    }

    /// No channels; Kimi keeps no list of its workspaces, so `list` needs `--path` (§3.1).
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_paths: ListPaths::Required,
            ..Capabilities::default()
        }
    }

    /// The binary `kimi` and its version; `K` as the exists check (§8.9). No starter: every agent
    /// gets `kimi/experimental` (§3.5).
    fn detect(&self, ctx: &DetectContext) -> Detection {
        detect::detect(ctx)
    }

    /// The agent files of each `--path` directory (§8.9). Never fails: what can't be read is a
    /// row on its candidate.
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        Ok(list::list(ctx))
    }

    /// §8.9: the agent file by its front matter and body, `mcp.json` by its model, the rest as
    /// it is.
    fn normalize(&self, id: &str, text: &str) -> Result<String> {
        Ok(model::normalize(id, text))
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        check::check(agent)
    }

    /// What Kimi loads besides the agent's workspace: other MCP servers, agent files,
    /// instructions and skills (§8.8). Never writes, and never fails: what it can't read is a
    /// row.
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        Ok(inspect::inspect(agent, ctx))
    }

    /// The agent file, then `mcp.json` and its `.gitignore` when a server is written, then the
    /// skills (§8.2).
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        let w = agent
            .workspace
            .as_deref()
            .ok_or_else(|| Error::from(needs_workspace("kimi", &agent.name)))?;
        let label = agent_file::label(&agent.name);
        let lists = rights::lists(agent);
        let mut resources = vec![file(w, &label, agent_file::render(agent, &lists))];
        if let Some(json) = tools::mcp_json(agent) {
            resources.push(file(w, MCP_JSON, json));
            resources.push(file(w, GITIGNORE, GITIGNORE_CONTENT.into()));
        }
        resources.extend(skill_files(w, SKILLS, &agent.skills));
        Ok(resources)
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        LAYOUT.read(id, ctx)
    }

    /// `mcp.json` holds secret values, so it's written with mode 600.
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        let target = LAYOUT.target(&resource.id)?;
        if target.path.ends_with(&format!("/{MCP_JSON}")) {
            ctx.fs.write_private(target.path, &resource.content)
        } else {
            LAYOUT.write(resource, ctx)
        }
    }

    /// Prunes the directories left empty up to `W`: every file is under `W/.kimi-code/`.
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        LAYOUT.remove(id, ctx)
    }

    fn owns(&self, id: &str) -> bool {
        LAYOUT.owns(id)
    }

    /// The variables of the `env` and `headers` values of written servers (§8.5).
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        tools::materialized(agent)
    }

    /// How to start the agent, since plain `kimi` doesn't load its agent file (§8.7).
    fn apply_note(
        &self,
        agent: &str,
        action: ChangeAction,
        _ctx: &ProviderContext,
    ) -> Result<Option<String>> {
        Ok(match action {
            ChangeAction::Create | ChangeAction::Update => Some(format!(
                "start it in its workspace with kimi --agent-file {}",
                agent_file::label(agent)
            )),
            ChangeAction::Destroy => None,
        })
    }
}
