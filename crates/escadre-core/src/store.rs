//! Where the state lives (M9 spec §5, §7): a store reads it, locks it, saves it while locked and
//! unlocks it. `LocalStore` keeps M1's `.escadre/state.json` and M7's lock as they were.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use escadre_provider::{Diagnostic, Error, Result};
use indexmap::IndexSet;

use crate::git::{GitStore, SpawnGit};
use crate::load::LoadedConfig;
use crate::lock::{
    LockInfo, ProcessCheck, StateLock, force_unlock, force_unlocked, no_lock, system_processes,
};
use crate::paths::normalize;
use crate::ssh::ShowLine;
use crate::state::{State, read_state_file, state_json, write_state_json};
use crate::team::StateConfig;

/// The state as a store read it.
#[derive(Clone, Debug, PartialEq)]
pub struct Snapshot {
    pub state: State,
    /// The bytes as stored, none when there's no state yet: M7's `import/changed` compares them,
    /// and a save of the same bytes writes nothing.
    pub bytes: Vec<u8>,
    /// git: the commit the state was saved from (§7.5).
    pub source: Option<String>,
    /// git: a lock someone else held when it was read.
    pub held_by: Option<LockInfo>,
    /// What the read found to warn about.
    pub diagnostics: Vec<Diagnostic>,
}

/// What `force_unlock` did: `state/force-unlocked` with the record it removed, or
/// `state/no-lock` without one.
#[derive(Clone, Debug, PartialEq)]
pub struct Unlocked {
    pub diagnostic: Diagnostic,
    pub lock: Option<LockInfo>,
}

/// One backend's state and lock. The CLI checks, locks and unlocks (§7.1); `apply_through` only
/// saves.
pub trait StateStore {
    /// How messages name the state: `.escadre/state.json`, or `the state on origin` (§4.3).
    fn location(&self) -> String;
    /// The state now. Never locks.
    fn read(&mut self) -> Result<Snapshot>;
    /// git: §7.5 steps 1 to 3 for the config's `files`, before locking. Local: nothing to check.
    fn check_checkout(&mut self, files: &[PathBuf]) -> Result<()>;
    /// Takes the lock, with `lock` as its record. Ok: its warnings (`state/stale-lock`); Err:
    /// `state/locked` and the like.
    fn lock(&mut self, lock: LockInfo) -> Result<Vec<Diagnostic>>;
    /// git: §7.5 step 4 for the state read under the lock. Local: nothing to check.
    fn check_source(&mut self, snapshot: &Snapshot) -> Result<()>;
    /// Saves `state`, only while locked; nothing is written when its bytes are the ones last
    /// read or saved.
    fn save(&mut self, state: &State) -> Result<()>;
    /// Undoes what this run's saves started where there was no state: git deletes the state ref,
    /// leased on the commit this run pushed last. Nothing when its saves started nothing. Err:
    /// the warning to give once the caller has saved the empty state in its place (import's
    /// rollback, DECISIONS 153 (a)).
    fn remove_started(&mut self) -> std::result::Result<(), Box<Diagnostic>>;
    /// Removes this run's lock, if it holds one. Ok: its warnings (`state/lock-lost`); Err:
    /// `state/unlock-failed`.
    fn unlock(&mut self) -> Result<Vec<Diagnostic>>;
    /// Removes the lock whose id is `id`, which an interrupted run left. Err:
    /// `state/unlock-mismatch` and the like.
    fn force_unlock(&mut self, id: &str) -> Result<Unlocked>;
}

/// M1's `<config dir>/.escadre/state.json`, under M7's `.escadre/state.lock` (§7.3).
pub struct LocalStore {
    dir: PathBuf,
    processes: Box<dyn ProcessCheck>,
    lock: Option<StateLock>,
    /// The bytes last read or saved.
    stored: Option<Vec<u8>>,
}

impl LocalStore {
    /// The state of the config in `config_dir`, judging locks with this system's process check.
    pub fn new(config_dir: &Path) -> LocalStore {
        LocalStore::with_processes(config_dir, system_processes())
    }

    /// `new`, judging whether a lock's process still runs with `processes`.
    pub fn with_processes(config_dir: &Path, processes: Box<dyn ProcessCheck>) -> LocalStore {
        LocalStore {
            dir: config_dir.to_path_buf(),
            processes,
            lock: None,
            stored: None,
        }
    }
}

impl StateStore for LocalStore {
    fn location(&self) -> String {
        ".escadre/state.json".into()
    }

    fn read(&mut self) -> Result<Snapshot> {
        let (state, bytes) = read_state_file(&self.dir)?;
        self.stored = Some(bytes.clone());
        Ok(Snapshot {
            state,
            bytes,
            source: None,
            held_by: None,
            diagnostics: Vec::new(),
        })
    }

    fn check_checkout(&mut self, _files: &[PathBuf]) -> Result<()> {
        Ok(())
    }

    fn lock(&mut self, lock: LockInfo) -> Result<Vec<Diagnostic>> {
        let (held, warning) = StateLock::take(&self.dir, &lock, &*self.processes)?;
        self.lock = Some(held);
        Ok(warning.into_iter().collect())
    }

    fn check_source(&mut self, _snapshot: &Snapshot) -> Result<()> {
        Ok(())
    }

    fn save(&mut self, state: &State) -> Result<()> {
        if self.lock.is_none() {
            // A bug in the caller (§5).
            return Err(Error::Message("state saved without a lock".into()));
        }
        let json = state_json(state)?;
        if self.stored.as_deref() == Some(json.as_bytes()) {
            return Ok(());
        }
        write_state_json(&self.dir, &json)?;
        self.stored = Some(json.into_bytes());
        Ok(())
    }

