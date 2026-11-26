//! The git backend at the CLI (M9 spec §11, DECISIONS 129 R6): a project that is a git checkout
//! on `main`, whose `origin` is a bare repository in a temp dir. Every `git` here and every `git`
//! Escadre runs gets `PATH` from `system_path()` (so the system's git, after a test's own fakes),
//! the project's temp home, an empty `GIT_CONFIG_GLOBAL` and `GIT_CONFIG_NOSYSTEM=1`: no test
//! reads your git configuration or opens a network connection.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use assert_cmd::Command;
use escadre_core::LockInfo;
use tempfile::TempDir;

use super::{FAKE_SSH, Fleet, system_path, temp_dir};

pub const STATE: &str = "refs/escadre/state";
pub const LOCK: &str = "refs/escadre/lock";
/// §7.8's lock id.
pub const ID: &str = "3f9a1c07b2de";

/// §7.8's lock record, as an interrupted `escadre apply` on another machine left it (an obviously
/// fake machine id, DECISIONS 134).
pub fn left() -> LockInfo {
    LockInfo {
        pid: 4242,
        command: "apply".into(),
        id: Some(ID.into()),
        who: Some("alice@laptop".into()),
        when: Some("2026-11-10T14:03:22Z".into()),
        host: Some("laptop".into()),
        machine: Some("00000000-0000-4000-8000-000000000001".into()),
        escadre: Some("0.1.0".into()),
    }
}

/// The `git` the harness runs, and the one behind `recording_git`: the first on `system_path()`.
pub fn system_git() -> PathBuf {
    system_path()
        .split(':')
        .map(|dir| Path::new(dir).join("git"))
        .find(|git| git.is_file())
        .expect("git tests need git in /usr/bin or /bin")
}

/// A `git` in front of the system's that logs every call's environment to `<root>/git.env` (one
/// block per call, ended by `--`), fails `ls-remote` printing `<root>/fail-ls-remote` (a
/// credential URL unless the file holds a line of its own) while that file exists, and counts
/// the pushes of `refs/escadre/state` in `pushes`, logging each to `calls` next to the fake
/// `ssh`'s lines and failing the one whose number `fail-push` holds, and right before the next
/// push of `refs/escadre/lock` moves `refs/escadre/state` on `origin` to the commit `move-state`
/// names (once). `root` (the fake `ssh`'s) is written into the script: git's allowlisted
/// environment doesn't carry it.
pub fn recording_git(root: &Path) -> String {
    RECORDING_GIT
        .replace("@ROOT@", &root.display().to_string())
        .replace("@GIT@", &system_git().display().to_string())
}

const RECORDING_GIT: &str = r#"#!/bin/sh
root='@ROOT@'
{ /usr/bin/env; echo --; } >> "$root/git.env"
case " $* " in
  *" ls-remote "*)
    if [ -f "$root/fail-ls-remote" ]; then
      if [ -s "$root/fail-ls-remote" ]; then
        /bin/cat "$root/fail-ls-remote" >&2
      else
        echo "fatal: unable to access 'https://x-access-token:SECRET@example.com/canary-token-0001/': Could not resolve host" >&2
      fi
      exit 128
    fi;;
  *" push "*":refs/escadre/lock "*)
    if [ -f "$root/move-state" ]; then
      '@GIT@' push -q origin "+$(/bin/cat "$root/move-state"):refs/escadre/state" && /bin/rm "$root/move-state"
    fi;;
  *" push "*":refs/escadre/state "*)
    n=$(( $(/bin/cat "$root/pushes" 2>/dev/null || echo 0) + 1 ))
    echo "$n" > "$root/pushes"
    echo "git push refs/escadre/state" >> "$root/calls"
    if [ "$n" = "$(/bin/cat "$root/fail-push" 2>/dev/null)" ]; then
      echo "fatal: unable to access 'https://x-access-token:SECRET@example.com/': Could not resolve host" >&2
      exit 128
    fi;;
esac
exec '@GIT@' "$@"
"#;

/// An `ssh` in front of the fake one that, while the file `$ESCADRE_TEST_PAUSE` names exists,
/// marks `<it>.paused` and waits before each write (a call whose command holds `cat > `): a run
/// stops there holding the lock, after phase 1 recorded what it's about to write (M4 §6.4), until
/// the test lets it go or kills it (then the write never happens). Only a run started with
/// `ESCADRE_TEST_PAUSE` set waits.
pub const PAUSING_SSH: &str = r#"#!/bin/sh
case "$*" in
  *"cat > "*)
    if [ -n "$ESCADRE_TEST_PAUSE" ] && [ -f "$ESCADRE_TEST_PAUSE" ]; then
      touch "$ESCADRE_TEST_PAUSE.paused"
      while [ -f "$ESCADRE_TEST_PAUSE" ]; do sleep 0.1; done
      # A run killed meanwhile writes nothing.
      kill -0 "$PPID" 2>/dev/null || exit 255
    fi;;
