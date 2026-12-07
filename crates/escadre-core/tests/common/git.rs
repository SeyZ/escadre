//! Git fixtures for core tests (M9 spec §11). Every git here runs with `env_clear` plus the
//! allowlist: `PATH` (`system_path()`, so git is the system's), `HOME` set to a temp home,
//! `GIT_CONFIG_GLOBAL` pointing to an empty file in it and `GIT_CONFIG_NOSYSTEM=1`, so no test
//! reads your git configuration. The remote is a bare repository in the same temp dir.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use escadre_core::{GitOutput, GitRunner, SpawnGit};
use escadre_provider::Result;
use tempfile::TempDir;

/// What `PATH` holds for git in core tests: an `ssh` that refuses to run, then the system's
/// tools. A test that can't find git there fails; it never skips.
pub fn system_path() -> String {
    format!("{}:/usr/bin:/bin", no_ssh().display())
}

/// The directory of the `ssh` that refuses to run, made once per test binary under Cargo's
/// temp dir for tests.
fn no_ssh() -> &'static Path {
    static DIR: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-ssh");
        std::fs::create_dir_all(&dir).unwrap();
        // Written aside, then renamed: test binaries running at once each see a whole script.
        let aside = dir.join(format!("ssh.{}", std::process::id()));
        std::fs::write(
            &aside,
            "#!/bin/sh\necho 'ssh: core git tests never reach a host' >&2\nexit 255\n",
        )
        .unwrap();
        make_executable(&aside);
        std::fs::rename(&aside, dir.join("ssh")).unwrap();
        dir
    })
}

/// The `git` the fixture itself runs: the first one on `system_path()`.
pub fn system_git() -> PathBuf {
    system_path()
        .split(':')
        .map(|dir| Path::new(dir).join("git"))
        .find(|git| git.is_file())
        .expect("git tests need git in /usr/bin or /bin")
}

/// A temp dir named `escadre-…` (DECISIONS 96).
pub fn temp_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("escadre-")
        .tempdir()
        .unwrap()
}

fn make_executable(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    // Other tests can fork while a script is written and inherit its writable descriptor.
    // Copy in a child and replace the inode, so those descriptors cannot cause ETXTBSY.
    let stage = tempfile::Builder::new()
        .prefix("escadre-executable-")
        .tempdir_in(path.parent().unwrap())
        .unwrap();
    let executable = stage.path().join("script");
    assert!(
        Command::new("/bin/cp")
            .env_clear()
            .arg(path)
            .arg(&executable)
            .status()
            .unwrap()
            .success()
    );
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::rename(executable, path).unwrap();
}

/// A temp dir holding `home/` (with an empty `home/.gitconfig`), `origin.git` (`git init --bare`,
/// `HEAD` on `main`) and `work/`, a repository with `origin` added and one commit on `main`
/// (`escadre.yaml`, `agents: {}`), pushed to `origin`. Paths are canonical, as git prints them.
pub struct GitFixture {
    pub dir: TempDir,
    pub home: PathBuf,
    pub origin: PathBuf,
    pub work: PathBuf,
}

impl GitFixture {
    pub fn new() -> GitFixture {
        let dir = temp_dir();
        let root = dir.path().canonicalize().unwrap();
        let fixture = GitFixture {
            home: root.join("home"),
            origin: root.join("origin.git"),
            work: root.join("work"),
            dir,
        };
        std::fs::create_dir_all(&fixture.home).unwrap();
        std::fs::write(fixture.home.join(".gitconfig"), "").unwrap();
        let origin = fixture.origin.to_str().unwrap();
        fixture.git(&root, &["init", "-q", "--bare", "-b", "main", origin]);
        fixture.git(&root, &["init", "-q", "-b", "main", "work"]);
        fixture.git(&fixture.work, &["remote", "add", "origin", origin]);
        std::fs::write(fixture.work.join("escadre.yaml"), "agents: {}\n").unwrap();
        fixture.commit(&fixture.work, "Add escadre.yaml");
        fixture.git(&fixture.work, &["push", "-q", "origin", "main"]);
        fixture
    }

