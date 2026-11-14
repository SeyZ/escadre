//! The local state lock (M7 spec §10).

mod common;

use std::cell::RefCell;
use std::os::unix::fs::PermissionsExt;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::write_fixture;
use escadre_core::{
    LockStatus, ProcFs, ProcessCheck, Ps, StateLock, lock_status, system_processes, takeover_status,
};
use escadre_provider::{Diagnostic, Error};
use tempfile::TempDir;

/// The pid of a process that ran and is gone, tried again while the check still sees it running
/// (a pid reused at once on a busy machine).
fn gone() -> u32 {
    let check = system_processes();
    for _ in 0..100 {
        let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        if check.is_running(pid) == Some(false) {
            return pid;
        }
    }
    panic!("every pid tried was running again");
}

fn record(pid: u32, command: &str) -> String {
    format!("{{\"pid\": {pid}, \"command\": \"{command}\"}}\n")
}

/// A check that can't tell.
struct Unknown;

impl ProcessCheck for Unknown {
    fn is_running(&self, _pid: u32) -> Option<bool> {
        None
    }
}

fn error_of<T: std::fmt::Debug>(result: escadre_provider::Result<T>) -> Diagnostic {
    match result {
        Err(Error::Diagnostic(d)) => *d,
        other => panic!("{other:?}"),
    }
}

