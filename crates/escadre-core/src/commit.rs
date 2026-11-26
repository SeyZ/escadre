//! What `import --yes` writes (M7 spec §7.7): your files, then `escadre.yaml`, then state, under
//! the state lock, each step checked, and every step undone in reverse when one fails. With the
//! git backend the state is saved through the store, its records in `State.imported` (M9 spec
//! §7.7).

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use escadre_provider::{Diagnostic, ReadOnlyFs};

use crate::create::{create_new, create_parents, remove_created};
use crate::edit::{NewEntry, add_entries};
use crate::hosts::provider_context;
use crate::import::{Adopted, ImportInputs, Preview, Seen, pairs, through_link};
use crate::imported::imported_view;
use crate::load::{LoadedConfig, RawConfig, load_config_source};
use crate::plan::{
    AgentAction, Placement, PlanInputs, PlanOutput, ResourceAction, compute_plan_with,
};
use crate::resolve::resolve_config;
use crate::secrets::{Secrets, ValueMode, resolve_values};
use crate::state::{State, write_state};
use crate::store::{Snapshot, StateStore};

/// Where a test makes `commit_import` fail (M7 spec §13, plan Decision 30): `dir`, `role`,
/// `skill`, `config`, `state`, `final`, `restore-state`, `restore-config`, `remove` (every
/// removal of a created file or directory fails); `plan` makes the final plan refuse the listed
/// formatting updates; `edit` makes step 3 write one more key (`version: 1` in front), and
/// `reformat` adds a comment to `escadre.yaml` right after step 3 wrote it; `touch`
/// changes the first local native file before the final check, `adopted` edits the first role
/// file of yours the preview read for a candidate, before step 1, and `link` makes the first
/// folder of the first file to write a link to nothing, before step 1 (`late-link`: once the
/// checks are done, right before step 2). Outside tests it answers `false` everywhere.
pub type Fault<'a> = &'a dyn Fn(&str) -> bool;

const STATE: &str = ".escadre/state.json";

fn failed(what: &str, reason: impl std::fmt::Display) -> Box<Diagnostic> {
    Box::new(Diagnostic::error(
        "import/failed",
        format!("can't write {what}: {reason}"),
    ))
}

fn injected() -> std::io::Error {
    std::io::Error::other("injected fault")
}

fn changed(what: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            "import/changed",
            format!("{what} changed while import was running"),
        )
        .with_fix("rerun escadre import"),
    )
}

fn internal(message: String) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error("import/internal", message)
            .with_fix("please report this with escadre --version"),
    )
}

fn more_than_formatting(agent: &str) -> Box<Diagnostic> {
    internal(format!(
        "import put everything back: plan shows more than formatting updates for {agent}"
    ))
}

/// A file's text, `None` when it can't be read (missing included).
fn read(path: &Path) -> Option<String> {
    std::fs::read_to_string(path).ok()
}

/// Reads each native resource again, as the preview read it: `import/changed` names the first
/// that differs. API resources come from the listing the provider holds for this command, so
/// they read as the preview saw them (DECISIONS 73, R15).
fn check_seen(seen: &[Seen], inputs: &ImportInputs) -> Result<(), Box<Diagnostic>> {
    for s in seen {
        let Ok(Some(provider)) = inputs.providers.resolve(&s.provider) else {
            return Err(changed(&s.label));
        };
        let ctx = match &s.placement {
            Placement::Account(var) => inputs.hosts.account(&s.provider, var),
            Placement::Host(key) => {
                provider_context(inputs.hosts, Some(key), provider.as_ref(), &s.materialized)
            }
            Placement::Local => {
                provider_context(inputs.hosts, None, provider.as_ref(), &s.materialized)
            }
        };
        let now = ctx.and_then(|ctx| {
            let fs = ReadOnlyFs::new(ctx.fs, &s.provider, "importing");
            provider.read(&s.id, &ctx.with_fs(&fs))
        });
        if now.as_ref().ok() != Some(&s.content) {
            return Err(changed(&s.label));
        }
    }
    Ok(())
}

/// Every agent's plan, read only and with no value render, with the values `plan` uses (the
/// config's, resolved in plan mode, and those state records) plus `extra`. Planned as `plan`
/// plans, on `state` with the imported records of configured agents as theirs (M9 spec §7.7).
fn plan_of(
    config: &LoadedConfig,
    state: &State,
    inputs: &ImportInputs,
    extra: &BTreeMap<String, String>,
) -> PlanOutput {
    let resolution = resolve_config(config, inputs.providers, inputs.host);
    let configured: Vec<&str> = resolution
        .agents
        .iter()
        .map(|a| a.spec.name.as_str())
        .collect();
    let (state, _) = imported_view(state, &configured);
    let state = &state;
    let secrets = Secrets::new(inputs.env.clone(), config);
    let mut values = resolve_values(&resolution, config, &secrets, ValueMode::Plan);
    let _ = values.add_recorded(state, &secrets);
    for (name, value) in extra {
        values
            .values
            .entry(name.clone())
            .or_insert_with(|| value.clone());
    }
    (inputs.found)(&pairs(&values.values));
    let plan_inputs = PlanInputs {
        values: values.values,
        refuse_handovers: false,
        for_apply: false,
        config: Some(config),
        ..PlanInputs::default()
    };
    compute_plan_with(
        &resolution.agents,
        state,
        inputs.providers,
        inputs.hosts,
        &plan_inputs,
    )
}