    /// The allowlist: `system_path()`, `HOME`, `GIT_CONFIG_GLOBAL` and `GIT_CONFIG_NOSYSTEM`.
    pub fn env(&self) -> BTreeMap<String, String> {
        BTreeMap::from([
            ("PATH".into(), system_path()),
            ("HOME".into(), self.home.to_str().unwrap().into()),
            (
                "GIT_CONFIG_GLOBAL".into(),
                self.home.join(".gitconfig").to_str().unwrap().into(),
            ),
            ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ])
    }

    /// Runs `git <args>` in `dir` with `env()` only, and returns its stdout; panics with its
    /// stderr when it fails.
    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        let out = Command::new(system_git())
            .args(args)
            .current_dir(dir)
            .env_clear()
            .envs(self.env())
            .output()
            .expect("git must run");
        assert!(
            out.status.success(),
            "git {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// `git` with `input` on its stdin.
    pub fn git_input(&self, dir: &Path, args: &[&str], input: &[u8]) -> String {
        use std::io::Write;
        use std::process::Stdio;
        let mut child = Command::new(system_git())
            .args(args)
            .current_dir(dir)
            .env_clear()
            .envs(self.env())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("git must run");
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed in {}: {}",
            dir.display(),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// A commit in `dir`'s repository whose tree holds one file, `name` (mode `100644`) with
    /// `content`, with `parent` if given and `message`, made with plumbing as Escadre makes its
    /// state and lock commits. Returns its oid; no ref points to it.
    pub fn file_commit(
        &self,
        dir: &Path,
        name: &str,
        content: &[u8],
        parent: Option<&str>,
        message: &str,
    ) -> String {
        let blob = self.git_input(dir, &["hash-object", "-w", "--stdin"], content);
        let entry = format!("100644 blob {}\t{name}\n", blob.trim_end());
        let tree = self.git_input(dir, &["mktree"], entry.as_bytes());
        let mut args = vec![
            "-c",
            "user.name=Escadre Test",
            "-c",
            "user.email=test@example.com",
            "commit-tree",
            tree.trim_end(),
        ];
        if let Some(parent) = parent {
            args.extend(["-p", parent]);
        }
        args.extend(["-F", "-"]);
        let commit = self.git_input(dir, &args, message.as_bytes());
        commit.trim_end().to_string()
    }

    /// Points `refname` on `dir`'s `origin` to `oid`, which `dir` holds, whatever it pointed to.
    pub fn push_ref(&self, dir: &Path, oid: &str, refname: &str) {
        self.git(dir, &["push", "-q", "origin", &format!("+{oid}:{refname}")]);
    }

    /// Commits everything in `dir` as `Escadre Test <test@example.com>` and returns the new
    /// commit's oid.
    pub fn commit(&self, dir: &Path, message: &str) -> String {
        self.git(dir, &["add", "-A"]);
        self.git(
            dir,
            &[
                "-c",
                "user.name=Escadre Test",
                "-c",
                "user.email=test@example.com",
                "commit",
                "-q",
                "-m",
                message,
            ],
        );
        self.git(dir, &["rev-parse", "HEAD"]).trim_end().to_string()
    }

    /// A `SpawnGit` in `work` over `env()`, scrubbing nothing more.
    pub fn spawn(&self) -> SpawnGit {
        self.spawn_in(&self.work)
    }

    /// A `SpawnGit` in `dir` over `env()`, scrubbing nothing more.
    pub fn spawn_in(&self, dir: &Path) -> SpawnGit {
        SpawnGit::new(dir, self.env(), Vec::new())
    }
}

/// A temp dir holding one executable, `git`, with `script` as its content.
pub fn fake_git(script: &str) -> TempDir {
    let bin = temp_dir();
    let git = bin.path().join("git");
    std::fs::write(&git, script).unwrap();
    make_executable(&git);
    bin
}

/// A `GitRunner` that logs each call's arguments (after the fixed options) and hands the call to
/// `inner`, unless a fault set with `fail`, `answer`, `fail_after` or `pause` matches it. A fault
/// matches the `nth` call (from 1) whose arguments start with its `args`, counted from when the
/// fault is set, so `&["push"]` counts every later push.
pub struct RecordingGit<R> {
    inner: R,
    calls: Mutex<Vec<Vec<String>>>,
    faults: Mutex<Vec<Fault>>,
}

struct Fault {
    args: Vec<String>,
    nth: usize,
    seen: usize,
    action: Option<Action>,
}

enum Action {
    /// Answer this instead of running.
    Fail(GitOutput),
    /// Run, then answer this instead of what the call gave.
    After(GitOutput),
    Pause(Box<dyn FnOnce() + Send>),
}

impl<R: GitRunner> RecordingGit<R> {
    pub fn new(inner: R) -> RecordingGit<R> {
        RecordingGit {
            inner,
            calls: Mutex::new(Vec::new()),
            faults: Mutex::new(Vec::new()),
        }
    }

    /// Every call's arguments so far, in order, the faulted ones included.
    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }

    /// The matching call answers `code` and `stderr` (stdout empty) without running.
    pub fn fail(&self, args: &[&str], nth: usize, code: i32, stderr: &str) {
        self.answer(args, nth, failure(code, stderr));
    }

    /// The matching call answers `out` without running.
    pub fn answer(&self, args: &[&str], nth: usize, out: GitOutput) {
        self.add(args, nth, Action::Fail(out));
    }

    /// The matching call runs, then answers `code` and `stderr` (stdout empty), as a push whose
    /// connection dropped after the remote took it.
    pub fn fail_after(&self, args: &[&str], nth: usize, code: i32, stderr: &str) {
        self.answer_after(args, nth, failure(code, stderr));
    }

    /// The matching call runs, then answers `out` instead of what it gave.
    pub fn answer_after(&self, args: &[&str], nth: usize, out: GitOutput) {
        self.add(args, nth, Action::After(out));
    }

    /// `before` runs right before the matching call, which then runs as usual.
    pub fn pause(&self, args: &[&str], nth: usize, before: impl FnOnce() + Send + 'static) {
        self.add(args, nth, Action::Pause(Box::new(before)));
    }

    fn add(&self, args: &[&str], nth: usize, action: Action) {
        assert!(nth >= 1, "occurrences count from 1");
        self.faults.lock().unwrap().push(Fault {
            args: args.iter().map(|a| a.to_string()).collect(),
            nth,
            seen: 0,
            action: Some(action),
        });
    }
}

impl<R: GitRunner> GitRunner for RecordingGit<R> {
    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<GitOutput> {
        let call: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        self.calls.lock().unwrap().push(call.clone());
        // Collected under the lock and run after it, so a callback can use this runner.
        let mut fired = Vec::new();
        for fault in self.faults.lock().unwrap().iter_mut() {
            if call.starts_with(&fault.args) {
                fault.seen += 1;
                if fault.seen == fault.nth {
                    fired.extend(fault.action.take());
                }
            }
        }
        let (mut answer, mut after) = (None, None);
        for action in fired {
            match action {
                Action::Pause(before) => before(),
                Action::Fail(out) => answer = answer.or(Some(out)),
                Action::After(out) => after = after.or(Some(out)),
            }
        }
        if let Some(out) = answer {
            return Ok(out);
        }
        let out = self.inner.run(args, input)?;
        Ok(after.unwrap_or(out))
    }
}

fn failure(code: i32, stderr: &str) -> GitOutput {
    GitOutput {
        code,
        stdout: Vec::new(),
        stderr: stderr.into(),
    }
}