esac
exec "$(dirname "$0")/fake-ssh" "$@"
"#;

/// A checkout and its `origin`.
pub struct Shared {
    pub fleet: Fleet,
    /// Holds `origin.git`, and any clone a test makes.
    pub remote: TempDir,
}

impl Shared {
    /// `config` as `escadre.yaml`, with `reviewer.md` and a `.gitignore` (`.env`, `.escadre/`,
    /// `ws/`), committed on `main` and pushed to `origin`.
    pub fn new(config: &str) -> Shared {
        let shared = Shared {
            fleet: Fleet::new(config),
            remote: temp_dir(),
        };
        std::fs::write(shared.home().join(".gitconfig"), "").unwrap();
        std::fs::write(shared.dir().join(".gitignore"), ".env\n.escadre/\nws/\n").unwrap();
        let origin = shared.origin().display().to_string();
        shared.git(
            shared.remote.path(),
            &["init", "-q", "--bare", "-b", "main", &origin],
        );
        shared.git(shared.dir(), &["init", "-q", "-b", "main"]);
        shared.git(shared.dir(), &["remote", "add", "origin", &origin]);
        shared.commit_all("Add the agents");
        shared
    }

    pub fn dir(&self) -> &Path {
        self.fleet.project.dir.path()
    }

    pub fn home(&self) -> &Path {
        self.fleet.project.home.path()
    }

    pub fn origin(&self) -> PathBuf {
        self.remote.path().join("origin.git")
    }

    /// `escadre` in the checkout, as `Fleet` runs it, with git's isolation and `ESCADRE_WHO=ci`.
    pub fn escadre(&self) -> Command {
        self.escadre_in(self.dir())
    }

    /// `escadre()` with `tools` on `PATH` after the fake `ssh` (and anything `install` put
    /// there), then `system_path()`.
    pub fn escadre_with(&self, tools: &super::Tools) -> Command {
        let mut cmd = self.escadre();
        cmd.env(
            "PATH",
            tools.search_path(&format!("{}:", self.fleet.bin_path())),
        );
        cmd
    }

    /// `escadre` run in `dir`, a clone under `remote` or the checkout.
    pub fn escadre_in(&self, dir: &Path) -> Command {
        let mut cmd = self.fleet.escadre();
        cmd.current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", self.home().join(".gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("ESCADRE_WHO", "ci")
            .env(
                "ESCADRE_TEST_FS_ROOTS",
                self.fleet.project.fs_roots(&[self.remote.path()]),
            );
        cmd
    }

    /// `escadre <args>` started in the background, with `escadre()`'s environment plus `env`.
    pub fn spawn(&self, args: &[&str], env: &[(&str, &str)]) -> std::process::Child {
        let cmd = self.escadre();
        let mut child = std::process::Command::new(cmd.get_program());
        child.env_clear().current_dir(self.dir()).args(args);
        for (name, value) in cmd.get_envs() {
            if let Some(value) = value {
                child.env(name, value);
            }
        }
        for (name, value) in env {
            child.env(name, value);
        }
        child
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap()
    }

