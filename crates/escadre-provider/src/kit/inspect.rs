//! What several M8 `inspect` tables share (M8 spec §2.5): the first apply, the files state
//! already records for the agent, files that hold something, and skills nothing describes.

use crate::kit::paths::{join, shown};
use crate::{AgentSpec, Diagnostic, EntryKind, FileSystem, ProviderContext, Result, SkillSpec};

/// "Not yet applied": state doesn't record the agent on this provider at this placement. No
/// state counts as not applied.
pub fn first_apply(ctx: &ProviderContext) -> bool {
    !ctx.state.as_ref().is_some_and(|state| state.managed)
}

/// Whether state records the file at `path` for the agent (its record or its `retiring` one),
/// so it's never reported as foreign.
pub fn is_recorded(ctx: &ProviderContext, path: &str) -> bool {
    let id = format!("file:{path}");
    ctx.state
        .as_ref()
        .is_some_and(|state| state.recorded.contains(&id))
}

/// Whether state records a file under the directory `dir`.
pub fn recorded_under(ctx: &ProviderContext, dir: &str) -> bool {
    let prefix = format!("file:{}/", dir.trim_end_matches('/'));
    ctx.state
        .as_ref()
        .is_some_and(|state| state.recorded.iter().any(|id| id.starts_with(&prefix)))
}

/// Whether `dir` holds a file named exactly `name` (its listing compared bytewise, §2.5) with
/// more than whitespace in it.
pub fn non_empty(fs: &dyn FileSystem, dir: &str, name: &str) -> Result<bool> {
    let is_file = fs
        .entries(dir)?
        .unwrap_or_default()
        .into_iter()
        .any(|e| e.name == name && matches!(e.kind, EntryKind::File | EntryKind::Symlink));
    if !is_file {
        return Ok(false);
    }
    Ok(fs
        .read(&join(dir, name))?
        .is_some_and(|text| !text.trim().is_empty()))
}

/// The `<p>/other-skills` warning (code `code`) for the skill folders (directories and symlinks)
/// in `dir`, but those in `written` (the skills Escadre writes there) and those state records
/// files in. `None` when there are none. A directory in the agent's workspace is named from it
/// (`.agents/skills in reviewer's workspace adds …`), any other with `kit::paths::shown`
/// (`~/.agents/skills adds …`).
pub fn other_skills(
    code: &str,
    ctx: &ProviderContext,
    agent: &AgentSpec,
    dir: &str,
    written: &[SkillSpec],
) -> Result<Option<Diagnostic>> {
    let dir = dir.trim_end_matches('/');
    let others: Vec<String> = ctx
        .fs
        .entries(dir)?
        .unwrap_or_default()
        .into_iter()
        .filter(|e| matches!(e.kind, EntryKind::Dir | EntryKind::Symlink))
        .map(|e| e.name)
        .filter(|name| !written.iter().any(|skill| skill.name == *name))
        .filter(|name| !recorded_under(ctx, &join(dir, name)))
        .collect();
    if others.is_empty() {
        return Ok(None);
    }
    let name = &agent.name;
    let inside = agent
        .workspace
        .as_deref()
        .and_then(|w| dir.strip_prefix(w.trim_end_matches('/')))
        .and_then(|rest| rest.strip_prefix('/'));
    let place = match inside {
        Some(inside) => format!("{inside} in {name}'s workspace"),
        None => shown(ctx, dir),
    };
    Ok(Some(
        Diagnostic::warning(
            code,
            format!(
                "{place} adds skills escadre.yaml doesn't describe: {}",
                others.join(", ")
            ),
        )
        .with_fix("remove them, or add them to escadre.yaml")
        .with_agent(name)
        .with_path(vec!["agents".into(), name.as_str().into()]),
    ))
}
