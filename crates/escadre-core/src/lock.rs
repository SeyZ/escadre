//! The local state lock (M7 spec §10): `apply`, `destroy` and `import --yes` hold
//! `<config dir>/.escadre/state.lock` while they read and write state, so two of them on one
//! machine never write it at once.

use std::ffi::OsStr;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use escadre_provider::{Diagnostic, Error, Result};
use serde::Deserialize;

use crate::probe::{Deadline, system_tool};

/// Whether a process is running: `Some(true)` live, `Some(false)` gone, `None` when it can't be
/// told, which counts as live.
pub trait ProcessCheck {
    fn is_running(&self, pid: u32) -> Option<bool>;
}

/// `/proc/<pid>`, on Linux. Where `/proc` isn't there, nothing can be told.
pub struct ProcFs;

impl ProcessCheck for ProcFs {
    fn is_running(&self, pid: u32) -> Option<bool> {
        match std::fs::symlink_metadata(format!("/proc/{pid}")) {
            Ok(_) => Some(true),
            Err(e) if e.kind() == ErrorKind::NotFound && Path::new("/proc/self").exists() => {
                Some(false)
            }
            Err(_) => None,
        }
    }
}

/// How long `ps` may take before Escadre stops waiting and counts the lock as live.
const PS_TIMEOUT: Duration = Duration::from_secs(5);

/// `ps -p <pid> -o pid=`, with no environment and nothing read from it: exit 0 is running, exit 1
/// is gone. Any other exit, a `ps` that can't run or doesn't finish in time, and one at a
/// relative path, can't be told.
pub struct Ps {
    path: Option<PathBuf>,
    timeout: Duration,
}

impl Ps {
    /// The system's `ps` (`/bin/ps`, `/usr/bin/ps`), else the first in an absolute entry of
    /// `path`, so a `ps` in the current directory or one a package puts first on `PATH` never
    /// runs. Without one, nothing can be told.
    pub fn find(path: Option<&OsStr>) -> Ps {
        Ps {
            path: system_tool("ps", path),
            timeout: PS_TIMEOUT,
        }
    }

    /// The `ps` at `path`.
    pub fn at(path: impl Into<PathBuf>) -> Ps {
        Ps {
            path: Some(path.into()),
            timeout: PS_TIMEOUT,
        }
    }

    /// A `ps` that may take `timeout` instead of 5 seconds.
    pub fn with_timeout(mut self, timeout: Duration) -> Ps {
        self.timeout = timeout;
        self
    }
}

impl ProcessCheck for Ps {
    fn is_running(&self, pid: u32) -> Option<bool> {
        let path = self.path.as_deref().filter(|path| path.is_absolute())?;
        let mut child = Command::new(path)
            .args(["-p", &pid.to_string(), "-o", "pid="])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let waited = Deadline::after(self.timeout).wait(&mut child);
        if !matches!(waited, Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
        match waited.ok()??.code() {
            Some(0) => Some(true),
            Some(1) => Some(false),
            _ => None,
        }
    }
}

/// This system's check: `/proc` on Linux, elsewhere `ps` as `Ps::find` finds it on this process's
/// `PATH`.
pub fn system_processes() -> Box<dyn ProcessCheck> {
    if cfg!(target_os = "linux") {
        Box::new(ProcFs)
    } else {
        Box::new(Ps::find(std::env::var_os("PATH").as_deref()))
    }
}

/// Who holds a lock that can't be read.
const SOMEONE: &str = "an escadre command";

#[derive(Deserialize)]
struct Record {
    pid: u32,
    command: String,
}

/// Who the lock whose bytes are `bytes` names (`escadre apply (pid 4242)`), and that pid: none
/// for a record that doesn't parse.
fn holder(bytes: &[u8]) -> (String, Option<u32>) {
    match serde_json::from_slice::<Record>(bytes) {
        Ok(record) => (
            format!("escadre {} (pid {})", record.command, record.pid),
            Some(record.pid),
        ),
        Err(_) => (SOMEONE.into(), None),
    }
}

/// Who holds the lock at `path` now.
fn holding(path: &Path) -> String {
    std::fs::read(path).map_or(SOMEONE.into(), |bytes| holder(&bytes).0)
}

/// Who holds the lock whose bytes are `bytes`, and whether that process is gone. A lock that
/// can't be read is never gone.
fn judge(bytes: &[u8], check: &dyn ProcessCheck) -> (String, bool) {
    let (who, pid) = holder(bytes);
    let gone = pid.is_some_and(|pid| check.is_running(pid) == Some(false));
    (who, gone)
}

/// What `doctor` sees (§9.1): no lock, one held by a running command, or one left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockStatus {
    Free,
    /// `escadre apply (pid 4242)`, or `an escadre command` for a lock that can't be read.
    Live(String),
    Stale(String),
}

fn lock_path(dir: &Path) -> PathBuf {
    dir.join(".escadre").join("state.lock")
}

