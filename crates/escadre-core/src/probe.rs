//! The probes `detect` runs through (M7 spec §3.1): which executables are on `PATH`, and what
//! `<path> --version` prints, run so that it can't reach your files, your credentials or a model.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use escadre_provider::{Error, Probe, Result, VersionOutput, is_probe_name};

/// How long `--version` may run before its process group is killed.
pub const VERSION_TIMEOUT: Duration = Duration::from_secs(5);

/// `Err` unless `name` is a name `which` accepts, so a bad one never reaches a command.
pub(crate) fn check_tool_name(name: &str) -> Result<()> {
    if is_probe_name(name) {
        Ok(())
    } else {
        Err(Error::Message(format!("{name:?} isn't a tool name")))
    }
}

/// The paths one probe's `which` returned: the only ones its `version` runs.
#[derive(Default)]
pub(crate) struct Returned(Mutex<BTreeSet<String>>);

impl Returned {
    /// Remembers `found`, and gives it back.
    pub(crate) fn remember(&self, found: Option<String>) -> Option<String> {
        if let Some(found) = &found {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .insert(found.clone());
        }
        found
    }

    /// `Err` unless `which` returned `path`.
    pub(crate) fn check(&self, path: &str) -> Result<()> {
        let returned = self
            .0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .contains(path);
        if returned {
            Ok(())
        } else {
            Err(Error::Message(format!(
                "{path} isn't a path which returned"
            )))
        }
    }
}

/// What an exit 0 printed: its line, or `Exited(0)` when it printed none.
pub(crate) fn answered(stdout: &str) -> VersionOutput {
    VersionOutput::clean(stdout).map_or(VersionOutput::Exited(0), VersionOutput::Line)
}

/// Reads `pipe` to its end on another thread.
pub(crate) fn drain(pipe: Option<impl Read + Send + 'static>) -> Option<JoinHandle<String>> {
    pipe.map(|mut pipe| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            let _ = pipe.read_to_end(&mut out);
            String::from_utf8_lossy(&out).into_owned()
        })
    })
}

/// What `drain` read; nothing if its thread failed.
pub(crate) fn joined(reader: Option<JoinHandle<String>>) -> String {
    reader.and_then(|r| r.join().ok()).unwrap_or_default()
}

/// Waits for `child` for at most `timeout`: `Ok(None)` when it's still running by then.
pub(crate) fn wait_for(
    child: &mut Child,
    timeout: Duration,
) -> std::io::Result<Option<ExitStatus>> {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        if started.elapsed() >= timeout {
            return Ok(None);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// This machine's probe, for one `detect`: `version` runs only paths `which` returned.
pub struct LocalProbe {
    path: Option<OsString>,
    timeout: Duration,
    returned: Returned,
}

impl LocalProbe {
    /// Searches `path` (the process's `PATH`) and gives the tool that same `PATH`.
    pub fn new(path: Option<OsString>) -> LocalProbe {
        LocalProbe {
            path,
            timeout: VERSION_TIMEOUT,
            returned: Returned::default(),
        }
    }

    /// A probe that waits `timeout` instead of 5 seconds.
    pub fn with_timeout(mut self, timeout: Duration) -> LocalProbe {
        self.timeout = timeout;
        self
    }
}

impl Probe for LocalProbe {
    /// The first regular file named `name` with an execute bit in a `PATH` entry, skipping
    /// entries that are empty or not absolute, so `.` or a leading `:` never runs a file from the
    /// current directory. The path as joined: symlinks aren't resolved.
    fn which(&self, name: &str) -> Result<Option<String>> {
        check_tool_name(name)?;
        let Some(path) = &self.path else {
            return Ok(None);
        };
        let found = std::env::split_paths(path)
            .filter(|dir| dir.is_absolute())
            .map(|dir| dir.join(name))
            .find(|candidate| {
                candidate
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            })
            .map(|found| found.to_string_lossy().into_owned());
        Ok(self.returned.remember(found))
    }

    /// `<path> --version` in its own process group, stdin closed, stderr discarded, its current
    /// directory and `HOME` a fresh empty directory, its environment `PATH` and `HOME` only; the
    /// group is killed after the timeout, and after the run in any case, and the directory removed.
    fn version(&self, path: &str) -> Result<VersionOutput> {
        self.returned.check(path)?;
        let home = TempHome::new()?;
        let mut command = Command::new(path);
        command
            .arg("--version")
            .env_clear()
            .env("HOME", home.path())
            .current_dir(home.path())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        let mut child = command
            .spawn()
            .map_err(|e| Error::Message(format!("can't run {path}: {e}")))?;
        let group = child.id();
        let stdout = drain(child.stdout.take());
        let waited = wait_for(&mut child, self.timeout);
        // Whatever the tool left in its group goes too.
        kill_group(group);
        if !matches!(waited, Ok(Some(_))) {
            // The tool itself, should the group kill have failed, so the wait can't hang.
            let _ = child.kill();
            let _ = child.wait();
        }
        let status = waited.map_err(|e| Error::Message(format!("can't wait for {path}: {e}")))?;
        Ok(match status {
            None => VersionOutput::TimedOut,
            Some(status) if status.success() => answered(&joined(stdout)),
            Some(status) => VersionOutput::Exited(status.code().unwrap_or(-1)),
        })
    }
}

/// `kill -KILL -- -<group>`: std can't signal a process group without `unsafe`.
fn kill_group(group: u32) {
    let _ = Command::new("kill")
        .args(["-KILL", "--", &format!("-{group}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// A fresh empty directory, mode 700, removed on drop.
struct TempHome(PathBuf);

impl TempHome {
    fn new() -> Result<TempHome> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let base = std::env::temp_dir();
        for _ in 0..100 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = base.join(format!("escadre-probe-{}-{n}", std::process::id()));
            match std::fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => return Ok(TempHome(dir)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(Error::Message(format!("can't create a temp home: {e}"))),
            }
        }
        Err(Error::Message("can't create a temp home".into()))
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempHome {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
