//! The shared state on a git remote (M9 spec §7.4): `<prefix>/state` points to a commit holding
//! `state.json`, `<prefix>/lock` to one holding the lock record. Reading fetches the objects it
//! lacks into the repository's object store, and never writes a ref, `FETCH_HEAD` or a file.

use std::path::{Component, Path, PathBuf};

use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::{Diagnostic, Error, Result};

use super::{
    GitOutput, GitRunner, RepoInfo, check_git_version, check_remote, git_line, is_oid, repo_info,
    sanitize_line, state_error,
};
use crate::lock::LockInfo;
use crate::state::{State, parse_state};
use crate::store::{Snapshot, StateStore, Unlocked};

/// The state of one config file, kept on `remote` under `prefix`.
pub struct GitStore<R: GitRunner> {
    dir: PathBuf,
    config_file: String,
    remote: String,
    state_ref: String,
    lock_ref: String,
    /// `--init-state`: a locking command may start a missing state.
    #[allow(dead_code)]
    init: bool,
    run: R,
    /// G2's answer, once G1 to G3 have passed.
    repo: Option<RepoInfo>,
}

/// What a state commit holds.
struct StateCommit {
    state: State,
    bytes: Vec<u8>,
    source: Option<String>,
    /// `state/config-moved`, for a state another path wrote.
    moved: Option<Diagnostic>,
}

impl<R: GitRunner> GitStore<R> {
    /// The state of `config_file` (its file name) in `config_dir`, on `remote` as written (a
    /// remote name, a URL or a path) at `<prefix>/state`, locked at `<prefix>/lock`, every git
    /// call going through `run`.
    pub fn new(
        config_dir: &Path,
        config_file: &str,
        remote: &str,
        prefix: &str,
        init: bool,
        run: R,
    ) -> Self {
        GitStore {
            dir: config_dir.to_path_buf(),
            config_file: config_file.into(),
            remote: remote.into(),
            state_ref: format!("{prefix}/state"),
            lock_ref: format!("{prefix}/lock"),
            init,
            run,
            repo: None,
        }
    }

    fn git(&self, args: &[&str]) -> Result<GitOutput> {
        self.run.run(args, None)
    }

    /// G1 to G3, once per store: git's version, the repository, the remote.
    fn repo(&mut self) -> Result<RepoInfo> {
        if let Some(repo) = &self.repo {
            return Ok(repo.clone());
        }
        check_git_version(&self.run)?;
        let repo = repo_info(&self.run, &self.config_file)?;
        check_remote(&self.run, &repo, &self.remote)?;
        self.repo = Some(repo.clone());
        Ok(repo)
    }

    /// `state/git-failed` for a read: git's `<line>`, or how `git <command>` exited when it
    /// printed none.
    fn read_failed(&self, command: &str, out: &GitOutput) -> Error {
        let mut line = git_line(&out.stderr);
        if line.is_empty() {
            line = format!("git {command} exited with code {}", out.code);
        }
        self.git_failed(&line)
    }

    fn git_failed(&self, line: &str) -> Error {
        state_error(
            "state/git-failed",
            format!("can't read the state from {}: {line}", self.remote),
            format!(
                "check that git ls-remote {} works in this directory",
                self.remote
            ),
        )
    }