/// The lock of the state in `dir`, as `doctor` reports it. Never takes or removes it.
pub fn lock_status(dir: &Path, check: &dyn ProcessCheck) -> LockStatus {
    match std::fs::read(lock_path(dir)) {
        Ok(bytes) => match judge(&bytes, check) {
            (who, true) => LockStatus::Stale(who),
            (who, false) => LockStatus::Live(who),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => LockStatus::Free,
        Err(_) => LockStatus::Live(SOMEONE.into()),
    }
}

/// What `doctor` sees of `.escadre/state.lock.takeover` (DECISIONS 76): none, one a running
/// command holds (or one that can't be read, which no command removes), or one a takeover that
/// didn't finish left, judged as the next command holding the lock judges it before removing it.
/// Never removes it.
pub fn takeover_status(dir: &Path, check: &dyn ProcessCheck) -> LockStatus {
    match std::fs::read(takeover_path(&dir.join(".escadre"))) {
        Ok(bytes) if dead_taker(&bytes, check) => LockStatus::Stale(holder(&bytes).0),
        Ok(bytes) => LockStatus::Live(holder(&bytes).0),
        Err(e) if e.kind() == ErrorKind::NotFound => LockStatus::Free,
        Err(_) => LockStatus::Live(SOMEONE.into()),
    }
}

/// Whether the takeover file holding `bytes` was left by a taker that's gone: one that doesn't
/// parse, or whose process `check` says isn't running.
fn dead_taker(bytes: &[u8], check: &dyn ProcessCheck) -> bool {
    holder(bytes)
        .1
        .is_none_or(|pid| check.is_running(pid) == Some(false))
}

/// `state/locked` for a lock `who` holds.
pub fn locked(who: &str) -> Diagnostic {
    Diagnostic::error(
        "state/locked",
        format!("{who} is using .escadre/state.json"),
    )
    .with_fix("wait for it to finish, or delete .escadre/state.lock if no escadre is running")
}

/// The lock, held until dropped, on every path where Rust drops it (an early return, an error, a
/// panic that unwinds). Then `state.lock` goes, and so does the `.escadre` directory when this
/// command made it and left it empty, so a refused `apply` leaves the project as it found it.
#[derive(Debug)]
pub struct StateLock {
    // Fields drop in order: the file, then the directory it was in.
    _file: Owned,
    _dir: MadeDir,
}

/// One try at creating the lock.
enum Attempt {
    Taken(StateLock),
    /// Another command's lock, as its bytes were read.
    Held(Vec<u8>),
    /// The lock, or `.escadre` with it, went away between two steps.
    Gone,
}

impl StateLock {
    /// Takes the lock for `command` (`apply`, `destroy`, `import`), before state is read, with
    /// `create_new`. A live lock is `state/locked`; a stale one is taken over (and the warning
    /// `state/stale-lock` returned) only while holding `state.lock.takeover`, so two commands
    /// that find the same stale lock can't both take it.
    pub fn acquire(
        dir: &Path,
        command: &str,
        check: &dyn ProcessCheck,
    ) -> Result<(StateLock, Option<Diagnostic>)> {
        StateLock::acquire_with(dir, command, check, &|| {})
    }

    /// `acquire`, calling `paused` while holding the takeover file, before the stale lock is read
    /// again: a test hook.
    pub fn acquire_with(
        dir: &Path,
        command: &str,
        check: &dyn ProcessCheck,
        paused: &dyn Fn(),
    ) -> Result<(StateLock, Option<Diagnostic>)> {
        let state_dir = dir.join(".escadre");
        let path = lock_path(dir);
        let record = format!(
            "{{\"pid\": {}, \"command\": {}}}\n",
            std::process::id(),
            serde_json::Value::from(command)
        );
        // A lock released meanwhile, maybe with its directory, is tried once more.
        let mut attempt = try_create(&state_dir, &path, &record)?;
        if matches!(attempt, Attempt::Gone) {
            attempt = try_create(&state_dir, &path, &record)?;
        }
        let seen = match attempt {
            Attempt::Taken(lock) => {
                heal_takeover(&state_dir, check);
                return Ok((lock, None));
            }
            Attempt::Held(bytes) => bytes,
            // Released and taken again twice while this command looked: it's busy.
            Attempt::Gone => return Err(locked(SOMEONE).into()),
        };
        let (who, gone) = judge(&seen, check);
        if !gone {
            return Err(locked(&who).into());
        }
        let _takeover = match create(&takeover_path(&state_dir), &record) {
            Ok(file) => file,
            // Another command is taking it over, or the one that made `.escadre` removed it.
            Err(e) if e.kind() == ErrorKind::AlreadyExists || removed(&state_dir) => {
                return Err(locked(&who).into());
            }
            Err(e) => return Err(failed("can't create .escadre/state.lock.takeover", &e)),
        };
        paused();
        // Removed only while it still holds the stale record judged above.
        if std::fs::read(&path).ok().as_ref() != Some(&seen) {
            return Err(locked(&holding(&path)).into());
        }
        std::fs::remove_file(&path).map_err(|e| failed("can't remove .escadre/state.lock", &e))?;
        let file = match create(&path, &record) {
            Ok(file) => file,
            // A command that never saw the stale lock took the free one first, or removed
            // `.escadre` on its way out.
            Err(e) if e.kind() == ErrorKind::AlreadyExists || removed(&state_dir) => {
                return Err(locked(&holding(&path)).into());
            }
            Err(e) => return Err(failed(CREATE, &e)),
        };
        let warning = Diagnostic::warning(
            "state/stale-lock",
            format!("removed a lock left by {who}, which isn't running"),
        );
        let lock = StateLock {
            _file: file,
            _dir: MadeDir(None),
        };
        Ok((lock, Some(warning)))
    }
}

/// Creates `.escadre` when it's missing, then the lock in it; reads the lock that's there
/// otherwise.
fn try_create(state_dir: &Path, path: &Path, record: &str) -> Result<Attempt> {
    let made = match std::fs::create_dir(state_dir) {
        Ok(()) => MadeDir(Some(state_dir.to_path_buf())),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => MadeDir(None),
        Err(e) => return Err(failed(CREATE, &e)),
    };
    match create(path, record) {
        Ok(file) => {
            return Ok(Attempt::Taken(StateLock {
                _file: file,
                _dir: made,
            }));
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        // `.escadre` went away with the command that made it: macOS can say EINVAL rather than
        // NotFound while it goes. A link to nowhere is a failure.
        Err(e)
            if removed(state_dir) || (e.kind() == ErrorKind::NotFound && !dangling(state_dir)) =>
        {
            return Ok(Attempt::Gone);
        }
        Err(e) => return Err(failed(CREATE, &e)),
    }
    match std::fs::read(path) {
        Ok(bytes) => Ok(Attempt::Held(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Attempt::Gone),
        Err(_) => Err(locked(SOMEONE).into()),
    }
}

/// Whether `dir` is gone: a create in it that failed meanwhile is contention, not a failure.
fn removed(dir: &Path) -> bool {
    dir.symlink_metadata()
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

/// Whether `dir` is there but isn't a directory: a link to nowhere, say.
fn dangling(dir: &Path) -> bool {
    dir.symlink_metadata().is_ok() && !dir.is_dir()
}

fn takeover_path(state_dir: &Path) -> PathBuf {
    state_dir.join("state.lock.takeover")
}

/// Removes a takeover file a killed taker left (DECISIONS 76): one that doesn't parse, or whose
/// process `check` says is gone, read the same twice. Called while this command holds the lock,
/// when no takeover can succeed anyway: a taker's re-read never matches the stale record it
/// judged. Without this, the file would block every later stale takeover. A live taker's file is
/// empty between its `create_new` and `write_all`, so the heal may remove it then too: harmless,
/// since that taker's re-read fails while this lock is held, and its drop leaves alone a newer
/// file holding another record.
fn heal_takeover(state_dir: &Path, check: &dyn ProcessCheck) {
    let path = takeover_path(state_dir);
    let Ok(left) = std::fs::read(&path) else {
        return;
    };
    if dead_taker(&left, check) && std::fs::read(&path).is_ok_and(|again| again == left) {
        let _ = std::fs::remove_file(&path);
    }
}

/// A file this command created holding `content`, removed on drop while it still holds it: one
/// another command wrote since (once someone deleted this one by hand) stays.
#[derive(Debug)]
struct Owned {
    path: PathBuf,
    content: String,
}

impl Drop for Owned {
    fn drop(&mut self) {
        if std::fs::read(&self.path).is_ok_and(|bytes| bytes == self.content.as_bytes()) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// The `.escadre` directory when this command made it, removed on drop if it's empty then: once
/// state.json is in it, it stays.
#[derive(Debug)]
struct MadeDir(Option<PathBuf>);

impl Drop for MadeDir {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Creates `path` holding `content` with `create_new`. A file it couldn't fill is removed again:
/// half a record would read as a live lock.
fn create(path: &Path, content: &str) -> std::io::Result<Owned> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Err(e) = file.write_all(content.as_bytes()) {
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(Owned {
        path: path.to_path_buf(),
        content: content.to_string(),
    })
}

/// What a lock that can't be created reads as: `.escadre` included, since the lock is in it.
const CREATE: &str = "can't create .escadre/state.lock";

/// `state/lock-failed` (DECISIONS 76): no one holds the lock, this command can't make it.
fn failed(what: &str, e: &std::io::Error) -> Error {
    Diagnostic::error("state/lock-failed", format!("{what}: {e}"))
        .with_fix("check that you can write to the directory of escadre.yaml")
        .into()
}
