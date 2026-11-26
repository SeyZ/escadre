//! The probes `detect` runs through (M7 spec §3.1): which executables are on `PATH`, and what
//! `<path> --version` prints, run so that it can't reach your files, your credentials or a model.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver};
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

/// How much of a pipe `drain` keeps. The rest is read and dropped, so the writer never blocks on
/// a full pipe and never gets a broken one from Escadre (ssh would then exit 255).
const KEPT: u64 = 64 * 1024;

/// Reads the first `KEPT` bytes of `pipe` on another thread, sent once the pipe closes. Nothing
/// ever waits for that thread: a pipe still open at the deadline is left to it.
pub(crate) fn drain(pipe: Option<impl Read + Send + 'static>) -> Receiver<String> {
    let (sender, receiver) = mpsc::channel();
    match pipe {
        None => {
            let _ = sender.send(String::new());
        }
        Some(mut pipe) => {
            std::thread::spawn(move || {
                let mut kept = Vec::new();
                let _ = pipe.by_ref().take(KEPT).read_to_end(&mut kept);
                let _ = std::io::copy(&mut pipe, &mut std::io::sink());
                let _ = sender.send(String::from_utf8_lossy(&kept).into_owned());
            });
        }
    }
    receiver
}

/// How long the read of a run's output may still take once its deadline has passed.
const SETTLE: Duration = Duration::from_millis(50);

/// One run's time limit, counted from its start: the wait and every read share it.
pub(crate) struct Deadline {
    started: Instant,
    timeout: Duration,
}

impl Deadline {
    pub(crate) fn after(timeout: Duration) -> Deadline {
        Deadline {
            started: Instant::now(),
            timeout,
        }
    }

    fn left(&self) -> Duration {
        self.timeout.saturating_sub(self.started.elapsed())
    }

    /// Waits for `child` until the deadline: `Ok(None)` when it's still running then.
    pub(crate) fn wait(&self, child: &mut Child) -> std::io::Result<Option<ExitStatus>> {
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(Some(status));
            }
            if self.left().is_zero() {
                return Ok(None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// What `drain` read, if its pipe closed before the deadline. The read gets at least
    /// `SETTLE`, so a tool that exits on the last tick isn't read as one that timed out.
    pub(crate) fn collect(&self, output: &Receiver<String>) -> Option<String> {
        output.recv_timeout(self.left().max(SETTLE)).ok()
    }
}

/// The first regular file named `name` with an execute bit in an absolute entry of `path`, as
/// joined: empty and relative entries (`.` among them) are skipped, and symlinks aren't resolved.
pub(crate) fn find_executable(path: &OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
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
        let found = self
            .path
            .as_deref()
            .and_then(|path| find_executable(path, name))
            .map(|found| found.to_string_lossy().into_owned());
        Ok(self.returned.remember(found))
    }

    /// `<path> --version` in its own process group, stdin closed, stderr discarded, its current
    /// directory and `HOME` a fresh empty directory, its environment `PATH` and `HOME` only. One
    /// deadline covers the run and the read of its output: stdout still open by then (a helper
    /// that left the group holds it) is `TimedOut` too. The group is killed after every run, and
    /// the directory removed.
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
        let deadline = Deadline::after(self.timeout);
        let group = child.id();
        let stdout = drain(child.stdout.take());
        let waited = deadline.wait(&mut child);
        // Whatever the tool left in its group goes too.
        kill_group(group, self.path.as_deref());
        if !matches!(waited, Ok(Some(_))) {
            // The tool itself, should the group kill have failed, so the wait can't hang.
            let _ = child.kill();
            let _ = child.wait();
        }
        let status = waited.map_err(|e| Error::Message(format!("can't wait for {path}: {e}")))?;
        Ok(match status {
            None => VersionOutput::TimedOut,
            Some(status) if status.success() => match deadline.collect(&stdout) {
                Some(out) => answered(&out),
                None => VersionOutput::TimedOut,
            },
            Some(status) => VersionOutput::Exited(status.code().unwrap_or(-1)),
        })
    }
}

/// The system's `name` (`/bin/<name>`, `/usr/bin/<name>`), else the one `which`'s rule finds in
/// `path`, so neither one in the current directory nor one a package puts first on `PATH` ever
/// runs.
pub(crate) fn system_tool(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    [Path::new("/bin"), Path::new("/usr/bin")]
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|tool| is_executable(tool))
        .or_else(|| path.and_then(|path| find_executable(path, name)))
}

/// `kill -KILL -- -<group>`: std can't signal a process group without `unsafe`. `kill` is the
/// system's, as `system_tool` finds it.
fn kill_group(group: u32, path: Option<&OsStr>) {
    let Some(kill) = system_tool("kill", path) else {
        return;
    };
    let _ = Command::new(kill)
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

#[cfg(test)]
mod tests {
    use super::*;

    /// A pipe whose writer exits just as the deadline passes: its first read waits 5 ms, then
    /// every read ends.
    struct ClosingLate(bool);

    impl Read for ClosingLate {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            if !std::mem::replace(&mut self.0, true) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Ok(0)
        }
    }

    #[test]
    fn reads_what_a_tool_printed_when_it_exits_on_the_last_tick() {
        let deadline = Deadline::after(Duration::ZERO);
        let output = drain(Some(ClosingLate(false)));
        assert_eq!(deadline.collect(&output), Some(String::new()));
    }
}
