//! The shared state on a git remote (M9 spec §7.4): `<prefix>/state` points to a commit holding
//! `state.json`, `<prefix>/lock` to one holding the lock record. Reading fetches the objects it
//! lacks into the repository's object store; locking, saving and unlocking are pushes whose
//! leases make each one atomic on the remote. Nothing here writes a ref, `FETCH_HEAD` or a file.
//! Before any of it, a locking command checks the checkout and the state's source commit (§7.5).

use std::path::{Component, Path, PathBuf};

use escadre_provider::kit::import::NOT_SHOWN;
use escadre_provider::{Diagnostic, Error, PathSegment, Result, Severity};

use super::{
    GitOutput, GitRunner, RepoInfo, check_git_version, check_remote, is_oid, masked_git_line,
    repo_info, shown_line, shown_unless_secret, state_error, unmasked,
};
use crate::lock::{LockInfo, force_unlocked, lock_lost, no_lock, shown_who, unlock_mismatch};
use crate::paths::normalize;
use crate::ssh::ShowLine;
use crate::state::{State, parse_state, state_json};
use crate::store::{Snapshot, StateStore, Unlocked};

/// The summary of a push whose lease no longer holds.
const STALE: &str = "[rejected] (stale info)";

/// The summaries that make a save `state/conflict`: the state isn't the one this run read.
const CONFLICTS: [&str; 3] = [
    STALE,
    "[rejected] (fetch first)",
    "[rejected] (non-fast-forward)",
];

/// The state of one config file, kept on `remote` under `prefix`.
pub struct GitStore<R: GitRunner> {
    dir: PathBuf,
    config_file: String,
    remote: String,
    state_ref: String,
    lock_ref: String,
    /// `--init-state`: a locking command may start a missing state.
    init: bool,
    /// `state push` (§7.10): the state is replaced whatever it holds and wherever it came from.
    take_over: bool,
    run: R,
    /// What a git `<line>` is masked with before it's judged and cut (`masking`).
    show: Option<ShowLine>,
    /// G2's answer, once G1 to G3 have passed.
    repo: Option<RepoInfo>,
    /// The lock this store took, until it unlocks.
    held: Option<Held>,
    /// The state commit last read or pushed: the parent and the lease of the next save.
    base: Option<String>,
    /// The bytes last read or saved: a save of the same bytes pushes nothing.
    stored: Option<Vec<u8>>,
    /// This run's first save created `S`.
    started: bool,
    /// The `Source` and `Config` trailers of the state commit last read or pushed.
    saved_from: (Option<String>, Option<String>),
    /// Who saved the state last read, as `state/ahead` names them.
    saved_by: String,
}

/// A lock this store holds.
struct Held {
    /// `escadre <command>`'s command, the first line of every save.
    command: String,
    /// The record's `who` as shown (`LockInfo::holder`): every commit's `Who`.
    who: String,
    /// The record's id: every save's `Lock`.
    id: String,
    /// The commit `L` points to while this run holds it.
    commit: String,
    /// The config file's path from the top level: every save's `Config`.
    config: String,
    /// `HEAD` when the lock was taken (G17): every save's `Source`.
    source: String,
}

/// What a git call was part of, as `state/git-failed` says it.
#[derive(Clone, Copy)]
enum Op {
    Read,
    Lock,
    Save,
}

impl Op {
    fn doing(self) -> &'static str {
        match self {
            Op::Read => "read the state from",
            Op::Lock => "lock the state on",
            Op::Save => "save the state to",
        }
    }
}

/// How a push went for the ref it pushed (§7.4 "Push results").
enum Pushed {
    /// The flag and summary (as shown) of its porcelain line.
    Line(char, String),
    /// No line for it: the transport failed, with git's `<line>`.
    Failed(String),
}