/// An executable `ps` in `dir` that runs `body`.
fn fake_ps(dir: &Path, body: &str) -> PathBuf {
    let path = dir.join("ps");
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

const FIX: &str = "wait for it to finish, or delete .escadre/state.lock if no escadre is running";

#[test]
fn holds_the_lock_until_dropped() {
    let dir = write_fixture(&[]);
    let lock_file = dir.path().join(".escadre/state.lock");
    let (lock, warning) = StateLock::acquire(dir.path(), "apply", &*system_processes()).unwrap();
    assert_eq!(warning, None);
    assert_eq!(
        std::fs::read_to_string(&lock_file).unwrap(),
        record(std::process::id(), "apply")
    );
    drop(lock);
    assert!(!lock_file.exists());
    assert!(
        !dir.path().join(".escadre").exists(),
        "the directory it made goes when it's left empty"
    );
    std::fs::create_dir_all(dir.path().join(".escadre")).unwrap();
    std::fs::write(dir.path().join(".escadre/state.json"), "{}").unwrap();
    drop(StateLock::acquire(dir.path(), "apply", &*system_processes()).unwrap());
    assert!(dir.path().join(".escadre/state.json").exists());
    std::fs::remove_file(dir.path().join(".escadre/state.json")).unwrap();
    drop(StateLock::acquire(dir.path(), "apply", &*system_processes()).unwrap());
    assert!(
        dir.path().join(".escadre").is_dir(),
        "a directory it didn't make stays, even empty"
    );
    let (lock, _) = StateLock::acquire(dir.path(), "apply", &*system_processes()).unwrap();
    // Deleted by hand while it was held, then taken by another command.
    std::fs::write(&lock_file, record(1, "destroy")).unwrap();
    drop(lock);
    assert_eq!(
        std::fs::read_to_string(&lock_file).unwrap(),
        record(1, "destroy"),
        "another command's lock stays"
    );
}

#[test]
fn refuses_a_second_writer_while_a_live_lock_exists() {
    let held = record(std::process::id(), "apply");
    let dir = write_fixture(&[(".escadre/state.lock", held.as_str())]);
    let d = error_of(StateLock::acquire(
        dir.path(),
        "import",
        &*system_processes(),
    ));
    assert_eq!(
        d,
        Diagnostic::error(
            "state/locked",
            format!(
                "escadre apply (pid {}) is using .escadre/state.json",
                std::process::id()
            )
        )
        .with_fix(FIX)
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.lock")).unwrap(),
        held,
        "never touched"
    );
    let unreadable = write_fixture(&[(".escadre/state.lock", "{\"pid\": ")]);
    assert_eq!(
        error_of(StateLock::acquire(
            unreadable.path(),
            "apply",
            &*system_processes()
        ))
        .message,
        "an escadre command is using .escadre/state.json"
    );
}

#[test]
fn takes_over_a_stale_lock_with_a_warning() {
    let pid = gone();
    let dir = write_fixture(&[(".escadre/state.lock", record(pid, "destroy").as_str())]);
    let (lock, warning) = StateLock::acquire(dir.path(), "apply", &*system_processes()).unwrap();
    assert_eq!(
        warning,
        Some(Diagnostic::warning(
            "state/stale-lock",
            format!("removed a lock left by escadre destroy (pid {pid}), which isn't running")
        ))
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.lock")).unwrap(),
        record(std::process::id(), "apply")
    );
    assert!(!dir.path().join(".escadre/state.lock.takeover").exists());
    drop(lock);
}

#[test]
fn lets_exactly_one_of_two_takeovers_proceed() {
    let pid = gone();
    let stale = record(pid, "apply");
    let dir = write_fixture(&[(".escadre/state.lock", stale.as_str())]);
    let check = system_processes();
    let second = RefCell::new(None);
    // The first pauses while it holds the takeover file, before it reads the lock again.
    let (lock, warning) = StateLock::acquire_with(dir.path(), "apply", &*check, &|| {
        *second.borrow_mut() = Some(StateLock::acquire(dir.path(), "import", &*check));
    })
    .unwrap();
    assert!(warning.is_some());
    let d = error_of(second.into_inner().unwrap());
    assert_eq!(
        d.message,
        format!("escadre apply (pid {pid}) is using .escadre/state.json"),
        "the other command waits with the stale record's text"
    );
    drop(lock);
}

#[test]
fn gives_up_a_takeover_when_the_lock_changed_meanwhile() {
    let dir = write_fixture(&[(".escadre/state.lock", record(gone(), "apply").as_str())]);
    let newer = record(std::process::id(), "destroy");
    let result = StateLock::acquire_with(dir.path(), "apply", &*system_processes(), &|| {
        std::fs::write(dir.path().join(".escadre/state.lock"), &newer).unwrap();
    });
    assert_eq!(
        error_of(result),
        Diagnostic::error(
            "state/locked",
            format!(
                "escadre destroy (pid {}) is using .escadre/state.json",
                std::process::id()
            )
        )
        .with_fix(FIX),
        "names the lock's new holder"
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.lock")).unwrap(),
        newer
    );
    assert!(!dir.path().join(".escadre/state.lock.takeover").exists());
}

#[test]
fn counts_a_lock_as_live_when_ps_cant_run() {
    let pid = gone();
    let dir = write_fixture(&[(".escadre/state.lock", record(pid, "apply").as_str())]);
    let missing = Ps::at("/nonexistent/ps");
    assert_eq!(missing.is_running(pid), None);
    assert_eq!(
        error_of(StateLock::acquire(dir.path(), "apply", &missing)).code,
        "state/locked"
    );
    assert_eq!(
        error_of(StateLock::acquire(dir.path(), "apply", &Unknown)).code,
        "state/locked"
    );
    let bin = TempDir::new().unwrap();
    let other_exit = Ps::at(fake_ps(bin.path(), "exit 2"));
    assert_eq!(other_exit.is_running(pid), None, "any exit but 0 and 1");
    assert_eq!(
        error_of(StateLock::acquire(dir.path(), "apply", &other_exit)).code,
        "state/locked"
    );
    let ps = Ps::find(None);
    assert_eq!(ps.is_running(std::process::id()), Some(true));
    assert_eq!(ps.is_running(pid), Some(false));
}

#[test]
fn runs_only_the_systems_ps_or_one_at_an_absolute_path() {
    let me = std::process::id();
    let bin = TempDir::new().unwrap();
    // A `ps` first on PATH that would call every process gone: the system's runs instead.
    fake_ps(bin.path(), "exit 1");
    let path = format!(":.:{}", bin.path().display());
    assert_eq!(Ps::find(Some(path.as_ref())).is_running(me), Some(true));
    assert_eq!(
        Ps::at("ps").is_running(me),
        None,
        "a relative path never runs"
    );
    assert_eq!(Ps::at(bin.path().join("ps")).is_running(me), Some(false));
}

#[test]
fn stops_waiting_for_a_ps_that_doesnt_finish() {
    let bin = TempDir::new().unwrap();
    let ps =
        Ps::at(fake_ps(bin.path(), "exec /bin/sleep 10")).with_timeout(Duration::from_millis(300));
    let started = Instant::now();
    assert_eq!(ps.is_running(std::process::id()), None);
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(300) && waited < Duration::from_secs(5),
        "it waits for the deadline, then stops: {waited:?}"
    );
}

#[test]
fn reads_proc_only_where_it_exists() {
    let pid = gone();
    if Path::new("/proc/self").exists() {
        assert_eq!(ProcFs.is_running(std::process::id()), Some(true));
        assert_eq!(ProcFs.is_running(pid), Some(false));
    } else {
        assert_eq!(ProcFs.is_running(std::process::id()), None, "can't tell");
        assert_eq!(ProcFs.is_running(pid), None, "can't tell");
    }
}