    /// G4: the commits `S` and `L` point to on the remote, from the lines naming exactly them.
    fn refs(&self) -> Result<(Option<String>, Option<String>)> {
        let args = [
            "ls-remote",
            "--refs",
            &self.remote,
            &self.state_ref,
            &self.lock_ref,
        ];
        let out = self.git(&args)?;
        if out.code != 0 {
            return Err(self.read_failed("ls-remote", &out));
        }
        let (mut state, mut lock) = (None, None);
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            // ls-remote matches patterns against the end of a ref, so it can list
            // `refs/other/refs/escadre/state` too.
            let Some((oid, name)) = line.split_once('\t') else {
                continue;
            };
            let slot = match name {
                n if n == self.state_ref => &mut state,
                n if n == self.lock_ref => &mut lock,
                _ => continue,
            };
            // Every oid becomes an argument of a later call, so it must be one (DECISIONS 137 (f)).
            if !is_oid(oid) {
                return Err(self.git_failed(&format!(
                    "git ls-remote printed an unexpected object id for {name}"
                )));
            }
            *slot = Some(oid.to_string());
        }
        Ok((state, lock))
    }

    /// G5, then G6 when the commit `oid` isn't in the repository yet.
    fn fetch(&self, oid: &str) -> Result<()> {
        let here = self.git(&["cat-file", "-e", &format!("{oid}^{{commit}}")])?;
        if here.code == 0 {
            return Ok(());
        }
        let out = self.git(&[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--quiet",
            &self.remote,
            oid,
        ])?;
        if out.code != 0 {
            return Err(self.read_failed("fetch", &out));
        }
        Ok(())
    }

    /// G5 to G8 for the state commit `oid`: its trailers, checked against this file's path,
    /// then `state.json`.
    fn state_commit(&self, oid: &str, repo: &RepoInfo) -> Result<StateCommit> {
        self.fetch(oid)?;
        let commit = self.git(&["cat-file", "commit", oid])?;
        if commit.code != 0 {
            // `S` points to something else than a commit, which holds no `state.json`.
            return Err(self.no_state_json());
        }
        let trailers = trailers(&commit.stdout);
        let moved = match trailer(&trailers, "Config") {
            Some(written) => self.check_config(written, repo)?,
            None => None,
        };
        let blob = self.git(&["cat-file", "blob", &format!("{oid}:state.json")])?;
        if blob.code != 0 {
            return Err(self.no_state_json());
        }
        let fix = self.invalid_fix();
        let state = parse_state(&blob.stdout, &self.location(), &fix).map_err(at_state)?;
        Ok(StateCommit {
            state,
            bytes: blob.stdout,
            source: trailer(&trailers, "Source").map(str::to_string),
            moved,
        })
    }

    /// One state per file: a `Config` trailer naming another path is `state/other-config` when
    /// that file is in this checkout, else `state/config-moved`, a warning for reading.
    fn check_config(&self, written: &str, repo: &RepoInfo) -> Result<Option<Diagnostic>> {
        if written == format!("{}{}", repo.prefix, self.config_file) {
            return Ok(None);
        }
        let (remote, state_ref) = (&self.remote, &self.state_ref);
        // The remote wrote it: shown without control or format characters, and judged once
        // they're gone, so a hidden one can't split a token (DECISIONS 140 (a), (c)).
        let shown = sanitize_line(written);
        let secret = looks_secret(&shown);
        if in_checkout(&repo.top_level, written) {
            let file = match secret {
                true => format!("another file of this checkout {NOT_SHOWN}"),
                false => shown,
            };
            return Err(state_error(
                "state/other-config",
                format!("{state_ref} on {remote} holds the state of {file}"),
                "give this file its own state with prefix: refs/escadre/<name> under state",
            ));
        }
        let moved = match secret {
            true => format!("another file, which this checkout doesn't have {NOT_SHOWN}"),
            false => format!("{shown}, which this checkout doesn't have"),
        };
        Ok(Some(warning(
            "state/config-moved",
            format!("{state_ref} on {remote} was written for {moved}"),
            Some(
                "if you moved that file, take the state over with escadre state push before you apply",
            ),
        )))
    }

    fn invalid_fix(&self) -> String {
        format!(
            "save a good copy with escadre state push (earlier ones are in the history of {})",
            self.state_ref
        )
    }

    fn no_state_json(&self) -> Error {
        state_error(
            "state/invalid",
            format!("{} on {} has no state.json", self.state_ref, self.remote),
            self.invalid_fix(),
        )
    }

    /// G5, G6 and G8 for the lock commit `oid`: its record, `None` when it holds none.
    fn lock_record(&self, oid: &str) -> Result<Option<LockInfo>> {
        self.fetch(oid)?;
        let blob = self.git(&["cat-file", "blob", &format!("{oid}:lock.json")])?;
        Ok(match blob.code {
            0 => LockInfo::parse(&blob.stdout),
            _ => None,
        })
    }

    /// `state/in-use`: someone else holds the lock while this reads. The record comes from the
    /// remote, so it shows only what [`LockInfo`] makes safe to show.
    fn in_use(&self, lock: &LockInfo) -> Diagnostic {
        let since = lock
            .time()
            .map(|t| format!(" since {t}"))
            .unwrap_or_default();
        warning(
            "state/in-use",
            format!(
                "{} is using {}, for {}{since}, so it can change once that run finishes",
                lock.run(),
                self.location(),
                lock.holder()
            ),
            None,
        )
    }

    /// `state/locked`'s unreadable text, as a warning: reading goes on.
    fn unreadable_lock(&self) -> Diagnostic {
        let (remote, lock_ref) = (&self.remote, &self.lock_ref);
        let fix = format!("if no escadre is running, delete it with git push {remote} :{lock_ref}");
        warning(
            "state/locked",
            format!("{lock_ref} on {remote} can't be read, so Escadre treats it as in use"),
            Some(&fix),
        )
    }

    fn none(&self) -> Diagnostic {
        warning(
            "state/none",
            format!(
                "{} has no state at {} yet, so this starts from nothing",
                self.remote, self.state_ref
            ),
            Some("if this repository has applied before, find the state before you apply"),
        )
    }

    fn local_file_ignored(&self) -> Diagnostic {
        warning(
            "state/local-file-ignored",
            format!(
                "Escadre keeps the state in {} and ignores .escadre/state.json",
                self.remote
            ),
            Some(
                "delete .escadre/state.json, or bring it in with escadre state push .escadre/state.json",
            ),
        )
    }

    /// For the stubs of what locking commands need.
    fn not_yet(&self, what: &str) -> Error {
        Error::Message(format!("can't {what} {} yet", self.location()))
    }
}