/// What the steps did, to undo it.
#[derive(Default)]
struct Done {
    files: Vec<PathBuf>,
    dirs: Vec<PathBuf>,
    /// `escadre.yaml`'s target, its bytes before (`None`: import created it) and after.
    config: Option<(PathBuf, Option<String>, String)>,
    /// The state's bytes before (`None`: there was no state file), once step 4 began.
    state: Option<Option<String>>,
}

/// Writes `text` to `path` atomically, through a symlink to its target, keeping the target's
/// mode: a temp file next to the target, `sync_all`, then a rename (§7.7 step 3). Returns the
/// target.
fn write_atomically(path: &Path, text: &str) -> std::io::Result<PathBuf> {
    let target = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mode = std::fs::metadata(&target)
        .ok()
        .map(|m| m.permissions().mode());
    let dir = target.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let temp = dir.join(format!(".{name}.{}.escadre-tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let written = (|| {
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        if let Some(mode) = mode {
            std::fs::set_permissions(&temp, std::fs::Permissions::from_mode(mode))?;
        }
        std::fs::rename(&temp, &target)
    })();
    if let Err(e) = written {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    Ok(target)
}

/// What `commit_import` did: the files it wrote for you, or why it stopped; and the warnings to
/// print either way (a file it created and couldn't remove).
pub struct Commit {
    pub warnings: Vec<Diagnostic>,
    /// The files written for you, relative to the config's directory, in write order: role and
    /// skill files, then `escadre.yaml` (plan Decision 29).
    pub written: Result<Vec<String>, Box<Diagnostic>>,
}

/// §7.7, once the caller has locked `store` and read `locked` under the lock (M9 spec §7.1):
/// checks nothing changed since the preview, writes, and checks again. On any error after the
/// first write, everything written is undone in reverse. The caller unlocks.
pub fn commit_import(
    preview: &Preview,
    inputs: &ImportInputs,
    locked: &Snapshot,
    store: &mut dyn StateStore,
    fault: Fault,
) -> Commit {
    let mut warnings = Vec::new();
    let written = under_lock(preview, inputs, locked, store, fault, &mut warnings);
    Commit { warnings, written }
}

/// Everything `commit_import` does while the lock is held.
fn under_lock(
    preview: &Preview,
    inputs: &ImportInputs,
    locked: &Snapshot,
    store: &mut dyn StateStore,
    fault: Fault,
    warnings: &mut Vec<Diagnostic>,
) -> Result<Vec<String>, Box<Diagnostic>> {
    let config = inputs.config;
    let writes = &preview.writes;
    if fault("adopted")
        && let Some((_, path, Adopted::File(text))) = writes.adopted.first()
    {
        let _ = std::fs::write(path, format!("{text}Edited by hand.\n"));
    }
    if fault("link")
        && let Some((relative, _)) = writes.files.first()
        && let Some(first) = Path::new(relative).components().next()
    {
        let _ = std::os::unix::fs::symlink(config.dir.join("missing"), config.dir.join(first));
    }
    // Step 1: nothing changed since the preview read it.
    if read(&config.path) != writes.config_before {
        return Err(changed(&config.file_name()));
    }
    // The state's bytes as read under the lock, against those the preview read (M9 spec §7.1).
    let before = writes.state_before.as_deref().unwrap_or_default();
    if locked.bytes != before.as_bytes() {
        return Err(changed(&inputs.location));
    }
    // Your files the preview found identical, or read for an agent to adopt.
    for (shown, path, adopted) in &writes.adopted {
        if !adopted.holds(path) {
            return Err(changed(shown));
        }
    }
    // Nothing on the way to the files it writes became a link since (DECISIONS 89).
    for (relative, _) in &writes.files {
        if let Some((error, _)) = through_link(&config.dir, relative) {
            return Err(Box::new(error));
        }
    }
    check_seen(&writes.seen, inputs)?;
    // Every agent's plan before the import, for the final check. Only `--yes` computes it, so
    // a preview never reaches a host or an account for an agent it doesn't import.
    let before = plan_of(config, inputs.state, inputs, &BTreeMap::new());
    let mut done = Done::default();
    let error = match steps(preview, inputs, &before, store, fault, &mut done) {
        Ok(written) => return Ok(written),
        Err(error) => error,
    };
    // The state goes back as the preview read it: the file, or a save of that state. A shared
    // state this run started goes away, or stays empty when it can't (DECISIONS 153 (a)).
    let mut stayed = None;
    let mut restore = |before: &Option<String>| match (inputs.shared, before) {
        (true, None) => match store.remove_started() {
            Ok(()) => true,
            Err(warning) => {
                stayed = Some(*warning);
                store.save(inputs.state).is_ok()
            }
        },
        (true, Some(_)) => store.save(inputs.state).is_ok(),
        (false, _) => restore_file(&config.dir.join(STATE), before),
    };
    let rolled = rollback(&done, &mut restore, &config.dir, fault);
    if !matches!(rolled, Err(Restore::State)) {
        warnings.extend(stayed);
    }
    match rolled {
        Ok(left) => {
            warnings.extend(left);
            Err(error)
        }
        Err(Restore::State) => Err(internal(format!(
            "import couldn't restore {}, so it kept {} as written",
            inputs.location,
            config.file_name()
        ))),
        Err(Restore::Config) => Err(internal(format!(
            "import couldn't restore {}, so it kept the role and skill files it wrote",
            config.file_name()
        ))),
        Err(Restore::Changed) => {
            let name = config.file_name();
            Err(Box::new(
                Diagnostic::error(
                    "import/internal",
                    format!(
                        "import couldn't restore {name} because it changed while import was running, so it kept the role and skill files it wrote"
                    ),
                )
                .with_fix(format!("check {name}, then run escadre plan")),
            ))
        }
    }
}

/// Steps 2 to 5, recording in `done` what each wrote.
fn steps(
    preview: &Preview,
    inputs: &ImportInputs,
    before: &PlanOutput,
    store: &mut dyn StateStore,
    fault: Fault,
    done: &mut Done,
) -> Result<Vec<String>, Box<Diagnostic>> {
    let config = inputs.config;
    let dir = &config.dir;
    let writes = &preview.writes;
    let mut written = Vec::new();
    if fault("late-link")
        && let Some((relative, _)) = writes.files.first()
        && let Some(first) = Path::new(relative).components().next()
    {
        let _ = std::os::unix::fs::symlink(dir.join("missing"), dir.join(first));
    }
    // Step 2: your files, never over one that exists, each checked for links again right before
    // it's written, since planning may have taken a while.
    for (relative, content) in &writes.files {
        if let Some((error, _)) = through_link(dir, relative) {
            return Err(Box::new(error));
        }
        let path = dir.join(relative);
        let fail = |e: std::io::Error| failed(relative, e);
        let allow = || match fault("dir") {
            true => Err(injected()),
            false => Ok(()),
        };
        create_parents(&path, &mut done.dirs, allow).map_err(fail)?;
        let kind = match relative.starts_with("roles/") {
            true => "role",
            false => "skill",
        };
        if fault(kind) {
            return Err(fail(injected()));
        }
        match create_new(&path, content, &mut done.files) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                return Err(Box::new(
                    Diagnostic::error(
                        "import/file-taken",
                        format!("{relative} already exists with other content"),
                    )
                    .with_fix("move it, or import under another name with --as"),
                ));
            }
            Err(e) => return Err(fail(e)),
        }
        written.push(relative.clone());
    }
    // Step 3: escadre.yaml.
    if let Some(after) = &writes.config_after {
        let name = config.file_name();
        if fault("config") {
            return Err(failed(&name, injected()));
        }
        let after = match fault("edit") {
            true => format!("version: 1\n{after}"),
            false => after.clone(),
        };
        let target = write_atomically(&config.path, &after).map_err(|e| failed(&name, e))?;
        if fault("reformat") {
            let _ = std::fs::write(&target, format!("{after}# saved by an editor\n"));
        }
        done.config = Some((target, writes.config_before.clone(), after));
        written.push(name);
    }
    // Step 4: state, as apply would have left it, without the tombstones of the bots it holds.
    // Shared, the records wait in `imported` for the commit that adds their agents (M9 §7.7).
    let mut state = inputs.state.clone();
    for (name, record) in &writes.records {
        match inputs.shared {
            true => state.imported.insert(name.clone(), record.clone()),
            false => state.agents.insert(name.clone(), record.clone()),
        };
    }
    state.released.retain(|r| !writes.bots.contains(&r.bot));
    done.state = Some(writes.state_before.clone());
    if fault("state") {
        return Err(failed(&inputs.location, injected()));
    }
    let saved = match inputs.shared {
        true => store.save(&state),
        false => write_state(dir, &state),
    };
    saved.map_err(|e| Box::new(e.into_diagnostic("import/failed")))?;
    // Step 5: the final check.
    if fault("touch")
        && let Some(first) = writes
            .seen
            .iter()
            .find(|s| s.placement == Placement::Local && s.id.starts_with("file:"))
    {
        let path = first.id["file:".len()..]
            .split('#')
            .next()
            .unwrap_or_default();
        let text = first.content.clone().unwrap_or_default();
        let _ = std::fs::write(path, format!("{text}\n"));
    }
    check_seen(&writes.seen, inputs)?;
    let first = writes
        .records
        .first()
        .map(|(n, _)| n.as_str())
        .unwrap_or_default();
    if fault("final") {
        return Err(more_than_formatting(first));
    }
    let name = config.file_name();
    let text = read(&config.path);
    let new = judge_config(
        &config.raw,
        &writes.entries,
        writes.config_before.is_none(),
        text.as_deref(),
        config,
    )
    .map_err(|refusal| {
        internal(format!(
            "import put everything back: {name} {}",
            refusal.says()
        ))
    })?;
    let after = plan_of(&new, &state, inputs, &writes.plan_values);
    let formatting = match fault("plan") {
        // No formatting update is allowed: every one listed shows as more.
        true => writes
            .formatting
            .keys()
            .map(|k| (k.clone(), Vec::new()))
            .collect(),
        false => writes.formatting.clone(),
    };
    judge_plan(before, &after, &formatting, first).map_err(|agent| more_than_formatting(&agent))?;
    Ok(written)
}

