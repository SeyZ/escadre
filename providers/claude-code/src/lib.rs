//! The `claude-code` provider: an agent is a workspace directory that `claude` runs in.
#![forbid(unsafe_code)]

mod detect;
mod inspect;
mod list;
pub mod model;
mod render;

use escadre_provider::kit::import::instruction_normal_form;
use escadre_provider::{
    AgentSpec, Capabilities, DetectContext, Detection, Diagnostic, Error, HostInfo, ImportedAgent,
    ListContext, ListPaths, Provider, ProviderContext, Resource, Result, Starter,
};

pub use detect::version as claude_version;
pub use render::to_permission_rule;

pub struct ClaudeCode;

impl Provider for ClaudeCode {
    fn name(&self) -> &str {
        "claude-code"
    }

    fn env(&self) -> Vec<String> {
        vec!["CLAUDE_CONFIG_DIR".into()]
    }

    fn detect(&self, ctx: &DetectContext) -> Detection {
        detect::detect(ctx)
    }

    /// `list` finds trusted workspaces, and `--path` adds others (M8 spec §3.1).
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_paths: ListPaths::Optional,
            ..Capabilities::default()
        }
    }

    /// The trusted workspaces of `~/.claude.json` and `--path` (M7 spec §7.3).
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        list::list(ctx)
    }

    /// M7 §4: the instruction rule for `CLAUDE.md`, the model rule for the two JSON files, the
    /// text itself for skill files, and for any id that could be one (a skill can hold a file
    /// named `CLAUDE.md`). Import only: `plan` and `drift` compare bytes.
    fn normalize(&self, id: &str, text: &str) -> Result<String> {
        Ok(if id.contains("/.claude/skills/") {
            text.to_string()
        } else if id.ends_with("/CLAUDE.md") {
            instruction_normal_form(text)
        } else if id.ends_with("/.claude/settings.json") {
            model::normalize_settings(text)?
        } else if id.ends_with("/.mcp.json") {
            model::normalize_servers(text)?
        } else {
            text.to_string()
        })
    }

    /// Reads allowed; writes, shell and fetches asked (M7 spec §6.2).
    fn starter(&self) -> Option<Starter> {
        Some(Starter {
            workspace: true,
            allow: vec!["files.read".into()],
            ask: vec!["files.write".into(), "shell".into(), "web.fetch".into()],
            ..Starter::default()
        })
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
                    "claude-code has no spend limits Escadre can set, but budget is set",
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

    /// Everything lives in the workspace, so the host doesn't matter.
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        render::render(agent)
    }

    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        Ok(inspect::inspect(agent, ctx))
    }

    fn owns(&self, id: &str) -> bool {
        target(id).is_ok()
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        ctx.fs.read(target(id)?.path)
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        ctx.fs.write(target(&resource.id)?.path, &resource.content)
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        let target = target(id)?;
        ctx.fs.remove(target.path, target.prune_up_to)
    }
}

/// The file a resource id names.
struct Target<'a> {
    path: &'a str,
    /// The workspace, for files under `<W>/.claude/`: removing one prunes empty parents up to it.
    prune_up_to: Option<&'a str>,
}

/// Accepts only the ids `render` produces: `file:<W>/CLAUDE.md`, `file:<W>/.mcp.json`,
/// `file:<W>/.claude/settings.json` and `file:<W>/.claude/skills/<skill>/<path>`, where `W` is
/// absolute and no segment is empty, `.` or `..`. Shapes are tried from the deepest workspace to
/// the shallowest, so an id that fits two of them never prunes above its workspace.
fn target(id: &str) -> Result<Target<'_>> {
    let refuse = || Error::Message(format!("claude-code doesn't manage {id}"));
    let path = id.strip_prefix("file:").ok_or_else(refuse)?;
    let segments = path.strip_prefix('/').ok_or_else(refuse)?;
    if segments.split('/').any(|s| matches!(s, "" | "." | "..")) {
        return Err(refuse());
    }
    let workspace = |suffix: &str| path.strip_suffix(suffix).filter(|w| !w.is_empty());
    let prune_up_to = if workspace("/CLAUDE.md")
        .or_else(|| workspace("/.mcp.json"))
        .is_some()
    {
        None
    } else if let Some(w) = workspace("/.claude/settings.json") {
        Some(w)
    } else {
        // The last `/.claude/skills/`, so a workspace under a `.claude/skills` directory still works.
        match path.rsplit_once("/.claude/skills/") {
            Some((w, skill_file)) if !w.is_empty() && skill_file.contains('/') => Some(w),
            _ => return Err(refuse()),
        }
    };
    Ok(Target { path, prune_up_to })
}