impl<R: GitRunner> StateStore for GitStore<R> {
    fn location(&self) -> String {
        format!("the state on {}", self.remote)
    }

    /// G1 to G3 once, then G4 and the commits it names: the state with its bytes and `Source`,
    /// and the lock someone holds. Warnings, in this order: `state/in-use` (or an unreadable
    /// lock), `state/none`, `state/local-file-ignored`, `state/config-moved`.
    fn read(&mut self) -> Result<Snapshot> {
        let repo = self.repo()?;
        let (state_oid, lock_oid) = self.refs()?;
        let commit = state_oid
            .as_deref()
            .map(|oid| self.state_commit(oid, &repo))
            .transpose()?;
        // `Some(None)`: `L` exists but holds no record.
        let lock = lock_oid
            .as_deref()
            .map(|oid| self.lock_record(oid))
            .transpose()?;
        let mut diagnostics = Vec::new();
        match &lock {
            Some(Some(record)) => diagnostics.push(self.in_use(record)),
            Some(None) => diagnostics.push(self.unreadable_lock()),
            None => {}
        }
        if commit.is_none() {
            diagnostics.push(self.none());
        }
        // Never read: that it's there is worth a warning.
        let local = self.dir.join(".escadre/state.json");
        if local.symlink_metadata().is_ok() {
            diagnostics.push(self.local_file_ignored());
        }
        let (state, bytes, source) = match commit {
            Some(commit) => {
                diagnostics.extend(commit.moved);
                (commit.state, commit.bytes, commit.source)
            }
            None => (State::empty(), Vec::new(), None),
        };
        Ok(Snapshot {
            state,
            bytes,
            source,
            held_by: lock.flatten(),
            diagnostics,
        })
    }

    fn check_checkout(&mut self, _files: &[PathBuf]) -> Result<()> {
        Err(self.not_yet("check the checkout for"))
    }

    fn lock(&mut self, _lock: LockInfo) -> Result<Vec<Diagnostic>> {
        Err(self.not_yet("lock"))
    }

    fn check_source(&mut self, _snapshot: &Snapshot) -> Result<()> {
        Err(self.not_yet("check the source of"))
    }

    /// Nothing can hold the lock yet, so there's nothing to save under it.
    fn save(&mut self, _state: &State) -> Result<()> {
        // A bug in the caller (§5).
        Err(Error::Message("state saved without a lock".into()))
    }

    /// Nothing can hold the lock yet, so there's nothing to remove.
    fn unlock(&mut self) -> Result<Vec<Diagnostic>> {
        Ok(Vec::new())
    }

    fn force_unlock(&mut self, _id: &str) -> Result<Unlocked> {
        Err(self.not_yet("unlock"))
    }
}

/// A git-backend state warning: path `["state"]`, no agent.
fn warning(code: &str, message: String, fix: Option<&str>) -> Diagnostic {
    let warning = Diagnostic::warning(code, message).with_path(vec!["state".into()]);
    match fix {
        Some(fix) => warning.with_fix(fix),
        None => warning,
    }
}

/// `parse_state`'s diagnostics with the git backend's path.
fn at_state(error: Error) -> Error {
    match error {
        Error::Diagnostic(diagnostic) => diagnostic.with_path(vec!["state".into()]).into(),
        other => other,
    }
}

/// The trailers of the commit `cat-file commit` printed: the `Key: value` lines of its message's
/// last paragraph, values trimmed. A message of one paragraph, its subject, has none.
fn trailers(commit: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(commit);
    // Headers end at the first empty line; a header's continuation lines start with a space.
    let Some((_, message)) = text.split_once("\n\n") else {
        return Vec::new();
    };
    let lines: Vec<&str> = message.lines().collect();
    let paragraphs: Vec<&[&str]> = lines
        .split(|line| line.trim().is_empty())
        .filter(|paragraph| !paragraph.is_empty())
        .collect();
    let [_, .., last] = paragraphs.as_slice() else {
        return Vec::new();
    };
    last.iter()
        .filter_map(|line| {
            let (key, value) = line.split_once(':')?;
            let token =
                !key.is_empty() && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
            token.then(|| (key.to_string(), value.trim().to_string()))
        })
        .collect()
}

/// The first value of the trailer `key` that isn't empty.
fn trailer<'a>(trailers: &'a [(String, String)], key: &str) -> Option<&'a str> {
    trailers
        .iter()
        .find(|(k, value)| k == key && !value.is_empty())
        .map(|(_, value)| value.as_str())
}

/// Whether `path`, from the top level as a `Config` trailer gives it, is a file of this checkout.
/// Only a relative path of plain names can be.
fn in_checkout(top_level: &Path, path: &str) -> bool {
    let path = Path::new(path);
    path.components().next().is_some()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
        && top_level.join(path).is_file()
}
