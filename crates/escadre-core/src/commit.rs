//! What `import --yes` writes (M7 spec §7.7): your files, then `escadre.yaml`, then state, under
//! the state lock, each step checked, and every step undone in reverse when one fails.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use escadre_provider::{Diagnostic, ReadOnlyFs};

use crate::hosts::provider_context;
use crate::import::{ImportInputs, Preview, Seen, pairs};
use crate::load::{LoadedConfig, load_config_source};
use crate::lock::{ProcessCheck, StateLock};
use crate::plan::{
    AgentAction, Placement, PlanInputs, PlanOutput, ResourceAction, compute_plan_with,
};
use crate::resolve::resolve_config;
use crate::secrets::{Secrets, ValueMode, resolve_values};
use crate::state::{State, write_state};

/// Where a test makes `commit_import` fail (M7 spec §13, plan Decision 30): `dir`, `role`,
/// `skill`, `config`, `state`, `final`, `restore-state`; `plan` makes the final plan refuse the
/// listed formatting updates; `touch` changes the first local native file before the final
/// check. Outside tests it answers `false` everywhere.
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
/// config's, resolved in plan mode, and those state records) plus `extra`.
fn plan_of(
    config: &LoadedConfig,
    state: &State,
    inputs: &ImportInputs,
    extra: &BTreeMap<String, String>,
) -> PlanOutput {
    let resolution = resolve_config(config, inputs.providers, inputs.host);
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

/// §7.7: takes the lock, checks nothing changed since the preview, writes, checks again, and
/// releases the lock. Returns the files written for you (relative to the config's directory, in
/// write order: role and skill files, then `escadre.yaml`; plan Decision 29) and the lock's
/// warning. On any error after the first write, everything written is undone in reverse.
pub fn commit_import(
    preview: &Preview,
    inputs: &ImportInputs,
    check: &dyn ProcessCheck,
    fault: Fault,
) -> Result<(Vec<String>, Option<Diagnostic>), Box<Diagnostic>> {
    let config = inputs.config;
    let (_lock, warning) = StateLock::acquire(&config.dir, "import", check)
        .map_err(|e| Box::new(e.into_diagnostic("state/lock-failed")))?;
    let writes = &preview.writes;
    // Step 1: nothing changed since the preview read it.
    if read(&config.path) != writes.config_before {
        return Err(changed(&config.file_name()));
    }
    let state_path = config.dir.join(STATE);
    if read(&state_path) != writes.state_before {
        return Err(changed(STATE));
    }
    check_seen(&writes.seen, inputs)?;
    // Every agent's plan before the import, for the final check. Only `--yes` computes it, so
    // a preview never reaches a host or an account for an agent it doesn't import.
    let before = plan_of(config, inputs.state, inputs, &BTreeMap::new());
    let mut done = Done::default();
    match steps(preview, inputs, &before, fault, &mut done) {
        Ok(written) => Ok((written, warning)),
        Err(error) => match rollback(&done, &state_path, fault) {
            Ok(()) => Err(error),
            Err(()) => Err(internal(format!(
                "import couldn't restore {STATE}, so it kept {} as written",
                config.file_name()
            ))),
        },
    }
}

/// Steps 2 to 5, recording in `done` what each wrote.
fn steps(
    preview: &Preview,
    inputs: &ImportInputs,
    before: &PlanOutput,
    fault: Fault,
    done: &mut Done,
) -> Result<Vec<String>, Box<Diagnostic>> {
    let config = inputs.config;
    let dir = &config.dir;
    let writes = &preview.writes;
    let mut written = Vec::new();
    // Step 2: your files, never over one that exists.
    for (relative, content) in &writes.files {
        let path = dir.join(relative);
        let fail = |e: std::io::Error| failed(relative, e);
        if let Some(parent) = path.parent() {
            let missing: Vec<PathBuf> = parent
                .ancestors()
                .take_while(|a| a.symlink_metadata().is_err())
                .map(Path::to_path_buf)
                .collect();
            for made in missing.into_iter().rev() {
                if fault("dir") {
                    return Err(fail(injected()));
                }
                std::fs::create_dir(&made).map_err(fail)?;
                done.dirs.push(made);
            }
        }
        let kind = match relative.starts_with("roles/") {
            true => "role",
            false => "skill",
        };
        if fault(kind) {
            return Err(fail(injected()));
        }
        let mut file = match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(file) => file,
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
        };
        done.files.push(path);
        file.write_all(content.as_bytes()).map_err(fail)?;
        written.push(relative.clone());
    }
    // Step 3: escadre.yaml.
    if let Some(after) = &writes.config_after {
        let name = config.file_name();
        if fault("config") {
            return Err(failed(&name, injected()));
        }
        let target = write_atomically(&config.path, after).map_err(|e| failed(&name, e))?;
        done.config = Some((target, writes.config_before.clone(), after.clone()));
        written.push(name);
    }
    // Step 4: state, as apply would have left it, without the tombstones of the bots it holds.
    let mut state = inputs.state.clone();
    for (name, record) in &writes.records {
        state.agents.insert(name.clone(), record.clone());
    }
    state.released.retain(|r| !writes.bots.contains(&r.bot));
    done.state = Some(writes.state_before.clone());
    if fault("state") {
        return Err(failed(STATE, injected()));
    }
    write_state(dir, &state).map_err(|e| Box::new(e.into_diagnostic("import/failed")))?;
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
    if fault("final") {
        let first = writes.records.first().map(|(n, _)| n.as_str());
        return Err(more_than_formatting(first.unwrap_or_default()));
    }
    final_check(preview, inputs, before, &state, fault)?;
    Ok(written)
}