/// Why the new `escadre.yaml` isn't the old one plus exactly the added entries.
#[derive(Debug, PartialEq, Eq)]
enum ConfigRefusal {
    NoLongerLoads,
    EntriesDontLoad,
    ChangesMore,
}

impl ConfigRefusal {
    /// What `import/internal` says after the file's name.
    fn says(&self) -> &'static str {
        match self {
            ConfigRefusal::NoLongerLoads => "no longer loads",
            ConfigRefusal::EntriesDontLoad => "has entries import can't read back",
            ConfigRefusal::ChangesMore => "would change more than the agents it adds",
        }
    }
}

/// §7.7 step 5, on the parsed model: `text`, what `escadre.yaml` holds now, must load and equal
/// `old` plus exactly `entries` (a file import `created` starts with `version: 1`). Returns it,
/// loaded.
fn judge_config(
    old: &RawConfig,
    entries: &[NewEntry],
    created: bool,
    text: Option<&str>,
    config: &LoadedConfig,
) -> Result<LoadedConfig, ConfigRefusal> {
    let load = |text: &str| load_config_source(text, &config.path, &config.display_path).config;
    let new = text.and_then(load).ok_or(ConfigRefusal::NoLongerLoads)?;
    let mut expected = old.clone();
    if !entries.is_empty() {
        let alone = add_entries(Some("agents: {}\n"), entries, &config.file_name())
            .ok()
            .and_then(|t| load(&t))
            .ok_or(ConfigRefusal::EntriesDontLoad)?;
        expected.tools.extend(alone.raw.tools);
        expected.channels.extend(alone.raw.channels);
        expected.agents.extend(alone.raw.agents);
        if created {
            expected.version = Some(1);
        }
    }
    match new.raw == expected {
        true => Ok(new),
        false => Err(ConfigRefusal::ChangesMore),
    }
}