    /// M7's import restores the local file itself; no other caller undoes a save.
    fn remove_started(&mut self) -> std::result::Result<(), Box<Diagnostic>> {
        Ok(())
    }

    fn unlock(&mut self) -> Result<Vec<Diagnostic>> {
        match self.lock.take() {
            Some(lock) => lock.unlock(),
            None => Ok(Vec::new()),
        }
    }

    fn force_unlock(&mut self, id: &str) -> Result<Unlocked> {
        Ok(match force_unlock(&self.dir, id)? {
            Some(lock) => Unlocked {
                diagnostic: force_unlocked(&lock),
                lock: Some(lock),
            },
            None => Unlocked {
                diagnostic: no_lock(),
                lock: None,
            },
        })
    }
}

/// What a command knows when it opens its store.
pub struct StoreSetup<'a> {
    /// The command's environment.
    pub env: &'a BTreeMap<String, String>,
    /// Variables no process the store starts may see: materialized ones and API keys.
    pub hidden: Vec<String>,
    /// `--init-state`: a missing shared state may be started.
    pub init: bool,
    /// `state push`: the shared state is taken over (`GitStore::taking_over`).
    pub take_over: bool,
    /// What a git `<line>` is masked with before it's cut: the CLI's masker.
    pub mask: Option<ShowLine>,
}

/// The store `config`'s state lives in: with the local backend, `.escadre/state.json` next to
/// the config, which needs nothing from `setup`; with the git backend, `GitStore` on the
/// config's remote and prefix, running git with `setup`'s environment (allowlisted, minus
/// `hidden`) in the config's directory.
pub fn open_store(config: &LoadedConfig, setup: StoreSetup) -> Box<dyn StateStore> {
    match config.state_config() {
        StateConfig::Local => Box::new(LocalStore::new(&config.dir)),
        StateConfig::Git { remote, prefix } => {
            let run = SpawnGit::new(&config.dir, setup.env.clone(), setup.hidden);
            let store = GitStore::new(
                &config.dir,
                &config.file_name(),
                &remote,
                &prefix,
                setup.init,
                run,
            );
            let store = match setup.take_over {
                true => store.taking_over(),
                false => store,
            };
            match setup.mask {
                Some(mask) => Box::new(store.masking(mask)),
                None => Box::new(store),
            }
        }
    }
}

/// §4.3: an M1 to M7 message that names `.escadre/state.json`, as the git backend names the
/// state, `remote` as written. Only `state/channel-held-twice`, `provider/unavailable` and
/// `ssh/unreachable` say it; every other diagnostic comes back as it went in.
pub fn shared_wording(mut d: Diagnostic, remote: &str) -> Diagnostic {
    if !matches!(
        d.code.as_str(),
        "state/channel-held-twice" | "provider/unavailable" | "ssh/unreachable"
    ) {
        return d;
    }
    d.message = reword(&d.message, remote);
    d.fix = d.fix.map(|fix| reword(&fix, remote));
    d
}

/// `shared_wording`'s two phrases in `text`.
fn reword(text: &str, remote: &str) -> String {
    text.replace(
        ".escadre/state.json says",
        &format!("the state on {remote} says"),
    )
    .replace(
        " from .escadre/state.json",
        " from the state with escadre state push",
    )
}

/// The files `config` reads, for `check_checkout` (§7.5 step 1): the config file, then each
/// agent's role file and every file of its skill directories, in config order, each once.
/// Paths are relative to the config's directory as written, `.` and `..` resolved
/// (`../shared/roles/x.md`). A path written from `/` or `~/` stays as written and isn't listed
/// further: it names a file of whichever machine runs Escadre, which no commit holds.
pub fn config_files(config: &LoadedConfig) -> Vec<PathBuf> {
    let mut files = IndexSet::from([PathBuf::from(config.file_name())]);
    for agent in config.raw.agents.values() {
        files.insert(written_path(&agent.role));
        for skill in &agent.skills {
            let dir = written_path(skill);
            if on_a_machine(skill) {
                files.insert(dir);
                continue;
            }
            let mut found = Vec::new();
            skill_files(&config.dir.join(&dir), "", &mut found);
            // In `read_skill`'s order.
            found.sort();
            files.extend(found.iter().map(|file| dir.join(file)));
        }
    }
    files.into_iter().collect()
}

/// A path from `escadre.yaml`: relative ones with `.` and `..` resolved, others as written.
fn written_path(written: &str) -> PathBuf {
    match on_a_machine(written) {
        true => PathBuf::from(written),
        false => normalize(Path::new(written)),
    }
}

/// Whether a written path starts at `/` or `~/` (as `resolve_path` reads it), so it names a
/// file of the machine that runs Escadre rather than one next to the config.
fn on_a_machine(written: &str) -> bool {
    written.starts_with('/') || written.starts_with("~/")
}

/// Every file under `dir` that `read_skill` reads: regular files, as posix paths after
/// `prefix`, without dot names or symlinks.
fn skill_files(dir: &Path, prefix: &str, files: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let relative = match prefix.is_empty() {
            true => name,
            false => format!("{prefix}/{name}"),
        };
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => skill_files(&entry.path(), &relative, files),
            Ok(kind) if kind.is_file() => files.push(relative),
            _ => {}
        }
    }
}