    /// The test's own `git` in `dir`, isolated like Escadre's; stdout, or a panic with stderr.
    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        self.git_input(dir, args, b"")
    }

    pub fn git_input(&self, dir: &Path, args: &[&str], input: &[u8]) -> String {
        let mut child = std::process::Command::new(system_git())
            .current_dir(dir)
            .env_clear()
            .env("PATH", system_path())
            .env("HOME", self.home())
            .env("GIT_CONFIG_GLOBAL", self.home().join(".gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .args([
                "-c",
                "user.name=Escadre Test",
                "-c",
                "user.email=test@example.com",
            ])
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// Commits everything in the checkout and pushes `main`. Returns `HEAD`.
    pub fn commit_all(&self, message: &str) -> String {
        self.git(self.dir(), &["add", "-A"]);
        self.git(
            self.dir(),
            &["commit", "-q", "--allow-empty", "-m", message],
        );
        self.git(self.dir(), &["push", "-q", "origin", "main"]);
        self.head()
    }

    pub fn head(&self) -> String {
        self.git(self.dir(), &["rev-parse", "HEAD"])
            .trim_end()
            .to_string()
    }

    /// Rewrites `escadre.yaml` and commits it. Returns `HEAD`.
    pub fn configure(&self, config: &str) -> String {
        self.fleet.configure(config);
        self.commit_all("Change the agents")
    }

    /// The commit `refname` points to on `origin`.
    pub fn on_origin(&self, refname: &str) -> Option<String> {
        let out = self.git(
            &self.origin(),
            &["for-each-ref", "--format=%(objectname)", refname],
        );
        let oid = out.trim_end();
        (!oid.is_empty()).then(|| oid.to_string())
    }

    /// Every ref on `origin`, with its oid.
    pub fn origin_refs(&self) -> String {
        self.git(&self.origin(), &["for-each-ref"])
    }

    /// `state.json` of the shared state, as stored.
    pub fn state_json(&self) -> Option<String> {
        let oid = self.on_origin(STATE)?;
        Some(self.git(
            &self.origin(),
            &["cat-file", "blob", &format!("{oid}:state.json")],
        ))
    }

    /// The message of the last state commit.
    pub fn state_message(&self) -> Option<String> {
        let oid = self.on_origin(STATE)?;
        Some(self.git(&self.origin(), &["log", "-1", "--format=%B", &oid]))
    }

    /// `lock.json` of the lock, as stored.
    pub fn lock_json(&self) -> Option<String> {
        let oid = self.on_origin(LOCK)?;
        Some(self.git(
            &self.origin(),
            &["cat-file", "blob", &format!("{oid}:lock.json")],
        ))
    }

    /// A parentless commit holding `file` with `content` and `message`, force-pushed to
    /// `refname` on `origin`. Returns its oid.
    pub fn put(&self, refname: &str, file: &str, content: &[u8], message: &str) -> String {
        let commit = self.commit_object(file, content, message);
        self.git(
            self.dir(),
            &["push", "-q", "origin", &format!("+{commit}:{refname}")],
        );
        commit
    }

    /// `put`'s commit, in the checkout only: nothing is pushed. Returns its oid.
    pub fn commit_object(&self, file: &str, content: &[u8], message: &str) -> String {
        let dir = self.dir();
        let blob = self.git_input(dir, &["hash-object", "-w", "--stdin"], content);
        let entry = format!("100644 blob {}\t{file}\n", blob.trim_end());
        let tree = self.git_input(dir, &["mktree"], entry.as_bytes());
        let commit = self.git_input(
            dir,
            &["commit-tree", tree.trim_end(), "-F", "-"],
            message.as_bytes(),
        );
        commit.trim_end().to_string()
    }

    /// `record` as the lock on `origin`, as the run that took it wrote it.
    pub fn hold(&self, record: &LockInfo) -> String {
        let id = record.id.as_deref().unwrap_or_default();
        let who = record.who.as_deref().unwrap_or_default();
        let message = format!("escadre lock {id}\n\nWho: {who}\n");
        self.put(LOCK, "lock.json", record.to_json().as_bytes(), &message)
    }

    /// `json` as the shared state, saved by `alice@laptop` from this checkout's `HEAD`.
    pub fn put_state(&self, json: &str) -> String {
        let message = format!(
            "escadre apply\n\nWho: alice@laptop\nLock: {ID}\nConfig: escadre.yaml\nSource: {}\n",
            self.head()
        );
        self.put(STATE, "state.json", json.as_bytes(), &message)
    }

    /// `script` as `origin`'s hook `name`.
    pub fn hook(&self, name: &str, script: &str) {
        use std::os::unix::fs::PermissionsExt;
        let path = self.origin().join("hooks").join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// Puts `recording_git` in front of the system's git.
    pub fn record_git(&self) {
        self.fleet
            .install("git", &recording_git(self.fleet.root.path()));
    }

    /// Makes `recording_git` fail `ls-remote` printing `stderr`, or a credential URL when empty.
    pub fn fail_ls_remote(&self, stderr: &str) {
        std::fs::write(self.fleet.root.path().join("fail-ls-remote"), stderr).unwrap();
    }

    /// What `recording_git` logged of the environments it ran with.
    pub fn git_env(&self) -> String {
        std::fs::read_to_string(self.fleet.root.path().join("git.env")).unwrap_or_default()
    }

    /// Makes `recording_git` fail the `nth` push of `refs/escadre/state` from now on.
    pub fn fail_push(&self, nth: usize) {
        let root = self.fleet.root.path();
        let _ = std::fs::remove_file(root.join("pushes"));
        std::fs::write(root.join("fail-push"), nth.to_string()).unwrap();
    }

    /// How many pushes of `refs/escadre/state` `recording_git` saw since `fail_push`.
    pub fn pushes(&self) -> usize {
        std::fs::read_to_string(self.fleet.root.path().join("pushes"))
            .map_or(0, |n| n.trim().parse().unwrap())
    }

    /// Puts `PAUSING_SSH` in front of the fake `ssh`.
    pub fn pausing_hosts(&self) {
        self.fleet.install("fake-ssh", FAKE_SSH);
        self.fleet.install("ssh", PAUSING_SSH);
    }
}

/// Waits up to 60 seconds for `path` to exist.
pub fn wait_for(path: &Path) {
    for _ in 0..600 {
        if path.exists() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    panic!("{} never appeared", path.display());
}