/// An error as the final check counts it: by agent, host, code and message, not by location,
/// which moves once entries are added.
type ErrorKey = (Option<String>, Option<String>, String, String);

/// How many times each error of `out` occurs, leaving out those about `ours`.
fn errors(out: &PlanOutput, ours: &dyn Fn(&str) -> bool) -> BTreeMap<ErrorKey, usize> {
    let mut counts = BTreeMap::new();
    for d in out.diagnostics.iter().chain(&out.channel_diagnostics) {
        if d.is_error() && !d.agent.as_deref().is_some_and(ours) {
            let key = (
                d.agent.clone(),
                d.host.clone(),
                d.code.clone(),
                d.message.clone(),
            );
            *counts.entry(key).or_insert(0) += 1;
        }
    }
    counts
}

/// §7.7 step 5, on the plans: each agent in `formatting` (imported or adopted, with the located
/// ids of its listed formatting updates) shows only `update`s of those ids, with no note, rights
/// or `listens` lines, nothing for state to refresh, no error and isn't kept out of the plan;
/// every other agent shows exactly its plan `before`, with no error and no block it didn't have.
/// `Err` names the first agent that shows more (`first` when an error names none).
fn judge_plan(
    before: &PlanOutput,
    after: &PlanOutput,
    formatting: &BTreeMap<String, Vec<String>>,
    first: &str,
) -> Result<(), String> {
    let ours = |agent: &str| formatting.contains_key(agent);
    for change in &after.plan.changes {
        let allowed = match formatting.get(&change.agent) {
            Some(ids) => {
                change.action == AgentAction::Update
                    && change.rights.is_empty()
                    && change.listens.is_empty()
                    && change.resources.iter().all(|r| {
                        r.action == ResourceAction::Update
                            && r.outside.is_none()
                            && ids.contains(&r.id)
                    })
            }
            None => before.plan.changes.contains(change),
        };
        if !allowed {
            return Err(change.agent.clone());
        }
    }
    for change in before.plan.changes.iter().filter(|c| !ours(&c.agent)) {
        if !after.plan.changes.contains(change) {
            return Err(change.agent.clone());
        }
    }
    // Ours: whatever the plan before said (an adopted agent's files were unmanaged then).
    if let Some(stale) = after.plan.stale_hashes.iter().find(|s| ours(&s.agent)) {
        return Err(stale.agent.clone());
    }
    if let Some(agent) = after.blocked.iter().find(|a| ours(a)) {
        return Err(agent.clone());
    }
    let mine = after
        .diagnostics
        .iter()
        .chain(&after.channel_diagnostics)
        .filter(|d| d.is_error())
        .find_map(|d| d.agent.as_deref().filter(|a| ours(a)));
    if let Some(agent) = mine {
        return Err(agent.to_string());
    }
    // The others: no error more often than before, no new block.
    let known = errors(before, &ours);
    for (key, count) in errors(after, &ours) {
        if count > known.get(&key).copied().unwrap_or(0) {
            return Err(key.0.unwrap_or_else(|| first.to_string()));
        }
    }
    if let Some(agent) = after.blocked.iter().find(|a| !before.blocked.contains(a)) {
        return Err(agent.clone());
    }
    Ok(())
}