/// What a state commit holds.
struct StateCommit {
    state: State,
    bytes: Vec<u8>,
    source: Option<String>,
    /// Its `Config` trailer.
    config: Option<String>,
    /// Who saved it, as `state/ahead` names them (`saved_by`).
    saved_by: String,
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
            take_over: false,
            run,
            show: None,
            repo: None,
            held: None,
            base: None,
            stored: None,
            started: false,
            saved_from: (None, None),
            saved_by: String::new(),
        }
    }

    /// The store `state push` replaces the state through (§7.10): under the lock a missing
    /// state reads as the empty one, a state written for a file this checkout lacks or that
    /// can't be read is replaced rather than refused, and its source isn't checked. Only §7.5
    /// steps 1 and 2 check the checkout, so a shallow clone may push.
    pub fn taking_over(mut self) -> Self {
        self.take_over = true;
        self
    }

    /// Masks every git `<line>` with `show` (the CLI's masker) before the line is judged and cut,
    /// so a value across its 200th character is still masked (DECISIONS 136 (d)).
    pub fn masking(mut self, show: ShowLine) -> Self {
        self.show = Some(show);
        self
    }

    /// What a git `<line>` is masked with: `show`, or nothing.
    fn mask(&self) -> &dyn Fn(&str) -> String {
        match &self.show {
            Some(show) => &**show,
            None => &unmasked,
        }
    }

    /// A line of git's or the remote's as messages show it (`shown_line`).
    fn shown(&self, line: &str) -> String {
        shown_line(line, self.mask())
    }

    /// Git's `<line>` from what `git <command>` printed, or how it exited when it printed none.
    fn line(&self, command: &str, out: &GitOutput) -> String {
        let line = masked_git_line(&out.stderr, self.mask());
        match line.is_empty() {
            true => format!("git {command} exited with code {}", out.code),
            false => line,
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

    /// `state/git-failed` for `op`, with `line` as the reason.
    fn failed(&self, op: Op, line: &str) -> Error {
        state_error(
            "state/git-failed",
            format!("can't {} {}: {line}", op.doing(), self.remote),
            format!(
                "check that git ls-remote {} works in this directory",
                self.remote
            ),
        )
    }

    /// `failed` (lock) for a lock push that dropped and whose G4 failed too: the lock `id` may
    /// have reached the remote, so the fix says how to remove it (DECISIONS 143 (f)).
    fn maybe_landed(&self, id: &str, line: &str) -> Error {
        state_error(
            "state/git-failed",
            format!("can't {} {}: {line}", Op::Lock.doing(), self.remote),
            format!(
                "check that git ls-remote {0} works in this directory; if lock {id} reached {0}, remove it with escadre state unlock {id}",
                self.remote
            ),
        )
    }

    /// `failed` with what `git <command>` printed.
    fn exited(&self, op: Op, command: &str, out: &GitOutput) -> Error {
        self.failed(op, &self.line(command, out))
    }

    /// G4: the commits `S` and `L` point to on the remote, from the lines naming exactly them.
    fn refs(&self, op: Op) -> Result<(Option<String>, Option<String>)> {
        let args = [
            "ls-remote",
            "--refs",
            &self.remote,
            &self.state_ref,
            &self.lock_ref,
        ];
        let out = self.git(&args)?;
        if out.code != 0 {
            return Err(self.exited(op, "ls-remote", &out));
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
                return Err(self.failed(
                    op,
                    &format!("git ls-remote printed an unexpected object id for {name}"),
                ));
            }
            *slot = Some(oid.to_string());
        }
        Ok((state, lock))
    }

    /// G5: whether the commit `oid` is in the repository.
    fn here(&self, oid: &str) -> Result<bool> {
        let out = self.git(&["cat-file", "-e", &format!("{oid}^{{commit}}")])?;
        Ok(out.code == 0)
    }

    /// G6: fetches `oid` from the remote, objects only.
    fn fetch_oid(&self, oid: &str) -> Result<GitOutput> {
        self.git(&[
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--quiet",
            &self.remote,
            oid,
        ])
    }

    /// G5, then G6 when the commit `oid` isn't in the repository yet.
    fn fetch(&self, oid: &str, op: Op) -> Result<()> {
        if self.here(oid)? {
            return Ok(());
        }
        let out = self.fetch_oid(oid)?;
        if out.code != 0 {
            return Err(self.exited(op, "fetch", &out));
        }
        Ok(())
    }

    /// G18: `merge-base --is-ancestor <source> HEAD`, 0 when `source` is in `HEAD`'s history.
    fn in_history(&self, source: &str) -> Result<GitOutput> {
        self.git(&["merge-base", "--is-ancestor", source, "HEAD"])
    }

    /// `state/ahead` (an error) for a state last saved from `source`, an oid, by whoever the
    /// state commit last read names.
    fn ahead(&self, source: &str) -> Diagnostic {
        let short = &source[..7];
        Diagnostic::error(
            "state/ahead",
            format!(
                "{} was last saved from commit {short} ({}), which isn't in this checkout's history",
                self.location(),
                self.saved_by
            ),
        )
        .with_fix(format!(
            "pull or merge {short} first, then rerun; if it will never land, take the state over with escadre state push"
        ))
        .with_path(state_path())
    }

    /// §7.5 step 4 as reading commands run it: only when `source` is an oid (DECISIONS 139)
    /// naming a commit already here in a full clone, so nothing is fetched to find out, and only
    /// to warn.
    fn ahead_here(&self, source: Option<&str>, repo: &RepoInfo) -> Result<Option<Diagnostic>> {
        let Some(source) = source.filter(|source| is_oid(source)) else {
            return Ok(None);
        };
        if repo.shallow || !self.here(source)? {
            return Ok(None);
        }
        // Any other exit can't tell, and a reading command goes on.
        let ahead = self.in_history(source)?.code == 1;
        Ok(ahead.then(|| as_warning(self.ahead(source))))
    }

    /// §7.5 step 1: every file is inside the repository (`state/outside-repo`), G15 lists none
    /// of them, and G19 finds each in the checkout's own index (`state/dirty`). `files` are relative to
    /// the config dir. git never follows a symlink, so a file is also judged by its real path
    /// and by each link on its way (DECISIONS 145 (a)), a link to another link is refused, and
    /// a path the index doesn't hold, as one in a nested repository, isn't committed
    /// (DECISIONS 146).
    fn check_committed(&self, files: &[PathBuf], repo: &RepoInfo) -> Result<()> {
        let mut specs = Vec::new();
        // For each file, the paths from the top level G15 is asked about and may print, and the
        // paths it reads, which G19 must find.
        let mut tops = Vec::new();
        let mut reads = Vec::new();
        for file in files {
            let Some(top) = from_top(&repo.prefix, file) else {
                return Err(outside_repo(file));
            };
            let Some(spec) = file.to_str() else {
                // A name git can't be handed can't be checked, so it's refused.
                return Err(dirty(&shown_file(file), 0));
            };
            specs.push(format!(":(literal){spec}"));
            let (mut read, real) = match resolve(&repo.top_level, &top) {
                Resolved::Outside => return Err(outside_repo(file)),
                Resolved::Chain => return Err(chained(file)),
                Resolved::NotUtf8 => return Err(dirty(&shown_file(file), 0)),
                Resolved::Inside { link, real } => (Vec::from_iter(link), real),
            };
            // A file that can't be resolved, as when it's missing, is judged by its path.
            read.push(real.unwrap_or_else(|| top.clone()));
            // A missing file behind a link to it is that link.
            read.dedup();
            let mut paths: Vec<String> =
                read.iter().filter(|path| **path != top).cloned().collect();
            specs.extend(paths.iter().map(|path| format!(":(top,literal){path}")));
            paths.insert(0, top);
            tops.push(paths);
            reads.push(read);
        }
        let mut args = vec![
            "status",
            "--porcelain=v1",
            "-z",
            "--untracked-files=all",
            "--ignored=matching",
            "--",
        ];
        args.extend(specs.iter().map(String::as_str));
        let out = self.git(&args)?;
        if out.code != 0 {
            return Err(self.exited(Op::Lock, "status", &out));
        }
        let entries = status_paths(&out.stdout);
        let tracked: Vec<String> = reads
            .iter()
            .flatten()
            .map(|path| format!(":(top,literal){path}"))
            .collect();
        let mut args = vec![
            "ls-files",
            "-z",
            "-v",
            "--full-name",
            "--error-unmatch",
            "--",
        ];
        args.extend(tracked.iter().map(String::as_str));
        let out = self.git(&args)?;
        // 1: a path the index doesn't hold, which stdout then leaves out.
        if !matches!(out.code, 0 | 1) {
            return Err(self.exited(Op::Lock, "ls-files", &out));
        }
        // `<tag> <path>`, from the top level. A lowercase tag (assume-unchanged) or `S`
        // (skip-worktree) is an entry git trusts without looking at the file (DECISIONS 147 (d)).
        let listed: Vec<_> = out
            .stdout
            .split(|b| *b == 0)
            .filter(|entry| !entry.is_empty())
            .map(|entry| {
                let trusted = entry[0].is_ascii_lowercase() || entry[0] == b'S';
                let path = String::from_utf8_lossy(entry.get(2..).unwrap_or_default());
                (path, trusted)
            })
            .collect();
        let untracked = |read: &[String]| {
            read.iter().any(|path| {
                listed
                    .iter()
                    .find(|(listed, _)| listed == path)
                    .is_none_or(|(_, trusted)| *trusted)
            })
        };
        // Named as escadre.yaml writes them, in config order; an entry no file explains (where a
        // rename came from) still counts, as git printed it.
        let explains = |entry: &str, paths: &[String]| paths.iter().any(|p| covers(entry, p));
        let mut names: Vec<String> = files
            .iter()
            .zip(tops.iter().zip(&reads))
            .filter(|(_, (paths, read))| {
                entries.iter().any(|entry| explains(entry, paths)) || untracked(read)
            })
            .map(|(file, _)| shown_file(file))
            .collect();
        names.extend(
            entries
                .iter()
                .filter(|entry| !tops.iter().any(|paths| explains(entry, paths)))
                .map(|entry| shown_name(entry)),
        );
        match names.first() {
            Some(first) => Err(dirty(first, names.len() - 1)),
            None if out.code == 1 => Err(self.exited(Op::Lock, "ls-files", &out)),
            None => Ok(()),
        }
    }

    /// G5 to G8 for the state commit `oid`: its trailers, checked against this file's path,
    /// then `state.json`. `locked`: read under this run's lock.
    fn state_commit(&self, oid: &str, repo: &RepoInfo, locked: bool) -> Result<StateCommit> {
        self.fetch(oid, Op::Read)?;
        let commit = self.git(&["cat-file", "commit", oid])?;
        if commit.code != 0 {
            // `S` points to something else than a commit, which holds no `state.json`.
            return Err(self.no_state_json());
        }
        let trailers = trailers(&commit.stdout);
        let saved_by = saved_by(trailer(&trailers, "Who"), &subject(&commit.stdout));
        let moved = match trailer(&trailers, "Config") {
            Some(written) => self.check_config(written, repo, locked)?,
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
            config: trailer(&trailers, "Config").map(str::to_string),
            saved_by,
            moved,
        })
    }

    /// One state per file: a `Config` trailer naming another path is `state/other-config` when
    /// that file is in this checkout, else `state/config-moved`: a warning for reading, an error
    /// under the lock.
    fn check_config(
        &self,
        written: &str,
        repo: &RepoInfo,
        locked: bool,
    ) -> Result<Option<Diagnostic>> {
        if written == format!("{}{}", repo.prefix, self.config_file) {
            return Ok(None);
        }
        let (remote, state_ref) = (&self.remote, &self.state_ref);
        // The remote wrote it: shown without control or format characters, and judged once
        // they're gone, so a hidden one can't split a token (DECISIONS 140 (a), (c)).
        let shown = shown_unless_secret(written);
        if in_checkout(&repo.top_level, written) {
            let file = match shown {
                None => format!("another file of this checkout {NOT_SHOWN}"),
                Some(shown) => shown,
            };
            return Err(state_error(
                "state/other-config",
                format!("{state_ref} on {remote} holds the state of {file}"),
                "give this file its own state with prefix: refs/escadre/<name> under state",
            ));
        }
        if locked && self.take_over {
            // `state push` from the moved file records its new path.
            return Ok(None);
        }
        let moved = match shown {
            None => format!("another file, which this checkout doesn't have {NOT_SHOWN}"),
            Some(shown) => format!("{shown}, which this checkout doesn't have"),
        };
        let message = format!("{state_ref} on {remote} was written for {moved}");
        if locked {
            return Err(state_error(
                "state/config-moved",
                message,
                format!(
                    "take the state over with escadre state push if you moved {}, else give this file its own prefix",
                    self.config_file
                ),
            ));
        }
        Ok(Some(warning(
            "state/config-moved",
            message,
            Some(
                "if you moved that file, take the state over with escadre state push before you apply",
            ),
        )))
    }

    /// The state commit `oid`, whose `state.json` is missing or isn't state, as `state push`
    /// replaces it: the empty state, with the bytes it held.
    fn unreadable_commit(&self, oid: &str) -> Result<StateCommit> {
        let blob = self.git(&["cat-file", "blob", &format!("{oid}:state.json")])?;
        let commit = self.git(&["cat-file", "commit", oid])?;
        let trailers = trailers(&commit.stdout);
        Ok(StateCommit {
            state: State::empty(),
            bytes: if blob.code == 0 {
                blob.stdout
            } else {
                Vec::new()
            },
            source: trailer(&trailers, "Source").map(str::to_string),
            config: trailer(&trailers, "Config").map(str::to_string),
            saved_by: String::new(),
            moved: None,
        })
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
    fn lock_record(&self, oid: &str, op: Op) -> Result<Option<LockInfo>> {
        self.fetch(oid, op)?;
        let blob = self.git(&["cat-file", "blob", &format!("{oid}:lock.json")])?;
        Ok(match blob.code {
            0 => LockInfo::parse(&blob.stdout),
            _ => None,
        })
    }

    fn using(&self, lock: &LockInfo) -> String {
        using(lock, &self.location())
    }

    /// `state/in-use`: someone else holds the lock while this reads.
    fn in_use(&self, lock: &LockInfo) -> Diagnostic {
        let message = format!(
            "{}, so it can change once that run finishes",
            self.using(lock)
        );
        warning("state/in-use", message, None)
    }

    /// `state/locked`: someone else holds the lock this run wants. A record without a lock id
    /// can't be named by `--force-unlock`.
    fn locked(&self, lock: &LockInfo) -> Error {
        let using = self.using(lock);
        match lock.lock_id() {
            Some(id) => state_error(
                "state/locked",
                format!("{using} (lock {id})"),
                format!(
                    "wait for it to finish, or if that run was interrupted, rerun with --force-unlock {id}"
                ),
            ),
            None => state_error("state/locked", using, self.delete_by_hand()),
        }
    }

    fn delete_by_hand(&self) -> String {
        delete_by_hand(&self.remote, &self.lock_ref)
    }

    /// `state/locked` for a lock that holds no record: an error, which a read turns into a
    /// warning.
    fn unreadable_lock(&self) -> Diagnostic {
        let (remote, lock_ref) = (&self.remote, &self.lock_ref);
        Diagnostic::error(
            "state/locked",
            format!("{lock_ref} on {remote} can't be read, so Escadre treats it as in use"),
        )
        .with_fix(self.delete_by_hand())
        .with_path(state_path())
    }

    /// `state/locked` for the lock commit `oid` someone else pushed, read with G5, G6 and G8.
    fn held_elsewhere(&self, oid: &str) -> Error {
        match self.lock_record(oid, Op::Lock) {
            Ok(Some(lock)) => self.locked(&lock),
            Ok(None) => self.unreadable_lock().into(),
            Err(error) => error,
        }
    }

    /// `state/none` for a locking command: it never starts from nothing by itself (§7.6).
    fn no_state(&self) -> Error {
        state_error(
            "state/none",
            format!("{} has no state at {}", self.remote, self.state_ref),
            "for your first apply with shared state, rerun with --init-state; to bring .escadre/state.json, run escadre state push .escadre/state.json",
        )
    }

    fn state_exists(&self) -> Error {
        state_error(
            "state/exists",
            format!(
                "--init-state starts a new state, but {} already has one at {}",
                self.remote, self.state_ref
            ),
            "rerun without --init-state",
        )
    }

    fn conflict(&self) -> Error {
        state_error(
            "state/conflict",
            format!("{} changed while this run held the lock", self.location()),
            "someone removed the lock with --force-unlock: run escadre plan, then apply again",
        )
    }

    fn unlock_failed(&self, id: &str, line: &str) -> Error {
        state_error(
            "state/unlock-failed",
            format!("can't remove lock {id}: {line}"),
            format!(
                "remove it with escadre state unlock {id} once {} accepts it",
                self.remote
            ),
        )
    }

    fn mismatch(&self, lock: &LockInfo, id: &str) -> Error {
        unlock_mismatch(lock, id, &self.delete_by_hand())
            .with_path(state_path())
            .into()
    }

    /// A call that prints one object id (G9 to G11, G17): that oid, checked before it becomes an
    /// argument (DECISIONS 139), or `state/git-failed` for `op`.
    fn object(&self, op: Op, args: &[&str], input: Option<&[u8]>) -> Result<String> {
        let command = args.first().copied().unwrap_or_default();
        let out = self.run.run(args, input)?;
        if out.code != 0 {
            return Err(self.exited(op, command, &out));
        }
        let oid = String::from_utf8_lossy(&out.stdout).trim_end().to_string();
        if !is_oid(&oid) {
            let line = format!("git {command} printed an unexpected object id");
            return Err(self.failed(op, &line));
        }
        Ok(oid)
    }

    /// G9 to G11: a commit whose tree holds `file` (mode `100644`) with `content`, on `parent`.
    fn write_commit(
        &self,
        op: Op,
        file: &str,
        content: &[u8],
        parent: Option<&str>,
        message: &str,
    ) -> Result<String> {
        let blob = self.object(op, &["hash-object", "-w", "--stdin"], Some(content))?;
        let entry = format!("100644 blob {blob}\t{file}\n");
        let tree = self.object(op, &["mktree"], Some(entry.as_bytes()))?;
        let mut args = vec!["commit-tree", tree.as_str()];
        if let Some(parent) = parent {
            args.extend(["-p", parent]);
        }
        args.extend(["-F", "-"]);
        self.object(op, &args, Some(message.as_bytes()))
    }

    /// `push --porcelain --force-with-lease=<lease> <remote> <refspec>`, read for `target`.
    fn push(&self, lease: &str, refspec: &str, target: &str) -> Result<Pushed> {
        let lease = format!("--force-with-lease={lease}");
        let out = self.git(&["push", "--porcelain", &lease, &self.remote, refspec])?;
        Ok(match porcelain(&out.stdout, target) {
            Some((flag, summary)) => Pushed::Line(flag, self.shown(&summary)),
            None => Pushed::Failed(self.line("push", &out)),
        })
    }

    /// G12 for the lock commit `commit` of the lock `id`, as §7.4's table reads its result.
    fn push_lock(&self, commit: &str, id: &str) -> Result<()> {
        let lease = format!("{}:", self.lock_ref);
        let refspec = format!("{commit}:{}", self.lock_ref);
        let mut retried = false;
        loop {
            match self.push(&lease, &refspec, &self.lock_ref)? {
                Pushed::Line('*' | '=', _) => return Ok(()),
                Pushed::Line('!', summary) => match self.refs(Op::Lock)?.1 {
                    Some(oid) if oid == commit => return Ok(()),
                    Some(oid) => return Err(self.held_elsewhere(&oid)),
                    // Refused while no lock is there: once more, then the refusal stands.
                    None if retried => return Err(self.failed(Op::Lock, &summary)),
                    None => retried = true,
                },
                Pushed::Line(_, summary) => return Err(self.failed(Op::Lock, &summary)),
                // The push may have landed before the connection dropped.
                Pushed::Failed(line) => {
                    return match self.refs(Op::Lock) {
                        Ok((_, Some(oid))) if oid == commit => Ok(()),
                        Ok(_) => Err(self.failed(Op::Lock, &line)),
                        // Unchecked: the lock may be on the remote with no run to remove it.
                        Err(_) => Err(self.maybe_landed(id, &line)),
                    };
                }
            }
        }
    }

    /// G14: deletes `L` if it still points to `oid`, the lock `id`. `false` when it no longer
    /// does (`[rejected] (stale info)`).
    fn delete_lock(&self, oid: &str, id: &str) -> Result<bool> {
        let lease = format!("{}:{oid}", self.lock_ref);
        let refspec = format!(":{}", self.lock_ref);
        match self.push(&lease, &refspec, &self.lock_ref)? {
            Pushed::Line('-', _) => Ok(true),
            Pushed::Line('!', summary) if summary == STALE => Ok(false),
            Pushed::Line(_, line) | Pushed::Failed(line) => Err(self.unlock_failed(id, &line)),
        }
    }

    /// G4, then G5, G6 and G8 for `L`: its commit and record when the record's id is `id`.
    /// `None`: there's no lock. Err: `state/locked` (unreadable), `state/unlock-mismatch`.
    fn named_lock(&self, id: &str) -> Result<Option<(String, LockInfo)>> {
        let Some(oid) = self.refs(Op::Read)?.1 else {
            return Ok(None);
        };
        let Some(lock) = self.lock_record(&oid, Op::Read)? else {
            return Err(self.unreadable_lock().into());
        };
        if lock.lock_id() != Some(id) {
            return Err(self.mismatch(&lock, id));
        }
        Ok(Some((oid, lock)))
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

    fn no_source(&self) -> Error {
        state_error(
            "state/no-source",
            format!(
                "{} doesn't say which commit it was saved from",
                self.location()
            ),
            "take it over with escadre state push from a checkout of main",
        )
    }

    /// `state/unknown-source` for `source`, an oid.
    fn unknown_source(&self, source: &str) -> Error {
        state_error(
            "state/unknown-source",
            format!(
                "{} was last saved from commit {}, which {} doesn't have",
                self.location(),
                &source[..7],
                self.remote
            ),
            "push that commit, or take the state over with escadre state push",
        )
    }
}

impl<R: GitRunner> StateStore for GitStore<R> {
    fn location(&self) -> String {
        format!("the state on {}", self.remote)
    }

    /// G1 to G3 once, then G4 and the commits it names: the state with its bytes and `Source`,
    /// and the lock someone holds, then G5 and G18 for a source commit that's here. Warnings, in
    /// this order: `state/in-use` (or an unreadable lock), `state/none`,
    /// `state/local-file-ignored`, `state/config-moved`, `state/ahead`.
    ///
    /// Unlocked, a missing state is the `state/none` warning unless `init`. Under this run's
    /// lock, `L` must still be its commit (`state/lock-lost`), a missing state is `state/none`
    /// unless `init`, `init` with a state is `state/exists`, and a state written
    /// for a file this checkout lacks is `state/config-moved`, all errors.
    fn read(&mut self) -> Result<Snapshot> {
        let repo = self.repo()?;
        let (state_oid, lock_oid) = self.refs(Op::Read)?;
        let locked = self.held.is_some();
        if let Some(held) = &self.held {
            if lock_oid.as_deref() != Some(held.commit.as_str()) {
                return Err(lock_lost_under(&held.id, lock_oid.is_none()));
            }
            match (&state_oid, self.init) {
                (None, false) if !self.take_over => return Err(self.no_state()),
                (Some(_), true) => return Err(self.state_exists()),
                _ => {}
            }
        }
        let commit = state_oid
            .as_deref()
            .map(|oid| self.state_commit(oid, &repo, locked))
            .transpose();
        let commit = match commit {
            Err(Error::Diagnostic(d)) if self.take_over && d.code == "state/invalid" => {
                let oid = state_oid.as_deref().unwrap_or_default();
                Some(self.unreadable_commit(oid)?)
            }
            other => other?,
        };
        // `Some(None)`: `L` exists but holds no record. This run's own lock is no one else's.
        let lock = match locked {
            true => None,
            false => lock_oid
                .as_deref()
                .map(|oid| self.lock_record(oid, Op::Read))
                .transpose()?,
        };
        let mut diagnostics = Vec::new();
        match &lock {
            Some(Some(record)) => diagnostics.push(self.in_use(record)),
            Some(None) => diagnostics.push(as_warning(self.unreadable_lock())),
            None => {}
        }
        // A run that starts the state (`--init-state`) expects none: `import --yes` reads before
        // it locks (M9 spec §7.1).
        if commit.is_none() && !locked && !self.init {
            diagnostics.push(self.none());
        }
        // Never read: that it's there is worth a warning, but not to `state push`, which is how
        // it's brought in.
        let local = self.dir.join(".escadre/state.json");
        if !self.take_over && local.symlink_metadata().is_ok() {
            diagnostics.push(self.local_file_ignored());
        }
        let (state, bytes, source) = match commit {
            Some(commit) => {
                diagnostics.extend(commit.moved);
                self.saved_by = commit.saved_by;
                self.saved_from = (commit.source.clone(), commit.config);
                (commit.state, commit.bytes, commit.source)
            }
            None => {
                self.saved_from = (None, None);
                (State::empty(), Vec::new(), None)
            }
        };
        // Under the lock, `check_source` refuses instead.
        if !locked {
            diagnostics.extend(self.ahead_here(source.as_deref(), &repo)?);
        }
        self.base = state_oid;
        self.stored = Some(bytes.clone());
        Ok(Snapshot {
            state,
            bytes,
            source,
            held_by: lock.flatten(),
            diagnostics,
        })
    }

    /// §7.5 steps 1 to 3, in order: every file of `files` (relative to the config dir) is
    /// inside the repository and committed (G15), `HEAD` is on a branch (G16), and the clone
    /// isn't shallow (G2).
    fn check_checkout(&mut self, files: &[PathBuf]) -> Result<()> {
        let repo = self.repo()?;
        self.check_committed(files, &repo)?;
        let head = self.git(&["symbolic-ref", "-q", "HEAD"])?;
        match head.code {
            0 => {}
            1 => {
                return Err(state_error(
                    "state/detached",
                    "HEAD is detached, so this checkout isn't on a branch",
                    "switch to the branch you apply from, for example git switch main",
                ));
            }
            _ => return Err(self.exited(Op::Lock, "symbolic-ref", &head)),
        }
        if repo.shallow && !self.take_over {
            return Err(state_error(
                "state/shallow",
                "this checkout is shallow, so Escadre can't check which commits the state came from",
                "fetch the full history with git fetch --unshallow (actions/checkout: fetch-depth: 0)",
            ));
        }
        Ok(())
    }

    /// G17 for `Source`, G9 to G11 for a parentless commit holding `lock.json` (`lock`'s record),
    /// then G12. The read under the lock is the next `read`. `who` reaches the remote, in the trailer
    /// and in `lock.json`, only as `LockInfo::holder` shows it (DECISIONS 129 R7, 134, 143 (c)), so
    /// it can't add a trailer.
    fn lock(&mut self, lock: LockInfo) -> Result<Vec<Diagnostic>> {
        let Some(id) = lock.lock_id().map(str::to_string) else {
            // A bug in the caller: only a record with a lock id can be named to remove it.
            return Err(Error::Message("a lock record needs an id".into()));
        };
        let repo = self.repo()?;
        // G17 before the lock commit, so a checkout without a commit pushes nothing.
        let head = ["rev-parse", "--verify", "HEAD^{commit}"];
        let source = self.object(Op::Lock, &head, None)?;
        let who = lock.holder();
        let message = format!("escadre lock {id}\n\nWho: {who}\n");
        // `lock.json` shows `who` as the trailer does (DECISIONS 143 (c)).
        let lock = LockInfo {
            who: lock.who.as_ref().map(|_| who.clone()),
            ..lock
        };
        let json = lock.to_json();
        let commit = self.write_commit(Op::Lock, "lock.json", json.as_bytes(), None, &message)?;
        self.push_lock(&commit, &id)?;
        self.held = Some(Held {
            command: lock.command,
            who,
            id,
            commit,
            config: format!("{}{}", repo.prefix, self.config_file),
            source,
        });
        Ok(Vec::new())
    }

    /// §7.5 step 4, under the lock after the read: the state's `Source` is a commit in `HEAD`'s
    /// history, fetched by oid (G5, G6) when it isn't here, then G18. A check that can't
    /// conclude refuses. A `Source` that isn't an oid counts as none and never reaches git
    /// (DECISIONS 139).
    fn check_source(&mut self, snapshot: &Snapshot) -> Result<()> {
        // `state push` is how a state is taken over (§7.10).
        if snapshot.bytes.is_empty() || self.take_over {
            // No state yet (§7.6): nothing to check.
            return Ok(());
        }
        let Some(source) = snapshot.source.as_deref().filter(|source| is_oid(source)) else {
            return Err(self.no_source());
        };
        self.repo()?;
        if !self.here(source)? && self.fetch_oid(source)?.code != 0 {
            return Err(self.unknown_source(source));
        }
        let out = self.in_history(source)?;
        match out.code {
            0 => Ok(()),
            1 => Err(self.ahead(source).into()),
            _ => Err(self.exited(Op::Read, "merge-base", &out)),
        }
    }

    /// G9 to G11 for a commit holding `state.json` on the last state commit read or pushed,
    /// with §7.4's message, then G13. Nothing runs when the bytes are the last ones read or
    /// saved.
    fn save(&mut self, state: &State) -> Result<()> {
        let Some(held) = &self.held else {
            // A bug in the caller (§5).
            return Err(Error::Message("state saved without a lock".into()));
        };
        let json = state_json(state)?;
        // `state push` takes over a state another checkout or file saved even when it holds the
        // same bytes, so its `Source` and `Config` become this run's (§7.10).
        let from = (Some(held.source.clone()), Some(held.config.clone()));
        let ours = !self.take_over || self.saved_from == from;
        if self.stored.as_deref() == Some(json.as_bytes()) && ours {
            return Ok(());
        }
        let message = format!(
            "escadre {}\n\nWho: {}\nLock: {}\nConfig: {}\nSource: {}\n",
            held.command, held.who, held.id, held.config, held.source
        );
        let base = self.base.as_deref();
        let commit = self.write_commit(Op::Save, "state.json", json.as_bytes(), base, &message)?;
        let lease = format!("{}:{}", self.state_ref, base.unwrap_or_default());
        let refspec = format!("{commit}:{}", self.state_ref);
        match self.push(&lease, &refspec, &self.state_ref)? {
            Pushed::Line(' ' | '+' | '*' | '=', _) => {}
            Pushed::Line('!', summary) if CONFLICTS.contains(&summary.as_str()) => {
                return Err(self.conflict());
            }
            Pushed::Line(_, line) | Pushed::Failed(line) => {
                return Err(self.failed(Op::Save, &line));
            }
        }
        self.started |= self.base.is_none();
        self.saved_from = from;
        self.base = Some(commit);
        self.stored = Some(json.into_bytes());
        Ok(())
    }

    /// G14's push for `S` with a lease on the commit this run pushed last, when its first save
    /// created `S`.
    fn remove_started(&mut self) -> std::result::Result<(), Box<Diagnostic>> {
        let (true, Some(base)) = (self.started, self.base.as_deref()) else {
            return Ok(());
        };
        let lease = format!("{}:{base}", self.state_ref);
        let refspec = format!(":{}", self.state_ref);
        if let Ok(Pushed::Line('-', _)) = self.push(&lease, &refspec, &self.state_ref) {
            self.started = false;
            self.base = None;
            self.stored = None;
            return Ok(());
        }
        let (remote, state_ref) = (&self.remote, &self.state_ref);
        Err(Box::new(warning(
            "import/left-behind",
            format!(
                "import couldn't remove the state it started at {state_ref} on {remote}, so an empty state stayed there"
            ),
            Some(&format!(
                "delete it with git push {remote} :{state_ref}, then rerun with --init-state; or replace it with escadre state push"
            )),
        )))
    }

    /// G14 with this run's lock commit; the store forgets its lock either way. Without a lock,
    /// nothing to do.
    fn unlock(&mut self) -> Result<Vec<Diagnostic>> {
        let Some(held) = self.held.take() else {
            return Ok(Vec::new());
        };
        Ok(match self.delete_lock(&held.commit, &held.id)? {
            true => Vec::new(),
            false => vec![lock_lost(&held.id).with_path(state_path())],
        })
    }

    /// G1 to G4, the lock's record (G5, G6, G8), then G14 with the commit read when its id is
    /// `id`. A lock that changed in between is read again.
    fn force_unlock(&mut self, id: &str) -> Result<Unlocked> {
        self.repo()?;
        let none = || Unlocked {
            diagnostic: no_lock().with_path(state_path()),
            lock: None,
        };
        let Some((oid, lock)) = self.named_lock(id)? else {
            return Ok(none());
        };
        if self.delete_lock(&oid, id)? {
            return Ok(Unlocked {
                diagnostic: force_unlocked(&lock).with_path(state_path()),
                lock: Some(lock),
            });
        }
        match self.named_lock(id)? {
            None => Ok(none()),
            Some((_, lock)) => Err(self.mismatch(&lock, id)),
        }
    }
}

/// `state/lock-lost` under the lock: `L` isn't this run's commit any more, because it was
/// `removed` or replaced (DECISIONS 143 (g)).
fn lock_lost_under(id: &str, removed: bool) -> Error {
    let how = match removed {
        true => "removed",
        false => "replaced",
    };
    state_error(
        "state/lock-lost",
        format!("this run's lock ({id}) was {how} while it ran"),
        "run escadre plan to check the state, then apply again",
    )
}

/// The flag and summary of the porcelain line `<flag>\t<from>:<to>\t<summary>` whose `<to>` is
/// `target`. The summary can carry the remote's words: it's for `GitStore::shown` to show.
fn porcelain(stdout: &[u8], target: &str) -> Option<(char, String)> {
    String::from_utf8_lossy(stdout).lines().find_map(|line| {
        let mut fields = line.splitn(3, '\t');
        let flag = fields.next()?.chars().next()?;
        let (_, to) = fields.next()?.split_once(':')?;
        let summary = fields.next()?;
        (to == target).then(|| (flag, summary.to_string()))
    })
}

/// `escadre apply is using the state on origin, for alice@laptop since 2026-11-10 14:03 UTC`.
/// The record comes from the remote, so it shows only what [`LockInfo`] makes safe to show,
/// with §4.2's fallbacks for what it lacks.
fn using(lock: &LockInfo, location: &str) -> String {
    let since = lock
        .time()
        .map(|t| format!(" since {t}"))
        .unwrap_or_default();
    format!(
        "{} is using {location}, for {}{since}",
        lock.run(),
        lock.holder()
    )
}

/// How to remove the lock `lock_ref` on `remote` when no id names it.
fn delete_by_hand(remote: &str, lock_ref: &str) -> String {
    format!("if no escadre is running, delete it with git push {remote} :{lock_ref}")
}

/// `doctor`'s `state/locked` for `lock`, held on `remote` at `lock_ref` (M9 spec §4.2, §7.9): the
/// git wording, with a fix that removes the lock by its id, since `doctor` never takes it.
pub fn doctor_locked(lock: &LockInfo, remote: &str, lock_ref: &str) -> Diagnostic {
    let using = using(lock, &format!("the state on {remote}"));
    let (message, fix) = match lock.lock_id() {
        Some(id) => (
            format!("{using} (lock {id})"),
            format!(
                "wait for it to finish, or if that run was interrupted, remove it with escadre state unlock {id}"
            ),
        ),
        None => (using, delete_by_hand(remote, lock_ref)),
    };
    Diagnostic::error("state/locked", message)
        .with_fix(fix)
        .with_path(state_path())
}

/// Where the CLI locates git-backend state diagnostics.
fn state_path() -> Vec<PathSegment> {
    vec!["state".into()]
}

/// `diagnostic` as a warning, for a reading command that goes on.
fn as_warning(diagnostic: Diagnostic) -> Diagnostic {
    Diagnostic {
        severity: Severity::Warning,
        ..diagnostic
    }
}

/// A git-backend state warning: path `["state"]`, no agent.
fn warning(code: &str, message: String, fix: Option<&str>) -> Diagnostic {
    let warning = Diagnostic::warning(code, message).with_path(state_path());
    match fix {
        Some(fix) => warning.with_fix(fix),
        None => warning,
    }
}

/// `parse_state`'s diagnostics with the git backend's path.
fn at_state(error: Error) -> Error {
    match error {
        Error::Diagnostic(diagnostic) => diagnostic.with_path(state_path()).into(),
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

/// The first line of the message of the commit `cat-file commit` printed.
fn subject(commit: &[u8]) -> String {
    let text = String::from_utf8_lossy(commit);
    let Some((_, message)) = text.split_once("\n\n") else {
        return String::new();
    };
    message.lines().next().unwrap_or_default().to_string()
}

/// Who saved a state commit, from its `Who` trailer and its first line (`subject`), as
/// `state/ahead` names them: `alice@laptop, escadre apply`. The remote wrote both, so `who` is
/// shown as a lock's holder is (`an unknown user` when missing or secret-looking), and the line
/// is sanitized, then left out when it's empty or looks like a secret.
fn saved_by(who: Option<&str>, subject: &str) -> String {
    let who = shown_who(who);
    match shown_unless_secret(subject) {
        Some(subject) if !subject.trim().is_empty() => format!("{who}, {}", subject.trim()),
        _ => who,
    }
}

/// `file`, relative to the config dir whose path from the top level is `prefix`, as a path
/// from the top level. `None` when it's outside the repository: it leads out of the top level,
/// or it's written from `/` or `~/`.
fn from_top(prefix: &str, file: &Path) -> Option<String> {
    if file.is_absolute() || file.starts_with("~") {
        return None;
    }
    let top = normalize(&Path::new(prefix).join(file));
    match top.components().next() {
        Some(Component::Normal(_)) => Some(top.to_string_lossy().into_owned()),
        _ => None,
    }
}

/// Where a config file leads once each link on its way is followed (`resolve`).
enum Resolved {
    /// Outside the top level, or into its `.git`: no commit holds it.
    Outside,
    /// Through a link whose target is itself a link.
    Chain,
    /// A link or the real path isn't UTF-8, so git can't be handed it.
    NotUtf8,
    /// The link on its way, if any, and its real path, from the top level; `real` is `None` when it
    /// can't be resolved, as when it's missing.
    Inside {
        link: Option<String>,
        real: Option<String>,
    },
}

/// The file at `top`, a path from the top level, resolved one name at a time. The first symlink
/// met is noted (git lists a changed link by its own path and never past it) and followed; a
/// second one, in or out of the top level and on any part of the path, is a chain, since no
/// commit may decide where it points (DECISIONS 147 (a)).
fn resolve(top_level: &Path, top: &str) -> Resolved {
    let root = top_level
        .canonicalize()
        .unwrap_or_else(|_| top_level.to_path_buf());
    let mut real = root.clone();
    // The names still to walk, last first.
    let parts = |path: &Path| {
        let parts: Vec<_> = path
            .components()
            .map(|part| PathBuf::from(part.as_os_str()))
            .collect();
        parts.into_iter().rev()
    };
    let mut rest: Vec<PathBuf> = parts(Path::new(top)).collect();
    let mut first = None;
    let unresolved = |link| Resolved::Inside { link, real: None };
    while let Some(part) = rest.pop() {
        match part.components().next() {
            Some(Component::RootDir) => real = PathBuf::from("/"),
            Some(Component::ParentDir) => {
                real.pop();
            }
            Some(Component::Normal(name)) => {
                let next = real.join(name);
                let Ok(meta) = std::fs::symlink_metadata(&next) else {
                    return unresolved(first);
                };
                if !meta.is_symlink() {
                    real = next;
                    continue;
                }
                if first.is_some() {
                    return Resolved::Chain;
                }
                // The first link is on `top` itself, so in the top level.
                let Some(link) = next.strip_prefix(&root).unwrap_or(&next).to_str() else {
                    return Resolved::NotUtf8;
                };
                first = Some(link.to_string());
                let Ok(target) = std::fs::read_link(&next) else {
                    return unresolved(first);
                };
                rest.extend(parts(&target));
            }
            _ => {}
        }
    }
    // Named as the filesystem does, as `.git` for `.GIT` on a case-insensitive one.
    let Ok(real) = real.canonicalize() else {
        return unresolved(first);
    };
    match real.strip_prefix(&root) {
        Ok(path)
            if path
                .components()
                .next()
                .is_some_and(|c| c.as_os_str() != ".git") =>
        {
            match path.to_str() {
                Some(path) => Resolved::Inside {
                    link: first,
                    real: Some(path.to_string()),
                },
                None => Resolved::NotUtf8,
            }
        }
        _ => Resolved::Outside,
    }
}

/// The paths of G15's `-z` entries, `XY <path>`; a rename or copy, staged or not, also names
/// where it came from.
fn status_paths(stdout: &[u8]) -> Vec<String> {
    let mut fields = stdout.split(|b| *b == 0).filter(|field| !field.is_empty());
    let mut paths = Vec::new();
    while let Some(entry) = fields.next() {
        let path = entry.get(3..).unwrap_or_default();
        paths.push(String::from_utf8_lossy(path).into_owned());
        // In either column: a rename git sees in the working tree is ` R`.
        if entry.iter().take(2).any(|b| matches!(b, b'R' | b'C')) {
            paths.extend(
                fields
                    .next()
                    .map(|from| String::from_utf8_lossy(from).into_owned()),
            );
        }
    }
    paths
}

/// Whether G15's entry is the file `top`, or an ignored directory (`skills/new/`) holding it.
fn covers(entry: &str, top: &str) -> bool {
    entry == top || (entry.ends_with('/') && top.starts_with(entry))
}

/// A config file's path as messages name it (`shown_name`).
fn shown_file(file: &Path) -> String {
    shown_name(&file.to_string_lossy())
}

/// A file name from `escadre.yaml` or the checkout, as messages show it: sanitized, and hidden
/// when it then looks like a secret (DECISIONS 129 R7).
fn shown_name(name: &str) -> String {
    shown_unless_secret(name).unwrap_or_else(|| format!("a file {NOT_SHOWN}"))
}

/// `state/dirty` naming `first` (as shown), and how many `more` files aren't committed.
fn dirty(first: &str, more: usize) -> Error {
    let (files, fix) = match more {
        0 => (format!("{first} isn't"), "commit and push it, then rerun"),
        more => (
            format!("{first} and {more} more aren't"),
            "commit and push them, then rerun",
        ),
    };
    state_error(
        "state/dirty",
        format!("{files} committed, so the state couldn't name the commit it came from"),
        fix,
    )
}

/// `state/outside-repo`'s sibling for a link to another link (DECISIONS 146 (a)).
fn chained(file: &Path) -> Error {
    state_error(
        "state/outside-repo",
        format!(
            "{} is a link to another link, so Escadre can't check what it reads",
            shown_file(file)
        ),
        "point it straight at the file",
    )
}

fn outside_repo(file: &Path) -> Error {
    state_error(
        "state/outside-repo",
        format!(
            "{} is outside the repository, so no commit holds it",
            shown_file(file)
        ),
        "move it into the repository",
    )
}

/// Whether `path`, from the top level as a `Config` trailer gives it, is a file of this checkout.
/// Only a relative path of plain names can be.
fn in_checkout(top_level: &Path, path: &str) -> bool {
    let path = Path::new(path);
    path.components().next().is_some()
        && path.components().all(|c| matches!(c, Component::Normal(_)))
        && top_level.join(path).is_file()
}