#[test]
fn removes_what_it_made_when_the_command_panics() {
    let dir = write_fixture(&[]);
    let lock_file = dir.path().join(".escadre/state.lock");
    let check = system_processes();
    let held = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let (_lock, _) = StateLock::acquire(dir.path(), "apply", &*check).unwrap();
        assert!(lock_file.exists());
        panic!("an apply that panics while it holds the lock");
    }));
    assert!(held.is_err());
    assert!(!lock_file.exists());
    assert!(!dir.path().join(".escadre").exists());
    let stale = record(gone(), "apply");
    std::fs::create_dir_all(dir.path().join(".escadre")).unwrap();
    std::fs::write(&lock_file, &stale).unwrap();
    let taking = std::panic::catch_unwind(AssertUnwindSafe(|| {
        StateLock::acquire_with(dir.path(), "apply", &*check, &|| {
            panic!("a takeover that panics while it holds the takeover file")
        })
    }));
    assert!(taking.is_err());
    assert_eq!(std::fs::read_to_string(&lock_file).unwrap(), stale);
    assert!(!dir.path().join(".escadre/state.lock.takeover").exists());
}

#[test]
fn reports_the_lock_without_touching_it() {
    let dir = write_fixture(&[]);
    let check = system_processes();
    assert_eq!(lock_status(dir.path(), &*check), LockStatus::Free);
    let me = std::process::id();
    std::fs::create_dir_all(dir.path().join(".escadre")).unwrap();
    std::fs::write(dir.path().join(".escadre/state.lock"), record(me, "apply")).unwrap();
    assert_eq!(
        lock_status(dir.path(), &*check),
        LockStatus::Live(format!("escadre apply (pid {me})"))
    );
    let pid = gone();
    std::fs::write(
        dir.path().join(".escadre/state.lock"),
        record(pid, "import"),
    )
    .unwrap();
    assert_eq!(
        lock_status(dir.path(), &*check),
        LockStatus::Stale(format!("escadre import (pid {pid})"))
    );
    assert_eq!(
        lock_status(dir.path(), &Unknown),
        LockStatus::Live(format!("escadre import (pid {pid})"))
    );
    std::fs::write(dir.path().join(".escadre/state.lock"), "").unwrap();
    assert_eq!(
        lock_status(dir.path(), &*check),
        LockStatus::Live("an escadre command".into())
    );
    assert!(dir.path().join(".escadre/state.lock").exists());
}

/// DECISIONS 76: a takeover file reads as the next command holding the lock judges it, and is
/// never touched.
#[test]
fn reports_a_takeover_file_the_way_the_next_lock_judges_it() {
    let dir = write_fixture(&[]);
    let check = system_processes();
    let takeover = dir.path().join(".escadre/state.lock.takeover");
    assert_eq!(takeover_status(dir.path(), &*check), LockStatus::Free);
    std::fs::create_dir_all(dir.path().join(".escadre")).unwrap();
    let me = std::process::id();
    std::fs::write(&takeover, record(me, "apply")).unwrap();
    assert_eq!(
        takeover_status(dir.path(), &*check),
        LockStatus::Live(format!("escadre apply (pid {me})"))
    );
    let pid = gone();
    std::fs::write(&takeover, record(pid, "destroy")).unwrap();
    assert_eq!(
        takeover_status(dir.path(), &*check),
        LockStatus::Stale(format!("escadre destroy (pid {pid})"))
    );
    assert_eq!(
        takeover_status(dir.path(), &Unknown),
        LockStatus::Live(format!("escadre destroy (pid {pid})"))
    );
    // Half a record is healed, unlike a lock that can't be read.
    std::fs::write(&takeover, "").unwrap();
    assert_eq!(
        takeover_status(dir.path(), &*check),
        LockStatus::Stale("an escadre command".into())
    );
    assert!(takeover.exists());
    let (lock, _) = StateLock::acquire(dir.path(), "apply", &*check).unwrap();
    assert!(
        !takeover.exists(),
        "the next command holding the lock removed it"
    );
    drop(lock);
}

const LOCK_FAILED_FIX: &str = "check that you can write to the directory of escadre.yaml";

