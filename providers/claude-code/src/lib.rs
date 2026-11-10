//! The `claude-code` provider: an agent is a workspace directory that `claude` runs in.
#![forbid(unsafe_code)]

mod inspect;
mod render;

use escadre_provider::{AgentSpec, Diagnostic, Error, Provider, ProviderContext, Resource, Result};

pub use render::to_permission_rule;

pub struct ClaudeCode;

impl Provider for ClaudeCode {
    fn name(&self) -> &str {
        "claude-code"
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        let name = agent.name.as_str();
        let mut found = Vec::new();
        if agent.workspace.is_none() {
            found.push(
                Diagnostic::error(
                    "claude-code/needs-workspace",
                    "claude-code needs a workspace",
                )
                .with_fix(format!("add workspace: ./agents/{name}"))
                .with_agent(name)
                .with_path(vec!["agents".into(), name.into()]),
            );
        }
        if agent.budget.is_some() {
            found.push(
                Diagnostic::error(
                    "claude-code/no-budget",
                    "claude-code has no spend limits, but budget is set",
                )
                .with_fix(format!(
                    "remove budget, or move {name} to a provider that supports it"
                ))
                .with_agent(name)
                .with_path(vec!["agents".into(), name.into(), "budget".into()]),
            );
        }
        found
    }

    fn render(&self, agent: &AgentSpec) -> Result<Vec<Resource>> {
        render::render(agent)
    }

    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        Ok(inspect::inspect(agent, ctx))
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        ctx.fs.read(path_of(id)?)
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        ctx.fs.write(path_of(&resource.id)?, &resource.content)
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        let path = path_of(id)?;
        // The workspace is what precedes the last `/.claude/`, so a workspace that itself sits
        // under a `.claude` directory still prunes only inside the workspace.
        let workspace = path.rfind("/.claude/").map(|i| &path[..i]);
        ctx.fs.remove(path, workspace)
    }
}

fn path_of(id: &str) -> Result<&str> {
    id.strip_prefix("file:")
        .ok_or_else(|| Error::Message(format!("claude-code doesn't manage {id}")))
}