/// What the rollback couldn't put back.
#[derive(Debug, PartialEq, Eq)]
enum Restore {
    State,
    Config,
    /// `escadre.yaml` no longer holds what step 3 wrote, so it isn't put back.
    Changed,
}

/// Puts the local state file back as it was `before` (`None`: there was none). Whether it could.
fn restore_file(state_path: &Path, before: &Option<String>) -> bool {
    let restored = match before {
        Some(bytes) => write_atomically(state_path, bytes).map(drop),
        None => match std::fs::remove_file(state_path) {
            Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        },
    };
    // A write that failed between its temp file and the rename leaves the temp file.
    let _ = std::fs::remove_file(state_path.with_extension("json.tmp"));
    restored.is_ok()
}

/// Undoes `done` in reverse: state (through `restore`, given the bytes before), then
/// `escadre.yaml`, then the files and the directories import created, each that stays an
/// `import/left-behind` warning, named relative to `dir`. A state or an `escadre.yaml` that can't
/// be restored, or an `escadre.yaml` whose bytes are no longer what import wrote, stops it there
/// (DECISIONS 84): what came before stays, so no agent is in state without being in
/// `escadre.yaml`, and no role or skill file `escadre.yaml` names is missing.
fn rollback(
    done: &Done,
    restore: &mut dyn FnMut(&Option<String>) -> bool,
    dir: &Path,
    fault: Fault,
) -> Result<Vec<Diagnostic>, Restore> {
    if let Some(before) = &done.state
        && (fault("restore-state") || !restore(before))
    {
        return Err(Restore::State);
    }
    if let Some((target, before, after)) = &done.config {
        if read(target).as_ref() != Some(after) {
            return Err(Restore::Changed);
        }
        if fault("restore-config") {
            return Err(Restore::Config);
        }
        let restored = match before {
            Some(bytes) => write_atomically(target, bytes).map(drop),
            None => std::fs::remove_file(target),
        };
        restored.map_err(|_| Restore::Config)?;
    }
    // Each removal that fails leaves its path behind, said in a warning.
    let fault = || fault("remove").then(injected);
    Ok(remove_created(
        dir,
        &done.files,
        &done.dirs,
        fault,
        |name, error| {
            Diagnostic::warning(
                "import/left-behind",
                format!("couldn't remove {name}: {error}"),
            )
            .with_fix("remove it yourself before you rerun escadre import")
        },
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use escadre_provider::{AgentSpec, HostInfo, Provider, ProviderContext, Resource, Result};

    use super::*;
    use crate::edit::{Field, Section};
    use crate::plan::{AgentChange, Outside, Plan, ResourceChange, StaleHash};
    use crate::resolve::ProviderResolver;

    fn out(
        changes: Vec<AgentChange>,
        diagnostics: Vec<Diagnostic>,
        blocked: &[&str],
    ) -> PlanOutput {
        PlanOutput {
            plan: Plan {
                changes,
                ..Plan::default()
            },
            channel_diagnostics: Vec::new(),
            diagnostics,
            blocked: blocked.iter().map(|a| a.to_string()).collect(),
        }
    }

    fn update(agent: &str, id: &str) -> AgentChange {
        AgentChange {
            agent: agent.into(),
            provider: "claude-code".into(),
            action: AgentAction::Update,
            resources: vec![ResourceChange {
                id: id.into(),
                label: "CLAUDE.md".into(),
                action: ResourceAction::Update,
                ..ResourceChange::default()
            }],
            ..AgentChange::default()
        }
    }

    fn error(agent: Option<&str>, message: &str) -> Diagnostic {
        let d = Diagnostic::error("resource/unmanaged", message);
        match agent {
            Some(a) => d.with_agent(a),
            None => d,
        }
    }

    /// `reviewer` imported, with one listed formatting update, `file:/r/CLAUDE.md`.
    fn ours() -> BTreeMap<String, Vec<String>> {
        [(
            "reviewer".to_string(),
            vec!["file:/r/CLAUDE.md".to_string()],
        )]
        .into_iter()
        .collect()
    }

    fn judge(before: &PlanOutput, after: &PlanOutput) -> std::result::Result<(), String> {
        judge_plan(before, after, &ours(), "reviewer")
    }

    #[test]
    fn accepts_listed_formatting_updates_and_every_other_plan_as_before() {
        let other = update("docs", "file:/d/CLAUDE.md");
        let held = error(
            Some("docs"),
            "CLAUDE.md already exists and isn't managed by Escadre",
        );
        let before = out(vec![other.clone()], vec![held.clone()], &["docs"]);
        let after = out(
            vec![update("reviewer", "file:/r/CLAUDE.md"), other],
            vec![held],
            &["docs"],
        );
        assert_eq!(judge(&before, &after), Ok(()));
        assert_eq!(judge(&before, &before), Ok(()));
    }

    #[test]
    fn refuses_more_than_formatting_for_the_agents_it_adds() {
        let before = out(Vec::new(), Vec::new(), &[]);
        let mut create = update("reviewer", "file:/r/CLAUDE.md");
        create.action = AgentAction::Create;
        let mut outside = update("reviewer", "file:/r/CLAUDE.md");
        outside.resources[0].outside = Some(Outside::Changed);
        let unlisted = update("reviewer", "file:/r/.claude/settings.json");
        let mut created = update("reviewer", "file:/r/CLAUDE.md");
        created.resources[0].action = ResourceAction::Create;
        let mut rights = update("reviewer", "file:/r/CLAUDE.md");
        rights.rights = crate::plan::diff_rights(
            &Default::default(),
            &crate::state::RightsState {
                allow: vec!["shell".into()],
                ..Default::default()
            },
        );
        let mut listens = update("reviewer", "file:/r/CLAUDE.md");
        listens.listens = vec![crate::plan::ListensChange {
            sign: crate::plan::Sign::Plus,
            channel: "support".into(),
            handover: None,
        }];
        for change in [create, outside, unlisted, created, rights, listens] {
            let after = out(vec![change], Vec::new(), &[]);
            assert_eq!(judge(&before, &after), Err("reviewer".into()));
        }
        // No formatting update listed (the `plan` fault): the one it shows is more.
        let after = out(
            vec![update("reviewer", "file:/r/CLAUDE.md")],
            Vec::new(),
            &[],
        );
        let none = [("reviewer".to_string(), Vec::new())].into_iter().collect();
        assert_eq!(
            judge_plan(&before, &after, &none, "reviewer"),
            Err("reviewer".into())
        );
    }

    #[test]
    fn refuses_another_agents_plan_that_changed_either_way() {
        let other = update("docs", "file:/d/CLAUDE.md");
        let before = out(vec![other.clone()], Vec::new(), &[]);
        // Dropped.
        assert_eq!(
            judge(&before, &out(Vec::new(), Vec::new(), &[])),
            Err("docs".into())
        );
        // Altered.
        let mut altered = other.clone();
        altered.resources[0].label = "AGENTS.md".into();
        assert_eq!(
            judge(&before, &out(vec![altered], Vec::new(), &[])),
            Err("docs".into())
        );
        // New.
        let empty = out(Vec::new(), Vec::new(), &[]);
        assert_eq!(
            judge(&empty, &out(vec![other], Vec::new(), &[])),
            Err("docs".into())
        );
    }

    #[test]
    fn refuses_a_record_the_next_apply_would_refresh() {
        let before = out(Vec::new(), Vec::new(), &[]);
        let mut after = out(Vec::new(), Vec::new(), &[]);
        after.plan.stale_hashes.push(StaleHash {
            agent: "reviewer".into(),
            id: "file:/r/CLAUDE.md".into(),
            ..StaleHash::default()
        });
        assert_eq!(judge(&before, &after), Err("reviewer".into()));
    }

    /// An adopted agent's files are unmanaged before: the same error and block after mean its
    /// record is broken, whatever `before` held.
    #[test]
    fn refuses_an_adopted_agent_still_blocked_by_the_same_error() {
        let unmanaged = error(
            Some("reviewer"),
            "CLAUDE.md already exists and isn't managed by Escadre",
        );
        let before = out(Vec::new(), vec![unmanaged.clone()], &["reviewer"]);
        let after = out(Vec::new(), vec![unmanaged.clone()], &["reviewer"]);
        assert_eq!(judge(&before, &after), Err("reviewer".into()));
        // Blocked without an error naming it (a failure reported once per host), or the
        // reverse.
        let blocked = out(Vec::new(), Vec::new(), &["reviewer"]);
        assert_eq!(judge(&before, &blocked), Err("reviewer".into()));
        let named = out(Vec::new(), vec![unmanaged], &[]);
        assert_eq!(judge(&before, &named), Err("reviewer".into()));
        // A channel error naming it, without a block.
        let mut channel = out(Vec::new(), Vec::new(), &[]);
        channel
            .channel_diagnostics
            .push(Diagnostic::error("channel/handover", "x").with_agent("reviewer"));
        assert_eq!(judge(&before, &channel), Err("reviewer".into()));
    }

    #[test]
    fn refuses_an_error_another_agent_didnt_have_as_often() {
        let text = "CLAUDE.md already exists and isn't managed by Escadre";
        let before = out(Vec::new(), vec![error(Some("docs"), text)], &["docs"]);
        // The same text for another agent.
        let other = out(
            Vec::new(),
            vec![error(Some("docs"), text), error(Some("helper"), text)],
            &["docs"],
        );
        assert_eq!(judge(&before, &other), Err("helper".into()));
        // The same error once more.
        let twice = out(
            Vec::new(),
            vec![error(Some("docs"), text), error(Some("docs"), text)],
            &["docs"],
        );
        assert_eq!(judge(&before, &twice), Err("docs".into()));
        // On another host.
        let mut elsewhere = error(Some("docs"), text);
        elsewhere.host = Some("ci-1.internal".into());
        let moved = out(Vec::new(), vec![elsewhere], &["docs"]);
        assert_eq!(judge(&before, &moved), Err("docs".into()));
        // Naming no agent: the first one imported answers for it.
        let anonymous = out(
            Vec::new(),
            vec![error(Some("docs"), text), error(None, "ssh: down")],
            &["docs"],
        );
        assert_eq!(judge(&before, &anonymous), Err("reviewer".into()));
        // A channel diagnostic counts too.
        let mut channel = out(Vec::new(), vec![error(Some("docs"), text)], &["docs"]);
        channel
            .channel_diagnostics
            .push(Diagnostic::error("channel/handover", "x").with_agent("docs"));
        assert_eq!(judge(&before, &channel), Err("docs".into()));
        // A warning doesn't.
        let mut warned = out(Vec::new(), vec![error(Some("docs"), text)], &["docs"]);
        warned
            .diagnostics
            .push(Diagnostic::warning("provider/note", "x").with_agent("docs"));
        assert_eq!(judge(&before, &warned), Ok(()));
    }

    #[test]
    fn refuses_an_agent_newly_kept_out_of_the_plan() {
        let before = out(Vec::new(), Vec::new(), &[]);
        let after = out(Vec::new(), Vec::new(), &["docs"]);
        assert_eq!(judge(&before, &after), Err("docs".into()));
    }

    fn loaded(text: &str) -> LoadedConfig {
        load_config_source(text, Path::new("/p/escadre.yaml"), "escadre.yaml")
            .config
            .unwrap()
    }

    fn agent(name: &str, fields: Vec<(String, Field)>) -> NewEntry {
        NewEntry {
            section: Section::Agents,
            name: name.into(),
            fields,
        }
    }

    fn reviewer() -> NewEntry {
        agent(
            "reviewer",
            vec![
                ("provider".into(), Field::Scalar("claude-code".into())),
                ("role".into(), Field::Scalar("./roles/reviewer.md".into())),
            ],
        )
    }

    const OLD: &str = "# mine\nagents:\n  docs:\n    provider: codex\n    role: ./docs.md\n";
    const NEW: &str = "# mine\nagents:\n  docs:\n    provider: codex\n    role: ./docs.md\n  reviewer:\n    provider: claude-code\n    role: ./roles/reviewer.md\n";

    #[test]
    fn accepts_the_old_config_plus_exactly_its_entries() {
        let old = loaded(OLD);
        let judged = judge_config(&old.raw, &[reviewer()], false, Some(NEW), &old);
        assert_eq!(judged.map(|c| c.raw), Ok(loaded(NEW).raw));
        // Adopting only: the file as it was.
        let same = judge_config(&old.raw, &[], false, Some(OLD), &old).map(|c| c.raw);
        assert_eq!(same, Ok(old.raw.clone()));
        // A file import created starts with `version: 1`.
        let none = loaded("agents: {}\n");
        let created = "version: 1\n\nagents:\n  reviewer:\n    provider: claude-code\n    role: ./roles/reviewer.md\n";
        let judged = judge_config(&none.raw, &[reviewer()], true, Some(created), &none);
        assert!(judged.is_ok());
    }

    #[test]
    fn refuses_a_config_that_isnt_the_old_one_plus_its_entries() {
        let old = loaded(OLD);
        let judge = |entries: &[NewEntry], text: Option<&str>| {
            judge_config(&old.raw, entries, false, text, &old).map(drop)
        };
        // (i) Gone, or no longer loading.
        assert_eq!(
            judge(&[reviewer()], None),
            Err(ConfigRefusal::NoLongerLoads)
        );
        assert_eq!(
            judge(&[reviewer()], Some("agents: [")),
            Err(ConfigRefusal::NoLongerLoads)
        );
        // (ii) Entries that don't read back on their own.
        let broken = agent(
            "reviewer",
            vec![(
                "provider".into(),
                Field::Map(vec![("x".into(), Field::Scalar("y".into()))]),
            )],
        );
        assert_eq!(
            judge(&[broken], Some(NEW)),
            Err(ConfigRefusal::EntriesDontLoad)
        );
        // (iii) More, less or other than the entries.
        assert_eq!(
            judge(&[reviewer()], Some(&format!("version: 1\n{NEW}"))),
            Err(ConfigRefusal::ChangesMore)
        );
        assert_eq!(
            judge(&[reviewer()], Some(OLD)),
            Err(ConfigRefusal::ChangesMore)
        );
        assert_eq!(
            judge(&[reviewer()], Some(&NEW.replace("./docs.md", "./other.md"))),
            Err(ConfigRefusal::ChangesMore)
        );
        assert_eq!(judge(&[], Some(NEW)), Err(ConfigRefusal::ChangesMore));
    }

    /// A real failure to put `escadre.yaml` back (its directory turned read-only) stops the
    /// rollback there: the files it names stay.
    #[test]
    fn keeps_the_created_files_when_escadre_yaml_cant_be_put_back() {
        let project = tempfile::TempDir::new().unwrap();
        let dir = project.path().join("config");
        std::fs::create_dir(&dir).unwrap();
        let target = dir.join("escadre.yaml");
        std::fs::write(&target, "new\n").unwrap();
        let role = project.path().join("reviewer.md");
        std::fs::write(&role, "Review.\n").unwrap();
        let done = Done {
            files: vec![role.clone()],
            config: Some((target.clone(), Some("old\n".into()), "new\n".into())),
            ..Done::default()
        };
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
        let state = project.path().join(STATE);
        let mut restore = |before: &Option<String>| restore_file(&state, before);
        let undone = rollback(&done, &mut restore, project.path(), &|_| false);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(undone.map(drop), Err(Restore::Config));
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new\n");
        assert!(role.exists(), "the role file escadre.yaml names stays");
    }

    /// Reads `file:/a` as `Some("a\n")`, and every other id as an error.
    struct Reader;

    impl Provider for Reader {
        fn name(&self) -> &str {
            "reader"
        }
        fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
            Vec::new()
        }
        fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
            Ok(Vec::new())
        }
        fn read(&self, id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
            match id {
                "file:/a" => Ok(Some("a\n".into())),
                _ => Err(escadre_provider::Error::Message("can't read".into())),
            }
        }
        fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
            unreachable!("checking never writes")
        }
        fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
            unreachable!("checking never removes")
        }
    }

    struct Resolver;

    impl ProviderResolver for Resolver {
        fn builtins(&self) -> Vec<String> {
            vec!["reader".into()]
        }
        fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
            let reader: Arc<dyn Provider> = Arc::new(Reader);
            Ok((name == "reader").then_some(reader))
        }
    }

    /// (viii) A resource whose provider is gone, or that can't be read, changed.
    #[test]
    fn says_a_resource_changed_when_it_reads_otherwise_or_not_at_all() {
        let config = loaded("agents: {}\n");
        let fs = escadre_provider::testing::MemoryFs::new();
        let hosts = ProviderContext {
            fs: &fs,
            home: "/home/test".into(),
            env: BTreeMap::new(),
            env_present: Default::default(),
            http: None,
            account: None,
            system_root: "/".into(),
            state: None,
        };
        let found = |_: &[(String, String)]| {};
        let inputs = ImportInputs {
            config: &config,
            text: None,
            state: &State::empty(),
            state_text: None,
            providers: &Resolver,
            hosts: &hosts,
            env: &BTreeMap::new(),
            host: &HostInfo::default(),
            found: &found,
            owner: None,
            shared: false,
            location: ".escadre/state.json".into(),
        };
        let seen = |provider: &str, id: &str, content: &str| Seen {
            provider: provider.into(),
            placement: Placement::Local,
            id: id.into(),
            label: "A.md".into(),
            materialized: Vec::new(),
            content: Some(content.into()),
        };
        assert!(check_seen(&[seen("reader", "file:/a", "a\n")], &inputs).is_ok());
        for s in [
            seen("reader", "file:/a", "b\n"),
            seen("gone", "file:/a", "a\n"),
            seen("reader", "file:/b", "a\n"),
        ] {
            let error = check_seen(&[s], &inputs).unwrap_err();
            assert_eq!(
                (error.code.as_str(), error.message.as_str()),
                ("import/changed", "A.md changed while import was running")
            );
        }
    }
}