#[test]
fn heals_a_takeover_file_a_killed_taker_left() {
    // Left by a taker killed before it wrote its record, or after: removed once the lock is held.
    for left in [String::new(), record(gone(), "apply")] {
        let dir = write_fixture(&[(".escadre/state.lock.takeover", left.as_str())]);
        drop(StateLock::acquire(dir.path(), "apply", &*system_processes()).unwrap());
        assert!(
            !dir.path().join(".escadre/state.lock.takeover").exists(),
            "{left:?}"
        );
    }
    // One a running command holds, or whose process can't be told, stays.
    let running = record(std::process::id(), "import");
    let dir = write_fixture(&[(".escadre/state.lock.takeover", running.as_str())]);
    drop(StateLock::acquire(dir.path(), "apply", &*system_processes()).unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.lock.takeover")).unwrap(),
        running
    );
    let untold = record(gone(), "apply");
    let dir = write_fixture(&[(".escadre/state.lock.takeover", untold.as_str())]);
    drop(StateLock::acquire(dir.path(), "apply", &Unknown).unwrap());
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.lock.takeover")).unwrap(),
        untold
    );
}

#[test]
fn takes_over_stale_locks_again_once_a_dead_takeover_is_cleared() {
    let stale = gone();
    let dir = write_fixture(&[
        (".escadre/state.lock", record(stale, "destroy").as_str()),
        (
            ".escadre/state.lock.takeover",
            record(gone(), "apply").as_str(),
        ),
    ]);
    let lock_file = dir.path().join(".escadre/state.lock");
    let check = system_processes();
    // The killed taker's file still blocks this stale lock, with the stale record's text.
    assert_eq!(
        error_of(StateLock::acquire(dir.path(), "apply", &*check)).message,
        format!("escadre destroy (pid {stale}) is using .escadre/state.json")
    );
    // The fix works, and the command that then holds the lock clears the takeover file.
    std::fs::remove_file(&lock_file).unwrap();
    let (lock, warning) = StateLock::acquire(dir.path(), "apply", &*check).unwrap();
    assert_eq!(warning, None);
    assert!(!dir.path().join(".escadre/state.lock.takeover").exists());
    drop(lock);
    // So the next stale lock is taken over again.
    let next = gone();
    std::fs::write(&lock_file, record(next, "apply")).unwrap();
    let (lock, warning) = StateLock::acquire(dir.path(), "apply", &*check).unwrap();
    assert_eq!(
        warning,
        Some(Diagnostic::warning(
            "state/stale-lock",
            format!("removed a lock left by escadre apply (pid {next}), which isn't running")
        ))
    );
    drop(lock);
}

#[test]
fn names_a_lock_it_cant_create() {
    // `.escadre` is a file, or a link to nowhere.
    let file = write_fixture(&[(".escadre", "")]);
    let nowhere = write_fixture(&[]);
    std::os::unix::fs::symlink(nowhere.path().join("gone"), nowhere.path().join(".escadre"))
        .unwrap();
    for (dir, reason) in [
        (&file, "Not a directory (os error 20)"),
        (&nowhere, "No such file or directory (os error 2)"),
    ] {
        assert_eq!(
            error_of(StateLock::acquire(
                dir.path(),
                "apply",
                &*system_processes()
            )),
            Diagnostic::error(
                "state/lock-failed",
                format!("can't create .escadre/state.lock: {reason}")
            )
            .with_fix(LOCK_FAILED_FIX)
        );
    }
    // A directory it can't write to.
    let dir = write_fixture(&[]);
    let mode = |mode| {
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o500);
    let result = StateLock::acquire(dir.path(), "apply", &*system_processes());
    mode(0o700);
    assert_eq!(
        error_of(result),
        Diagnostic::error(
            "state/lock-failed",
            "can't create .escadre/state.lock: Permission denied (os error 13)"
        )
        .with_fix(LOCK_FAILED_FIX)
    );
    assert!(!dir.path().join(".escadre").exists());
}

/// A check that finds the holder gone, after the command that made `.escadre` removed it.
struct RemovedMeanwhile(PathBuf);

impl ProcessCheck for RemovedMeanwhile {
    fn is_running(&self, _pid: u32) -> Option<bool> {
        std::fs::remove_dir_all(&self.0).unwrap();
        Some(false)
    }
}

#[test]
fn reads_a_takeover_whose_escadre_went_away_as_contention() {
    let dir = write_fixture(&[(".escadre/state.lock", record(4242, "destroy").as_str())]);
    let check = RemovedMeanwhile(dir.path().join(".escadre"));
    assert_eq!(
        error_of(StateLock::acquire(dir.path(), "apply", &check)),
        escadre_core::locked("escadre destroy (pid 4242)")
    );
    assert!(!dir.path().join(".escadre").exists());
}