/// The new `escadre.yaml`, parsed, is the old one plus exactly the added entries; and the plan
/// shows only the listed formatting updates for the agents imported or adopted (no note, no
/// rights or `listens` lines, nothing for state to refresh), and every other agent's plan as
/// before, with no error it didn't have.
fn final_check(
    preview: &Preview,
    inputs: &ImportInputs,
    before: &PlanOutput,
    state: &State,
    fault: Fault,
) -> Result<(), Box<Diagnostic>> {
    let config = inputs.config;
    let writes = &preview.writes;
    let name = config.file_name();
    let loaded = read(&config.path)
        .and_then(|text| load_config_source(&text, &config.path, &config.display_path).config);
    let Some(new) = loaded else {
        return Err(internal(format!(
            "import put everything back: {name} no longer loads"
        )));
    };
    let mut expected = config.raw.clone();
    if writes.config_after.is_some() {
        let alone = crate::edit::add_entries(Some("agents: {}\n"), &writes.entries, &name)
            .ok()
            .and_then(|t| load_config_source(&t, &config.path, &config.display_path).config);
        let Some(alone) = alone else {
            return Err(internal(format!(
                "import put everything back: its entries for {name} don't load"
            )));
        };
        expected.tools.extend(alone.raw.tools);
        expected.channels.extend(alone.raw.channels);
        expected.agents.extend(alone.raw.agents);
        // A config import creates starts with `version: 1` (§7.7.1).
        if writes.config_before.is_none() {
            expected.version = Some(1);
        }
    }
    if new.raw != expected {
        return Err(internal(format!(
            "import put everything back: {name} would change more than the agents it adds"
        )));
    }
    let after = plan_of(&new, state, inputs, &writes.plan_values);
    let ours = |agent: &str| writes.formatting.contains_key(agent);
    let first = writes.records.first().map(|(n, _)| n.as_str());
    for change in &after.plan.changes {
        let allowed = match writes.formatting.get(&change.agent) {
            Some(ids) => {
                !fault("plan")
                    && change.action == AgentAction::Update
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
            return Err(more_than_formatting(&change.agent));
        }
    }
    for change in before.plan.changes.iter().filter(|c| !ours(&c.agent)) {
        if !after.plan.changes.contains(change) {
            return Err(more_than_formatting(&change.agent));
        }
    }
    // State records exactly what apply would: nothing for the next apply to refresh.
    if let Some(stale) = after.plan.stale_hashes.iter().find(|s| ours(&s.agent)) {
        return Err(more_than_formatting(&stale.agent));
    }
    // No error, and no agent kept out of the plan, that wasn't there before.
    let errors = |out: &PlanOutput| -> Vec<(String, String)> {
        out.diagnostics
            .iter()
            .chain(&out.channel_diagnostics)
            .filter(|d| d.is_error())
            .map(|d| (d.code.clone(), d.message.clone()))
            .collect()
    };
    let known = errors(before);
    let new_error = after
        .diagnostics
        .iter()
        .chain(&after.channel_diagnostics)
        .find(|d| d.is_error() && !known.contains(&(d.code.clone(), d.message.clone())));
    if let Some(d) = new_error {
        return Err(more_than_formatting(
            d.agent.as_deref().or(first).unwrap_or_default(),
        ));
    }
    if let Some(agent) = after.blocked.iter().find(|a| !before.blocked.contains(a)) {
        return Err(more_than_formatting(agent));
    }
    Ok(())
}

/// Undoes `done` in reverse: state, then `escadre.yaml` (unless its bytes are no longer what
/// import wrote), then the files and the directories import created. `Err` when the state can't
/// be restored: everything else then stays, so no agent is in state without being in
/// `escadre.yaml`, and no role or skill file it names is missing.
fn rollback(done: &Done, state_path: &Path, fault: Fault) -> Result<(), ()> {
    if let Some(before) = &done.state {
        if fault("restore-state") {
            return Err(());
        }
        let restored = match before {
            Some(bytes) => write_atomically(state_path, bytes).map(drop),
            None => match std::fs::remove_file(state_path) {
                Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
        };
        restored.map_err(drop)?;
        // A write that failed between its temp file and the rename leaves the temp file.
        let _ = std::fs::remove_file(state_path.with_extension("json.tmp"));
    }
    if let Some((target, before, after)) = &done.config
        && read(target).as_ref() == Some(after)
    {
        let _ = match before {
            Some(bytes) => write_atomically(target, bytes).map(drop),
            None => std::fs::remove_file(target),
        };
    }
    for file in done.files.iter().rev() {
        let _ = std::fs::remove_file(file);
    }
    for made in done.dirs.iter().rev() {
        let _ = std::fs::remove_dir(made);
    }
    Ok(())
}
