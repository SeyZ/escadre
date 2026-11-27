//! Locking and saving the shared state in git (M9 spec §7.4 "Lock", "Save", "Unlock",
//! force-unlock, "Push results", crash safety, §7.6): every lock, save and unlock is one push
//! whose lease makes it atomic on the remote, read back from its porcelain line.

mod common;

use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Barrier};

use common::git::{GitFixture, RecordingGit, system_git};
use escadre_core::{
    GitOutput, GitRunner, GitStore, LockInfo, Snapshot, SpawnGit, State, StateStore, Unlocked,
};
use escadre_provider::{Diagnostic, Error, Result};

const S: &str = "refs/escadre/state";
const L: &str = "refs/escadre/lock";

/// A state as the local backend writes it: one agent, on a target.
const ONE_AGENT: &str = r#"{
  "version": 1,
  "agents": {
    "reviewer": {
      "provider": "claude-code",
      "target": "ops",
      "rights": {
        "allow": [
          "files.read"
        ],
        "ask": [],
        "deny": [
          "shell"
        ]
      },
      "resources": {
        "ssh://agents-1.internal/file:/home/deploy/agents/reviewer/CLAUDE.md": {
          "label": "CLAUDE.md",
          "host": "agents-1.internal",
          "hash": "sha256-9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
        }
      }
    }
  }
}
"#;

/// M4's bots, variables, switches and tombstones, and M6's accounts, as the local backend
/// writes them.
const EVERY_FIELD: &str = r#"{
  "version": 1,
  "agents": {
    "support": {
      "provider": "openclaw",
      "target": "ops",
      "rights": {
        "allow": [],
        "ask": [],
        "deny": []
      },
      "listens": [
        "support"
      ],
      "resources": {
        "ssh://agents-1.internal/file:/home/deploy/.openclaw/openclaw.json#channels.slack.accounts.support": {
          "label": "openclaw.json",
          "host": "agents-1.internal",
          "channel": "support",
          "bot": "SLACK_BOT_TOKEN",
          "vars": [
            "SLACK_BOT_TOKEN",
            "SLACK_APP_TOKEN"
          ],
          "hash": "sha256-2c26b46b68ffc68ff99b453c1d30413413422d706483bfa0f98a5e886266e7ae"
        }
      },
      "retiring": {
        "provider": "hermes",
        "target": "ops",
        "resources": {
          "ssh://agents-1.internal/file:/home/deploy/.hermes/config.yaml": {
            "label": "config.yaml",
            "host": "agents-1.internal",
            "hash": "sha256-fcde2b2edba56bf408601fb721fe9b5c338d10ee429ea04fae5511b68fbf8fb9"
          }
        }
      }
    },
    "researcher": {
      "provider": "claude-managed-agents",
      "rights": {
        "allow": [
          "web.search"
        ],
        "ask": [],
        "deny": [
          "shell"
        ]
      },
      "resources": {
        "api://anthropic/agents/researcher": {
          "label": "researcher",
          "account": "ANTHROPIC_API_KEY",
          "hash": "sha256-9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"
        }
      }
    }
  },
  "released": [
    {
      "bot": "TELEGRAM_BOT_TOKEN",
      "channel": "ops-dm",
      "agent": "oncall",
      "provider": "hermes",
      "target": "ops",
      "host": "agents-1.internal",
      "files": [
        "ssh://agents-1.internal/file:/home/deploy/.hermes/config.yaml"
      ]
    }
  ]
}
"#;

const SECRET_URL: &str = "fatal: unable to access 'https://x-access-token:SECRET@example.com/': Could not resolve host\n";

const LS_REMOTE_FIX: &str = "check that git ls-remote origin works in this directory";

fn state(json: &str) -> State {
    serde_json::from_str(json).unwrap()
}

/// §7.8's lock record of this run.
fn record() -> LockInfo {
    LockInfo {
        pid: 4242,
        command: "apply".into(),
        id: Some("3f9a1c07b2de".into()),
        who: Some("alice@laptop".into()),
        when: Some("2026-11-10T14:03:22Z".into()),
        host: Some("laptop".into()),
        machine: Some("00000000-0000-4000-8000-000000000001".into()),
        escadre: Some("0.1.0".into()),
    }
}

/// Another run's record.
fn other() -> LockInfo {
    LockInfo {
        pid: 77,
        id: Some("9b20c4d17e55".into()),
        who: Some("ci (https://github.com/acme/agents/actions/runs/1)".into()),
        when: Some("2026-11-10T15:20:00Z".into()),
        host: Some("runner-1".into()),
        machine: None,
        ..record()
    }
}

/// A record as M7 wrote it: `pid` and `command` only.
fn m7() -> LockInfo {
    LockInfo {
        pid: 4242,
        command: "apply".into(),
        id: None,
        who: None,
        when: None,
        host: None,
        machine: None,
        escadre: None,
    }
}

/// §7.4's message of a save of `config` from `source`.
fn saved(config: &str, source: &str) -> String {
    format!(
        "escadre apply\n\nWho: alice@laptop\nLock: 3f9a1c07b2de\nConfig: {config}\nSource: {source}\n"
    )
}

/// The store of `escadre.yaml` in `dir` on `origin`, with the default prefix.
fn store_in<R: GitRunner>(dir: &Path, run: R, init: bool) -> GitStore<R> {
    GitStore::new(dir, "escadre.yaml", "origin", "refs/escadre", init, run)
}

fn recording(fixture: &GitFixture) -> Arc<RecordingGit<SpawnGit>> {
    Arc::new(RecordingGit::new(fixture.spawn()))
}

/// Points `refname` on `origin` to a new commit holding `name` with `content`; returns its oid.
fn push_file(
    fixture: &GitFixture,
    refname: &str,
    name: &str,
    content: &[u8],
    message: &str,
) -> String {
    let oid = fixture.file_commit(&fixture.work, name, content, None, message);
    fixture.push_ref(&fixture.work, &oid, refname);
    oid
}

fn push_state(fixture: &GitFixture, json: &str, config: &str) -> String {
    let message = saved(config, &head(fixture));
    push_file(fixture, S, "state.json", json.as_bytes(), &message)
}

fn push_lock(fixture: &GitFixture, lock: &LockInfo) -> String {
    let message = "escadre lock 3f9a1c07b2de\n\nWho: alice@laptop\n";
    push_file(fixture, L, "lock.json", lock.to_json().as_bytes(), message)
}

/// The oid `refname` points to on `origin`, if it exists.
fn on_origin(fixture: &GitFixture, refname: &str) -> Option<String> {
    let out = fixture.git(
        &fixture.origin,
        &["for-each-ref", "--format=%(objectname)", refname],
    );
    let oid = out.trim_end();
    (!oid.is_empty()).then(|| oid.to_string())
}

/// The `lock.json` the lock ref on `origin` holds.
fn lock_json(fixture: &GitFixture) -> String {
    fixture.git(
        &fixture.origin,
        &["cat-file", "blob", &format!("{L}:lock.json")],
    )
}

fn delete_on_origin(fixture: &GitFixture, refname: &str) {
    fixture.git(&fixture.origin, &["update-ref", "-d", refname]);
}

/// `HEAD` of the working repository.
fn head(fixture: &GitFixture) -> String {
    fixture
        .git(&fixture.work, &["rev-parse", "HEAD"])
        .trim_end()
        .to_string()
}

fn tree_of(fixture: &GitFixture, commit: &str) -> String {
    let tree = fixture.git(
        &fixture.origin,
        &["rev-parse", &format!("{commit}^{{tree}}")],
    );
    tree.trim_end().to_string()
}

/// The commit's message, after its headers.
fn message_of(fixture: &GitFixture, commit: &str) -> String {
    let text = fixture.git(&fixture.origin, &["cat-file", "commit", commit]);
    text.split_once("\n\n").unwrap().1.to_string()
}

/// A hook script at `path`, executable.
fn hook(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A callback for `RecordingGit::pause` that runs `git <args>` in `dir` with the fixture's
/// allowlist.
fn git_later(fixture: &GitFixture, dir: &Path, args: &[&str]) -> impl FnOnce() + Send + 'static {
    let (env, dir) = (fixture.env(), dir.to_path_buf());
    let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
    move || {
        let status = Command::new(system_git())
            .args(&args)
            .current_dir(&dir)
            .env_clear()
            .envs(&env)
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    }
}

fn call(args: &[&str]) -> Vec<String> {
    args.iter().map(|a| a.to_string()).collect()
}

fn g1_to_g3() -> Vec<Vec<String>> {
    vec![
        call(&["version"]),
        call(&[
            "rev-parse",
            "--git-dir",
            "--show-toplevel",
            "--show-prefix",
            "--is-shallow-repository",
        ]),
        call(&["remote", "get-url", "origin"]),
    ]
}

fn g4() -> Vec<String> {
    call(&["ls-remote", "--refs", "origin", S, L])
}

fn g5(oid: &str) -> Vec<String> {
    call(&["cat-file", "-e", &format!("{oid}^{{commit}}")])
}

fn g7(oid: &str) -> Vec<String> {
    call(&["cat-file", "commit", oid])
}

fn g8(oid: &str, file: &str) -> Vec<String> {
    call(&["cat-file", "blob", &format!("{oid}:{file}")])
}

fn g9() -> Vec<String> {
    call(&["hash-object", "-w", "--stdin"])
}

fn g10() -> Vec<String> {
    call(&["mktree"])
}

fn g11(tree: &str, parent: Option<&str>) -> Vec<String> {
    match parent {
        Some(parent) => call(&["commit-tree", tree, "-p", parent, "-F", "-"]),
        None => call(&["commit-tree", tree, "-F", "-"]),
    }
}

fn g12(commit: &str) -> Vec<String> {
    call(&[
        "push",
        "--porcelain",
        "--force-with-lease=refs/escadre/lock:",
        "origin",
        &format!("{commit}:{L}"),
    ])
}

fn g13(base: Option<&str>, commit: &str) -> Vec<String> {
    call(&[
        "push",
        "--porcelain",
        &format!("--force-with-lease={S}:{}", base.unwrap_or_default()),
        "origin",
        &format!("{commit}:{S}"),
    ])
}

fn g14(lock: &str) -> Vec<String> {
    call(&[
        "push",
        "--porcelain",
        &format!("--force-with-lease={L}:{lock}"),
        "origin",
        &format!(":{L}"),
    ])
}

fn g17() -> Vec<String> {
    call(&["rev-parse", "--verify", "HEAD^{commit}"])
}

fn diagnostic<T: std::fmt::Debug>(result: Result<T>) -> Diagnostic {
    match result {
        Err(Error::Diagnostic(diagnostic)) => *diagnostic,
        other => panic!("expected a diagnostic, got {other:?}"),
    }
}

fn at_state(diagnostic: Diagnostic) -> Diagnostic {
    diagnostic.with_path(vec!["state".into()])
}

fn state_error(code: &str, message: &str, fix: &str) -> Diagnostic {
    at_state(Diagnostic::error(code, message).with_fix(fix))
}

fn git_failed(message: &str) -> Diagnostic {
    state_error("state/git-failed", message, LS_REMOTE_FIX)
}

fn locked(message: &str, fix: &str) -> Diagnostic {
    state_error("state/locked", message, fix)
}

const DELETE_BY_HAND: &str =
    "if no escadre is running, delete it with git push origin :refs/escadre/lock";

fn unreadable_lock() -> Diagnostic {
    locked(
        "refs/escadre/lock on origin can't be read, so Escadre treats it as in use",
        DELETE_BY_HAND,
    )
}

/// `state/locked` for `lock`, which has `who`, `when` and `id`.
fn locked_by(lock: &LockInfo) -> Diagnostic {
    let id = lock.id.as_deref().unwrap();
    locked(
        &format!(
            "escadre {} is using the state on origin, for {} since {} (lock {id})",
            lock.command,
            lock.who.as_deref().unwrap(),
            lock.time().unwrap()
        ),
        &format!(
            "wait for it to finish, or if that run was interrupted, rerun with --force-unlock {id}"
        ),
    )
}

fn conflict() -> Diagnostic {
    state_error(
        "state/conflict",
        "the state on origin changed while this run held the lock",
        "someone removed the lock with --force-unlock: run escadre plan, then apply again",
    )
}

fn lock_replaced() -> Diagnostic {
    state_error(
        "state/lock-lost",
        "this run's lock (3f9a1c07b2de) was replaced while it ran",
        "run escadre plan to check the state, then apply again",
    )
}

fn lock_gone() -> Diagnostic {
    state_error(
        "state/lock-lost",
        "this run's lock (3f9a1c07b2de) was removed while it ran",
        "run escadre plan to check the state, then apply again",
    )
}

fn lock_removed() -> Diagnostic {
    at_state(
        Diagnostic::warning(
            "state/lock-lost",
            "this run's lock (3f9a1c07b2de) was removed while it ran",
        )
        .with_fix("run escadre plan to check the state"),
    )
}

fn unlock_failed(line: &str) -> Diagnostic {
    state_error(
        "state/unlock-failed",
        &format!("can't remove lock 3f9a1c07b2de: {line}"),
        "remove it with escadre state unlock 3f9a1c07b2de once origin accepts it",
    )
}

fn no_lock() -> Unlocked {
    Unlocked {
        diagnostic: at_state(Diagnostic::warning(
            "state/no-lock",
            "there's no lock to remove",
        )),
        lock: None,
    }
}

/// A porcelain answer to a push of `refname`.
fn porcelain(flag: char, refname: &str, summary: &str) -> GitOutput {
    GitOutput {
        code: 1,
        stdout: format!("To /tmp/origin.git\n{flag}\t0123456789abcdef0123456789abcdef01234567:{refname}\t{summary}\nDone\n").into_bytes(),
        stderr: "error: failed to push some refs to '/tmp/origin.git'\n".into(),
    }
}

/// Locks `store` with `record()` and reads under the lock.
fn lock_and_read<R: GitRunner>(store: &mut GitStore<R>) -> Snapshot {
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    store.read().unwrap()
}

#[test]
fn locks_reads_saves_and_unlocks_with_exactly_g9_to_g14() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), true);
    let snapshot = lock_and_read(&mut store);
    assert_eq!(
        snapshot,
        Snapshot {
            state: State::empty(),
            bytes: Vec::new(),
            source: None,
            held_by: None,
            diagnostics: Vec::new(),
        }
    );
    let lock = on_origin(&fixture, L).unwrap();
    store.save(&state(ONE_AGENT)).unwrap();
    let first = on_origin(&fixture, S).unwrap();
    // The same bytes again: nothing to push.
    store.save(&state(ONE_AGENT)).unwrap();
    store.save(&State::empty()).unwrap();
    let second = on_origin(&fixture, S).unwrap();
    assert_eq!(store.unlock(), Ok(Vec::new()));
    assert_eq!(on_origin(&fixture, L), None);
    let mut expected = g1_to_g3();
    expected.extend([
        g17(),
        g9(),
        g10(),
        g11(&tree_of(&fixture, &lock), None),
        g12(&lock),
        g4(),
        g9(),
        g10(),
        g11(&tree_of(&fixture, &first), None),
        g13(None, &first),
        g9(),
        g10(),
        g11(&tree_of(&fixture, &second), Some(&first)),
        g13(Some(&first), &second),
        g14(&lock),
    ]);
    assert_eq!(git.calls(), expected);
}

#[test]
fn writes_the_lock_record_in_a_parentless_commit() {
    let fixture = GitFixture::new();
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    let lock = on_origin(&fixture, L).unwrap();
    let commit = fixture.git(&fixture.origin, &["cat-file", "commit", &lock]);
    let (headers, message) = commit.split_once("\n\n").unwrap();
    assert_eq!(message, "escadre lock 3f9a1c07b2de\n\nWho: alice@laptop\n");
    assert!(!headers.contains("\nparent "), "{headers}");
    assert!(
        headers.contains("\nauthor escadre <escadre@invalid> "),
        "{headers}"
    );
    assert!(
        headers.contains("\ncommitter escadre <escadre@invalid> "),
        "{headers}"
    );
    let blob = fixture.git(
        &fixture.origin,
        &["rev-parse", &format!("{lock}:lock.json")],
    );
    assert_eq!(
        fixture.git(&fixture.origin, &["ls-tree", &lock]),
        format!("100644 blob {}\tlock.json\n", blob.trim_end())
    );
    assert_eq!(
        fixture.git(
            &fixture.origin,
            &["cat-file", "blob", &format!("{lock}:lock.json")]
        ),
        record().to_json()
    );
}

#[test]
fn saves_on_top_of_the_state_it_read_with_all_four_trailers() {
    let fixture = GitFixture::new();
    let us = fixture.work.join("fleets/us");
    std::fs::create_dir_all(&us).unwrap();
    std::fs::write(us.join("escadre.yaml"), "agents: {}\n").unwrap();
    let locked_at = fixture.commit(&fixture.work, "Add the US fleet");
    let base = push_state(&fixture, ONE_AGENT, "fleets/us/escadre.yaml");
    let git = Arc::new(RecordingGit::new(fixture.spawn_in(&us)));
    let mut store = store_in(&us, git.clone(), false);
    let snapshot = lock_and_read(&mut store);
    assert_eq!(snapshot.bytes, ONE_AGENT.as_bytes());
    // `Source` is `HEAD` when the lock was taken, whatever `HEAD` is by the save.
    std::fs::write(us.join("notes.md"), "later\n").unwrap();
    fixture.commit(&fixture.work, "Later");
    store.save(&State::empty()).unwrap();
    let commit = on_origin(&fixture, S).unwrap();
    assert_eq!(
        message_of(&fixture, &commit),
        saved("fleets/us/escadre.yaml", &locked_at)
    );
    let log = fixture.git(
        &fixture.origin,
        &["log", "-1", "--format=%P%n%(trailers)", S],
    );
    assert_eq!(
        log,
        format!(
            "{base}\nWho: alice@laptop\nLock: 3f9a1c07b2de\nConfig: fleets/us/escadre.yaml\nSource: {locked_at}\n\n"
        )
    );
    let calls = git.calls();
    assert_eq!(
        calls[calls.len() - 8..],
        [
            g4(),
            g5(&base),
            g7(&base),
            g8(&base, "state.json"),
            g9(),
            g10(),
            g11(&tree_of(&fixture, &commit), Some(&base)),
            g13(Some(&base), &commit),
        ]
    );
}

#[test]
fn names_the_command_that_locked_on_the_first_line_of_each_save() {
    for command in ["apply", "destroy", "import", "state push"] {
        let fixture = GitFixture::new();
        let mut store = store_in(&fixture.work, fixture.spawn(), true);
        let lock = LockInfo {
            command: command.into(),
            ..record()
        };
        assert_eq!(store.lock(lock), Ok(Vec::new()));
        store.read().unwrap();
        store.save(&state(ONE_AGENT)).unwrap();
        let commit = on_origin(&fixture, S).unwrap();
        assert_eq!(
            message_of(&fixture, &commit),
            format!(
                "escadre {command}\n\nWho: alice@laptop\nLock: 3f9a1c07b2de\nConfig: escadre.yaml\nSource: {}\n",
                head(&fixture)
            )
        );
    }
}

#[test]
fn skips_a_save_whose_bytes_didnt_change() {
    let fixture = GitFixture::new();
    let saved = push_state(&fixture, ONE_AGENT, "escadre.yaml");
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), false);
    lock_and_read(&mut store);
    let calls = git.calls().len();
    store.save(&state(ONE_AGENT)).unwrap();
    assert_eq!(git.calls().len(), calls);
    assert_eq!(on_origin(&fixture, S), Some(saved));
}

#[test]
fn round_trips_every_field_byte_for_byte_through_save_and_read() {
    let fixture = GitFixture::new();
    let mut store = store_in(&fixture.work, fixture.spawn(), true);
    lock_and_read(&mut store);
    store.save(&state(EVERY_FIELD)).unwrap();
    store.unlock().unwrap();
    assert_eq!(
        fixture.git(
            &fixture.origin,
            &["cat-file", "blob", &format!("{S}:state.json")]
        ),
        EVERY_FIELD
    );
    let snapshot = store_in(&fixture.work, fixture.spawn(), false)
        .read()
        .unwrap();
    assert_eq!(
        (snapshot.state, snapshot.bytes, snapshot.diagnostics),
        (state(EVERY_FIELD), EVERY_FIELD.as_bytes().to_vec(), vec![])
    );
}

#[test]
fn of_two_stores_locking_at_once_exactly_one_wins() {
    let fixture = GitFixture::new();
    // Both pushes see no lock, then meet in the remote's hook: each lock-taking push marks its
    // arrival and waits (at most 30 s) until two have arrived, so only the ref update decides.
    // A push that saw the other one marks `met`; a timeout doesn't.
    let (arrivals, met) = (
        fixture.dir.path().join("arrivals"),
        fixture.dir.path().join("met"),
    );
    std::fs::create_dir(&arrivals).unwrap();
    std::fs::create_dir(&met).unwrap();
    hook(
        &fixture.origin.join("hooks/pre-receive"),
        &barrier_hook(&arrivals, &met),
    );
    let start = Arc::new(Barrier::new(2));
    let runs: Vec<_> = [record(), other()]
        .into_iter()
        .map(|lock| {
            let mut store = store_in(&fixture.work, fixture.spawn(), false);
            let start = start.clone();
            std::thread::spawn(move || {
                start.wait();
                (store.lock(lock.clone()), lock)
            })
        })
        .collect();
    let results: Vec<_> = runs.into_iter().map(|run| run.join().unwrap()).collect();
    let won: Vec<&LockInfo> = results
        .iter()
        .filter(|(result, _)| result.is_ok())
        .map(|(_, lock)| lock)
        .collect();
    assert_eq!(won.len(), 1, "{results:?}");
    let lost = results.iter().find(|(result, _)| result.is_err()).unwrap();
    assert_eq!(diagnostic(lost.0.clone()), locked_by(won[0]));
    assert_eq!(
        fixture.git(
            &fixture.origin,
            &["cat-file", "blob", &format!("{L}:lock.json")]
        ),
        won[0].to_json()
    );
    assert_eq!(
        (count(&arrivals), count(&met)),
        (2, 2),
        "both lock pushes waited in the hook for each other"
    );
}

/// A `pre-receive` hook: each push taking `refs/escadre/lock` (a new value that isn't all zeros)
/// touches `arrivals/$$` and waits, at most 30 s, until two have arrived; it touches `met/$$`
/// only when it left the wait because two had.
fn barrier_hook(arrivals: &Path, met: &Path) -> String {
    format!(
        "#!/bin/sh\nwhile read old new ref; do\n  case \"$ref:$new\" in\n    refs/escadre/lock:*[1-9a-f]*)\n      touch '{a}'/$$\n      n=0\n      while [ \"$(ls '{a}' | wc -l)\" -lt 2 ] && [ $n -lt 600 ]; do sleep 0.05; n=$((n + 1)); done\n      if [ \"$(ls '{a}' | wc -l)\" -ge 2 ]; then touch '{m}'/$$; fi;;\n  esac\ndone\nexit 0\n",
        a = arrivals.display(),
        m = met.display()
    )
}

fn count(dir: &Path) -> usize {
    std::fs::read_dir(dir).unwrap().count()
}

#[test]
fn a_lock_someone_holds_is_state_locked_naming_them() {
    let fixture = GitFixture::new();
    for (lock, expected) in [
        (record(), locked_by(&record())),
        (
            LockInfo {
                who: None,
                ..record()
            },
            locked(
                "escadre apply is using the state on origin, for an unknown user since 2026-11-10 14:03 UTC (lock 3f9a1c07b2de)",
                "wait for it to finish, or if that run was interrupted, rerun with --force-unlock 3f9a1c07b2de",
            ),
        ),
        (
            LockInfo {
                command: "destroy".into(),
                when: None,
                ..record()
            },
            locked(
                "escadre destroy is using the state on origin, for alice@laptop (lock 3f9a1c07b2de)",
                "wait for it to finish, or if that run was interrupted, rerun with --force-unlock 3f9a1c07b2de",
            ),
        ),
        (
            m7(),
            locked(
                "escadre apply is using the state on origin, for an unknown user",
                DELETE_BY_HAND,
            ),
        ),
    ] {
        let held = push_lock(&fixture, &lock);
        let git = recording(&fixture);
        let mut store = store_in(&fixture.work, git.clone(), false);
        assert_eq!(diagnostic(store.lock(other())), expected, "{lock:?}");
        let calls = git.calls();
        assert_eq!(
            calls[calls.len() - 3..],
            [g4(), g5(&held), g8(&held, "lock.json")]
        );
        assert_eq!(on_origin(&fixture, L), Some(held));
    }
}

#[test]
fn a_lock_that_cant_be_read_is_state_locked_for_locking() {
    let fixture = GitFixture::new();
    for (file, content) in [
        ("lock.json", &b"{ not json"[..]),
        ("notes.txt", b"{\"pid\": 4242, \"command\": \"apply\"}\n"),
    ] {
        push_file(&fixture, L, file, content, "escadre lock\n");
        let mut store = store_in(&fixture.work, fixture.spawn(), false);
        assert_eq!(
            diagnostic(store.lock(record())),
            unreadable_lock(),
            "{file}"
        );
    }
}

#[test]
fn retries_the_lock_push_once_when_it_was_refused_and_no_lock_is_there() {
    let refused = porcelain('!', L, "[remote rejected] (failed to update ref)");
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    git.answer(&["push"], 1, refused.clone());
    assert_eq!(
        store_in(&fixture.work, git.clone(), false).lock(record()),
        Ok(Vec::new())
    );
    let lock = on_origin(&fixture, L).unwrap();
    assert_eq!(git.calls()[7..], [g12(&lock), g4(), g12(&lock)]);
    // Refused twice with no lock there: the summary is the reason.
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    git.answer(&["push"], 1, refused.clone());
    git.answer(&["push"], 2, refused);
    assert_eq!(
        diagnostic(store_in(&fixture.work, git.clone(), false).lock(record())),
        git_failed("can't lock the state on origin: [remote rejected] (failed to update ref)")
    );
    let calls = git.calls();
    assert_eq!(calls[8], g4());
    assert_eq!(calls[10], g4());
    assert_eq!(calls.len(), 11);
    assert_eq!(on_origin(&fixture, L), None);
}

#[test]
fn a_lock_push_whose_transport_failed_after_it_landed_holds_the_lock() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    git.fail_after(
        &["push"],
        1,
        128,
        "fatal: the remote end hung up unexpectedly\n",
    );
    let mut store = store_in(&fixture.work, git.clone(), true);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    let lock = on_origin(&fixture, L).unwrap();
    assert_eq!(git.calls()[7..], [g12(&lock), g4()]);
    assert_eq!(lock_json(&fixture), record().to_json());
    // It's this run's lock: the read under it goes on, and so do the save and the unlock.
    store.read().unwrap();
    store.save(&state(ONE_AGENT)).unwrap();
    assert_eq!(store.unlock(), Ok(Vec::new()));
    // Refused, yet this run's commit is there: the lock is held too.
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    git.answer_after(
        &["push"],
        1,
        porcelain('!', L, "[remote rejected] (failed to update ref)"),
    );
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    assert_eq!(git.calls().len(), 9);
    assert_eq!(store.unlock(), Ok(Vec::new()));
    // Up to date: only this run's own commit can be, so the lock is held with no G4.
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    git.answer_after(&["push"], 1, porcelain('=', L, "[up to date]"));
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    assert_eq!(git.calls().len(), 8);
    assert_eq!(store.unlock(), Ok(Vec::new()));
}

#[test]
fn a_lock_push_whose_transport_failed_before_it_landed_is_state_git_failed() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    git.fail(&["push"], 1, 128, SECRET_URL);
    assert_eq!(
        diagnostic(store_in(&fixture.work, git.clone(), false).lock(record())),
        git_failed(
            "can't lock the state on origin: unable to access 'https://***@example.com/': Could not resolve host"
        )
    );
    assert_eq!(git.calls()[8..], [g4()]);
    assert_eq!(on_origin(&fixture, L), None);
    // Another run's lock is there: only this run's own commit means it landed.
    let theirs = push_lock(&fixture, &other());
    let git = recording(&fixture);
    git.fail(&["push"], 1, 128, SECRET_URL);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(
        diagnostic(store.lock(record())),
        git_failed(
            "can't lock the state on origin: unable to access 'https://***@example.com/': Could not resolve host"
        )
    );
    assert_eq!(git.calls()[8..], [g4()]);
    assert_eq!(on_origin(&fixture, L), Some(theirs));
    assert_eq!(
        store.save(&state(ONE_AGENT)),
        Err(Error::Message("state saved without a lock".into()))
    );
    // G4 fails too: the push may have landed, so the fix names this run's lock.
    delete_on_origin(&fixture, L);
    let git = recording(&fixture);
    git.fail(&["push"], 1, 128, SECRET_URL);
    git.fail(
        &["ls-remote"],
        1,
        128,
        "fatal: the remote end hung up unexpectedly\n",
    );
    assert_eq!(
        diagnostic(store_in(&fixture.work, git.clone(), false).lock(record())),
        state_error(
            "state/git-failed",
            "can't lock the state on origin: unable to access 'https://***@example.com/': Could not resolve host",
            "check that git ls-remote origin works in this directory; if lock 3f9a1c07b2de reached origin, remove it with escadre state unlock 3f9a1c07b2de",
        )
    );
    assert_eq!(git.calls()[8..], [g4()]);
}

#[test]
fn a_git_failure_while_locking_or_unlocking_says_what_it_was_doing() {
    let hung_up = "fatal: the remote end hung up unexpectedly\n";
    // G4 after a refused lock push is part of the lock.
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    git.answer(
        &["push"],
        1,
        porcelain('!', L, "[remote rejected] (failed to update ref)"),
    );
    git.fail(&["ls-remote"], 1, 128, hung_up);
    assert_eq!(
        diagnostic(store_in(&fixture.work, git.clone(), false).lock(record())),
        git_failed("can't lock the state on origin: the remote end hung up unexpectedly")
    );
    // A force-unlock reads the lock before it removes it.
    let git = recording(&fixture);
    git.fail(&["ls-remote"], 1, 128, hung_up);
    assert_eq!(
        diagnostic(store_in(&fixture.work, git.clone(), false).force_unlock("3f9a1c07b2de")),
        git_failed("can't read the state from origin: the remote end hung up unexpectedly")
    );
}

#[test]
fn a_lock_replaced_or_removed_while_held_is_state_lock_lost_at_the_next_read() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), true);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    let theirs = push_lock(&fixture, &other());
    let calls = git.calls().len();
    assert_eq!(diagnostic(store.read()), lock_replaced());
    // Stopped right after G4, before the state is looked at.
    assert_eq!(git.calls()[calls..], [g4()]);
    assert_eq!(on_origin(&fixture, L), Some(theirs));
    // No lock at all: removed, not replaced.
    delete_on_origin(&fixture, L);
    let calls = git.calls().len();
    assert_eq!(diagnostic(store.read()), lock_gone());
    assert_eq!(git.calls()[calls..], [g4()]);
}

#[test]
fn a_missing_state_is_state_none_under_the_lock_unless_init() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    assert_eq!(
        diagnostic(store.read()),
        state_error(
            "state/none",
            "origin has no state at refs/escadre/state",
            "for your first apply with shared state, rerun with --init-state; to bring .escadre/state.json, run escadre state push .escadre/state.json",
        )
    );
    assert_eq!(git.calls()[8..], [g4()]);
    assert_eq!(store.unlock(), Ok(Vec::new()));
    // With --init-state it starts from nothing, and the first save creates the state.
    std::fs::create_dir_all(fixture.work.join(".escadre")).unwrap();
    std::fs::write(fixture.work.join(".escadre/state.json"), ONE_AGENT).unwrap();
    let mut store = store_in(&fixture.work, fixture.spawn(), true);
    let snapshot = lock_and_read(&mut store);
    assert_eq!(
        (snapshot.state, snapshot.bytes, snapshot.diagnostics),
        (
            State::empty(),
            Vec::new(),
            vec![at_state(
                Diagnostic::warning(
                    "state/local-file-ignored",
                    "Escadre keeps the state in origin and ignores .escadre/state.json",
                )
                .with_fix("delete .escadre/state.json, or bring it in with escadre state push .escadre/state.json"),
            )]
        )
    );
    store.save(&state(ONE_AGENT)).unwrap();
    assert_eq!(
        fixture.git(&fixture.origin, &["log", "--format=%P", S]),
        "\n"
    );
}

#[test]
fn init_state_with_a_state_ref_is_state_exists() {
    let fixture = GitFixture::new();
    push_state(&fixture, ONE_AGENT, "escadre.yaml");
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), true);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    assert_eq!(
        diagnostic(store.read()),
        state_error(
            "state/exists",
            "--init-state starts a new state, but origin already has one at refs/escadre/state",
            "rerun without --init-state",
        )
    );
    assert_eq!(git.calls()[8..], [g4()]);
}

#[test]
fn a_state_written_for_a_file_this_checkout_lacks_stops_a_locking_read() {
    let fixture = GitFixture::new();
    let base = push_state(&fixture, ONE_AGENT, "old/escadre.yaml");
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    assert_eq!(
        diagnostic(store.read()),
        state_error(
            "state/config-moved",
            "refs/escadre/state on origin was written for old/escadre.yaml, which this checkout doesn't have",
            "take the state over with escadre state push if you moved escadre.yaml, else give this file its own prefix",
        )
    );
    assert_eq!(git.calls()[8..], [g4(), g5(&base), g7(&base)]);
}

#[test]
fn a_state_moved_behind_the_stores_back_is_state_conflict() {
    let fixture = GitFixture::new();
    // Created by someone else after this run found none.
    let mut store = store_in(&fixture.work, fixture.spawn(), true);
    lock_and_read(&mut store);
    let theirs = push_state(&fixture, EVERY_FIELD, "escadre.yaml");
    assert_eq!(diagnostic(store.save(&state(ONE_AGENT))), conflict());
    assert_eq!(on_origin(&fixture, S), Some(theirs.clone()));
    store.unlock().unwrap();
    // Moved by someone else after this run read it.
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    lock_and_read(&mut store);
    let moved = fixture.file_commit(
        &fixture.work,
        "state.json",
        ONE_AGENT.as_bytes(),
        Some(&theirs),
        "escadre apply\n",
    );
    fixture.push_ref(&fixture.work, &moved, S);
    assert_eq!(diagnostic(store.save(&State::empty())), conflict());
    assert_eq!(on_origin(&fixture, S), Some(moved));
}

#[test]
fn reads_each_refused_save_by_its_summary() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), true);
    lock_and_read(&mut store);
    // Each fault counts the pushes from when it's set.
    for (summary, expected) in [
        ("[rejected] (stale info)", conflict()),
        ("[rejected] (fetch first)", conflict()),
        ("[rejected] (non-fast-forward)", conflict()),
        (
            "[remote rejected] (deny updating a hidden ref)",
            git_failed(
                "can't save the state to origin: [remote rejected] (deny updating a hidden ref)",
            ),
        ),
        (
            "[rejected] (atomic push failed)",
            git_failed("can't save the state to origin: [rejected] (atomic push failed)"),
        ),
    ] {
        git.answer(&["push"], 1, porcelain('!', S, summary));
        assert_eq!(
            diagnostic(store.save(&state(ONE_AGENT))),
            expected,
            "{summary}"
        );
    }
    // Only the line for the state ref counts: one for another ref is no answer.
    git.answer(
        &["push"],
        1,
        porcelain('*', "refs/heads/main", "[new reference]"),
    );
    assert_eq!(
        diagnostic(store.save(&state(ONE_AGENT))),
        git_failed("can't save the state to origin: failed to push some refs to '/tmp/origin.git'")
    );
    assert_eq!(on_origin(&fixture, S), None);
    store.save(&state(ONE_AGENT)).unwrap();
    let saved = on_origin(&fixture, S);
    assert!(saved.is_some());
    // A forced update landed too.
    git.answer(
        &["push"],
        1,
        porcelain('+', S, "3f9a1c0...0123456 (forced update)"),
    );
    store.save(&state(EVERY_FIELD)).unwrap();
    assert_eq!(on_origin(&fixture, S), saved);
}

#[test]
fn a_hook_that_rejects_the_save_is_state_git_failed_with_the_push_summary() {
    let fixture = GitFixture::new();
    hook(
        &fixture.origin.join("hooks/pre-receive"),
        "#!/bin/sh\nwhile read old new ref; do\n  if [ \"$ref\" = refs/escadre/state ]; then\n    echo \"state saves are frozen\" >&2\n    exit 1\n  fi\ndone\n",
    );
    let mut store = store_in(&fixture.work, fixture.spawn(), true);
    lock_and_read(&mut store);
    assert_eq!(
        diagnostic(store.save(&state(ONE_AGENT))),
        git_failed("can't save the state to origin: [remote rejected] (pre-receive hook declined)")
    );
    assert_eq!(on_origin(&fixture, S), None);
    // The lock still goes.
    assert_eq!(store.unlock(), Ok(Vec::new()));
    assert_eq!(on_origin(&fixture, L), None);
}

#[test]
fn a_hook_that_rejects_removing_the_lock_is_state_unlock_failed() {
    let fixture = GitFixture::new();
    hook(
        &fixture.origin.join("hooks/pre-receive"),
        "#!/bin/sh\nwhile read old new ref; do\n  case \"$new\" in\n    *[!0]*) ;;\n    *) echo \"the lock stays\" >&2; exit 1 ;;\n  esac\ndone\n",
    );
    let declined = unlock_failed("[remote rejected] (pre-receive hook declined)");
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    let lock = on_origin(&fixture, L);
    assert_eq!(diagnostic(store.unlock()), declined);
    assert_eq!(on_origin(&fixture, L), lock);
    let mut other = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(diagnostic(other.force_unlock("3f9a1c07b2de")), declined);
    assert_eq!(on_origin(&fixture, L), lock);
}

#[test]
fn a_save_whose_push_fails_keeps_the_last_saved_state() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), true);
    lock_and_read(&mut store);
    store.save(&state(ONE_AGENT)).unwrap();
    let first = on_origin(&fixture, S);
    git.fail(&["push"], 1, 128, SECRET_URL);
    assert_eq!(
        diagnostic(store.save(&State::empty())),
        git_failed(
            "can't save the state to origin: unable to access 'https://***@example.com/': Could not resolve host"
        )
    );
    assert_eq!(on_origin(&fixture, S), first);
    // The run stops there; its lock still goes, and the next run reads the last saved state.
    assert_eq!(store.unlock(), Ok(Vec::new()));
    let snapshot = store_in(&fixture.work, fixture.spawn(), false)
        .read()
        .unwrap();
    assert_eq!(snapshot.bytes, ONE_AGENT.as_bytes());
}

#[test]
fn unlock_warns_when_its_lock_was_removed_or_replaced() {
    let fixture = GitFixture::new();
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    delete_on_origin(&fixture, L);
    assert_eq!(store.unlock(), Ok(vec![lock_removed()]));
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    let theirs = push_lock(&fixture, &other());
    assert_eq!(store.unlock(), Ok(vec![lock_removed()]));
    // The other run's lock stays.
    assert_eq!(on_origin(&fixture, L), Some(theirs));
}

#[test]
fn an_unlock_whose_push_fails_is_state_unlock_failed() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    git.fail(&["push"], 2, 128, SECRET_URL);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(store.lock(record()), Ok(Vec::new()));
    let lock = on_origin(&fixture, L);
    assert_eq!(
        diagnostic(store.unlock()),
        unlock_failed("unable to access 'https://***@example.com/': Could not resolve host")
    );
    assert_eq!(on_origin(&fixture, L), lock);
}

#[test]
fn force_unlock_removes_the_named_lock_with_g4_its_record_and_g14() {
    let fixture = GitFixture::new();
    let lock = push_lock(&fixture, &record());
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(
        store.force_unlock("3f9a1c07b2de"),
        Ok(Unlocked {
            diagnostic: at_state(Diagnostic::warning(
                "state/force-unlocked",
                "removed lock 3f9a1c07b2de, taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC",
            )),
            lock: Some(record()),
        })
    );
    let mut expected = g1_to_g3();
    expected.extend([g4(), g5(&lock), g8(&lock, "lock.json"), g14(&lock)]);
    assert_eq!(git.calls(), expected);
    assert_eq!(on_origin(&fixture, L), None);
    // Then it locks like any run.
    assert_eq!(store.lock(other()), Ok(Vec::new()));
}

#[test]
fn force_unlock_refuses_another_id_or_a_lock_without_one() {
    let fixture = GitFixture::new();
    for (lock, expected) in [
        (
            record(),
            state_error(
                "state/unlock-mismatch",
                "the lock is 3f9a1c07b2de, taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC, not 9b20c4d17e55",
                "if that run is gone, rerun with 3f9a1c07b2de",
            ),
        ),
        (
            LockInfo {
                id: None,
                ..record()
            },
            state_error(
                "state/unlock-mismatch",
                "the lock taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC has no id, so it isn't 9b20c4d17e55",
                DELETE_BY_HAND,
            ),
        ),
    ] {
        let held = push_lock(&fixture, &lock);
        let mut store = store_in(&fixture.work, fixture.spawn(), false);
        assert_eq!(diagnostic(store.force_unlock("9b20c4d17e55")), expected);
        assert_eq!(on_origin(&fixture, L), Some(held));
    }
}

#[test]
fn force_unlock_without_a_lock_says_there_is_none() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(store.force_unlock("3f9a1c07b2de"), Ok(no_lock()));
    let mut expected = g1_to_g3();
    expected.push(g4());
    assert_eq!(git.calls(), expected);
}

#[test]
fn force_unlock_of_an_unreadable_lock_is_state_locked() {
    let fixture = GitFixture::new();
    let held = push_file(&fixture, L, "lock.json", b"{ not json", "escadre lock\n");
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(store.force_unlock("3f9a1c07b2de")),
        unreadable_lock()
    );
    assert_eq!(on_origin(&fixture, L), Some(held));
}

#[test]
fn force_unlock_reads_a_lock_that_changed_in_between_again() {
    // Removed between the read and the push: there's no lock to remove.
    let fixture = GitFixture::new();
    let lock = push_lock(&fixture, &record());
    let git = recording(&fixture);
    git.pause(
        &["push"],
        1,
        git_later(&fixture, &fixture.origin, &["update-ref", "-d", L]),
    );
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(store.force_unlock("3f9a1c07b2de"), Ok(no_lock()));
    let calls = git.calls();
    assert_eq!(calls[calls.len() - 2..], [g14(&lock), g4()]);
    // Replaced by another run's: that's the lock now.
    let fixture = GitFixture::new();
    push_lock(&fixture, &record());
    let theirs = fixture.file_commit(
        &fixture.work,
        "lock.json",
        other().to_json().as_bytes(),
        None,
        "escadre lock 9b20c4d17e55\n",
    );
    fixture.push_ref(&fixture.work, &theirs, "refs/test/theirs");
    let git = recording(&fixture);
    git.pause(
        &["push"],
        1,
        git_later(&fixture, &fixture.origin, &["update-ref", L, &theirs]),
    );
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(
        diagnostic(store.force_unlock("3f9a1c07b2de")),
        state_error(
            "state/unlock-mismatch",
            "the lock is 9b20c4d17e55, taken by ci (https://github.com/acme/agents/actions/runs/1) for escadre apply at 2026-11-10 15:20 UTC, not 3f9a1c07b2de",
            "if that run is gone, rerun with 9b20c4d17e55",
        )
    );
    let calls = git.calls();
    assert_eq!(
        calls[calls.len() - 3..],
        [g4(), g5(&theirs), g8(&theirs, "lock.json")]
    );
    assert_eq!(on_origin(&fixture, L), Some(theirs));
}

#[test]
fn a_failed_object_write_is_state_git_failed_for_the_operation_in_progress() {
    for (args, stderr, line) in [
        (
            &["rev-parse", "--verify"][..],
            "fatal: Needed a single revision\n",
            "Needed a single revision",
        ),
        (
            &["hash-object"],
            "error: unable to write object\n",
            "unable to write object",
        ),
        (
            &["mktree"],
            "fatal: input format error\n",
            "input format error",
        ),
        (&["commit-tree"], "", "git commit-tree exited with code 128"),
    ] {
        let fixture = GitFixture::new();
        let git = recording(&fixture);
        git.fail(args, 1, 128, stderr);
        assert_eq!(
            diagnostic(store_in(&fixture.work, git.clone(), false).lock(record())),
            git_failed(&format!("can't lock the state on origin: {line}")),
            "{args:?}"
        );
        assert!(!git.calls().iter().any(|call| call[0] == "push"));
        assert_eq!(on_origin(&fixture, L), None);
    }
    for (args, stderr, line) in [
        (
            &["hash-object"][..],
            "error: unable to write object\n",
            "unable to write object",
        ),
        (
            &["mktree"],
            "fatal: input format error\n",
            "input format error",
        ),
        (&["commit-tree"], "", "git commit-tree exited with code 128"),
    ] {
        let fixture = GitFixture::new();
        let git = recording(&fixture);
        git.fail(args, 2, 128, stderr);
        let mut store = store_in(&fixture.work, git.clone(), true);
        lock_and_read(&mut store);
        assert_eq!(
            diagnostic(store.save(&state(ONE_AGENT))),
            git_failed(&format!("can't save the state to origin: {line}")),
            "{args:?}"
        );
        assert_eq!(on_origin(&fixture, S), None);
    }
}

#[test]
fn local_hooks_and_signing_settings_dont_stop_saves() {
    let fixture = GitFixture::new();
    hook(
        &fixture.work.join(".git/hooks/pre-push"),
        "#!/bin/sh\nexit 1\n",
    );
    for (key, value) in [
        ("commit.gpgSign", "true"),
        ("push.gpgSign", "true"),
        ("gpg.program", "/nonexistent/gpg"),
    ] {
        fixture.git(&fixture.work, &["config", key, value]);
    }
    // The hook stops a push of your own.
    let push = Command::new(system_git())
        .args(["push", "-q", "origin", "HEAD:refs/heads/other"])
        .current_dir(&fixture.work)
        .env_clear()
        .envs(fixture.env())
        .output()
        .unwrap();
    assert!(!push.status.success());
    let mut store = store_in(&fixture.work, fixture.spawn(), true);
    lock_and_read(&mut store);
    store.save(&state(ONE_AGENT)).unwrap();
    assert_eq!(store.unlock(), Ok(Vec::new()));
    let commit = on_origin(&fixture, S).unwrap();
    let text = fixture.git(&fixture.origin, &["cat-file", "commit", &commit]);
    assert!(!text.contains("gpgsig"), "{text}");
}

#[test]
fn leaves_no_ref_or_file_in_the_working_repository() {
    let fixture = GitFixture::new();
    push_state(&fixture, ONE_AGENT, "escadre.yaml");
    let refs = fixture.git(&fixture.work, &["for-each-ref"]);
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    lock_and_read(&mut store);
    store.save(&state(EVERY_FIELD)).unwrap();
    assert_eq!(store.unlock(), Ok(Vec::new()));
    assert_eq!(fixture.git(&fixture.work, &["for-each-ref"]), refs);
    assert_eq!(fixture.git(&fixture.work, &["status", "--porcelain"]), "");
    assert!(!fixture.work.join(".git/FETCH_HEAD").exists());
    assert!(!fixture.work.join(".escadre").exists());
}

#[test]
fn a_run_that_never_unlocks_leaves_its_lock_for_the_next_one() {
    let fixture = GitFixture::new();
    {
        let mut crashed = store_in(&fixture.work, fixture.spawn(), true);
        lock_and_read(&mut crashed);
        crashed.save(&state(ONE_AGENT)).unwrap();
        // Gone without unlocking, as a killed process or a cancelled job.
    }
    let mut next = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(diagnostic(next.lock(other())), locked_by(&record()));
    assert_eq!(
        next.force_unlock("3f9a1c07b2de").map(|done| done.lock),
        Ok(Some(record()))
    );
    assert_eq!(next.lock(other()), Ok(Vec::new()));
    // It starts from what the interrupted run saved last.
    let snapshot = next.read().unwrap();
    assert_eq!(snapshot.bytes, ONE_AGENT.as_bytes());
}

#[test]
fn saves_nothing_once_unlocked_and_locks_only_with_an_id() {
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), true);
    assert_eq!(
        store.lock(LockInfo {
            id: None,
            ..record()
        }),
        Err(Error::Message("a lock record needs an id".into()))
    );
    // An id that isn't a lock id couldn't be named by --force-unlock either.
    assert_eq!(
        store.lock(LockInfo {
            id: Some("--all".into()),
            ..record()
        }),
        Err(Error::Message("a lock record needs an id".into()))
    );
    assert_eq!(git.calls(), Vec::<Vec<String>>::new());
    lock_and_read(&mut store);
    assert_eq!(store.unlock(), Ok(Vec::new()));
    let calls = git.calls().len();
    assert_eq!(
        store.save(&state(ONE_AGENT)),
        Err(Error::Message("state saved without a lock".into()))
    );
    assert_eq!(store.unlock(), Ok(Vec::new()));
    assert_eq!(git.calls().len(), calls);
}

#[test]
fn shows_a_lock_someone_holds_only_through_its_safe_values() {
    let fixture = GitFixture::new();
    for (lock, expected) in [
        (
            LockInfo {
                command: "apply\u{1b}[2J; rm -rf".into(),
                who: Some("ghp_\u{200b}abcdefghijklmnopqrstuvwxyz0123456789".into()),
                when: Some("yesterday".into()),
                ..record()
            },
            locked(
                "another command is using the state on origin, for an unknown user (lock 3f9a1c07b2de)",
                "wait for it to finish, or if that run was interrupted, rerun with --force-unlock 3f9a1c07b2de",
            ),
        ),
        (
            LockInfo {
                id: Some("--upload-pack=touch owned".into()),
                who: Some("bob\u{202e}@ci".into()),
                ..record()
            },
            locked(
                "escadre apply is using the state on origin, for bob@ci since 2026-11-10 14:03 UTC",
                DELETE_BY_HAND,
            ),
        ),
    ] {
        push_lock(&fixture, &lock);
        let mut store = store_in(&fixture.work, fixture.spawn(), false);
        assert_eq!(diagnostic(store.lock(other())), expected, "{lock:?}");
    }
}

#[test]
fn writes_who_into_the_lock_and_save_commits_only_as_shown() {
    let fixture = GitFixture::new();
    let mut store = store_in(&fixture.work, fixture.spawn(), true);
    let lock = LockInfo {
        who: Some("alice\nConfig: other/escadre.yaml".into()),
        ..record()
    };
    assert_eq!(store.lock(lock), Ok(Vec::new()));
    let held = on_origin(&fixture, L).unwrap();
    assert_eq!(
        message_of(&fixture, &held),
        "escadre lock 3f9a1c07b2de\n\nWho: aliceConfig: other/escadre.yaml\n"
    );
    assert_eq!(
        lock_json(&fixture),
        LockInfo {
            who: Some("aliceConfig: other/escadre.yaml".into()),
            ..record()
        }
        .to_json()
    );
    store.read().unwrap();
    store.save(&state(ONE_AGENT)).unwrap();
    store.unlock().unwrap();
    let commit = on_origin(&fixture, S).unwrap();
    assert_eq!(
        message_of(&fixture, &commit),
        format!(
            "escadre apply\n\nWho: aliceConfig: other/escadre.yaml\nLock: 3f9a1c07b2de\nConfig: escadre.yaml\nSource: {}\n",
            head(&fixture)
        )
    );
    // One that looks like a secret reaches the remote only as `an unknown user`, in the
    // trailers and in lock.json alike.
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    let lock = LockInfo {
        who: Some("ghp_abcdefghijklmnopqrstuvwxyz0123456789".into()),
        ..record()
    };
    assert_eq!(store.lock(lock), Ok(Vec::new()));
    let held = on_origin(&fixture, L).unwrap();
    assert_eq!(
        message_of(&fixture, &held),
        "escadre lock 3f9a1c07b2de\n\nWho: an unknown user\n"
    );
    assert_eq!(
        lock_json(&fixture),
        LockInfo {
            who: Some("an unknown user".into()),
            ..record()
        }
        .to_json()
    );
    store.read().unwrap();
    store.save(&state(EVERY_FIELD)).unwrap();
    let commit = on_origin(&fixture, S).unwrap();
    assert!(
        message_of(&fixture, &commit).contains("\nWho: an unknown user\n"),
        "{}",
        message_of(&fixture, &commit)
    );
}

#[test]
fn a_push_summary_is_shown_without_hidden_characters_or_credentials() {
    let summary =
        "[remote rejected] (\u{1b}[31mdenied\u{202e} by https://bot:SECRET@example.com/x)";
    let shown = "[remote rejected] ([31mdenied by https://***@example.com/x)";
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    let mut store = store_in(&fixture.work, git.clone(), true);
    lock_and_read(&mut store);
    git.answer(&["push"], 1, porcelain('!', S, summary));
    assert_eq!(
        diagnostic(store.save(&state(ONE_AGENT))),
        git_failed(&format!("can't save the state to origin: {shown}"))
    );
    git.answer(&["push"], 1, porcelain('!', L, summary));
    assert_eq!(diagnostic(store.unlock()), unlock_failed(shown));
    // Refused twice with no lock there.
    let fixture = GitFixture::new();
    let git = recording(&fixture);
    git.answer(&["push"], 1, porcelain('!', L, summary));
    git.answer(&["push"], 2, porcelain('!', L, summary));
    assert_eq!(
        diagnostic(store_in(&fixture.work, git.clone(), false).lock(record())),
        git_failed(&format!("can't lock the state on origin: {shown}"))
    );
}

#[test]
fn an_object_id_git_prints_that_isnt_one_is_never_passed_on() {
    for args in [
        &["rev-parse", "--verify"][..],
        &["hash-object"],
        &["mktree"],
        &["commit-tree"],
    ] {
        let fixture = GitFixture::new();
        let git = recording(&fixture);
        let out = GitOutput {
            code: 0,
            stdout: b"--upload-pack=touch owned\n".to_vec(),
            stderr: String::new(),
        };
        git.answer(args, 1, out);
        assert_eq!(
            diagnostic(store_in(&fixture.work, git.clone(), false).lock(record())),
            git_failed(&format!(
                "can't lock the state on origin: git {} printed an unexpected object id",
                args[0]
            )),
            "{args:?}"
        );
        let calls = git.calls();
        assert!(calls.last().unwrap().starts_with(&call(args)), "{calls:?}");
        assert_eq!(on_origin(&fixture, L), None);
    }
}

#[test]
fn a_store_taking_the_state_over_starts_a_missing_one_without_state_none() {
    let fixture = GitFixture::new();
    let mut store = store_in(&fixture.work, fixture.spawn(), false).taking_over();
    let snapshot = lock_and_read(&mut store);
    assert_eq!(
        (snapshot.state, snapshot.bytes, snapshot.diagnostics),
        (State::empty(), Vec::new(), Vec::new())
    );
    store.save(&state(ONE_AGENT)).unwrap();
    assert_eq!(store.unlock(), Ok(Vec::new()));
    assert_eq!(
        fixture.git(&fixture.origin, &["log", "--format=%P", S]),
        "\n"
    );
}

#[test]
fn a_store_taking_the_state_over_replaces_a_moved_or_unreadable_state() {
    let fixture = GitFixture::new();
    push_state(&fixture, ONE_AGENT, "old/escadre.yaml");
    let mut store = store_in(&fixture.work, fixture.spawn(), false).taking_over();
    let snapshot = lock_and_read(&mut store);
    assert_eq!(
        (snapshot.state, snapshot.diagnostics),
        (state(ONE_AGENT), Vec::new())
    );
    store.save(&State::empty()).unwrap();
    store.unlock().unwrap();
    let replaced = on_origin(&fixture, S).unwrap();
    assert!(message_of(&fixture, &replaced).contains("\nConfig: escadre.yaml\n"));
    // A state that isn't JSON, or a commit without state.json, reads as an empty state whose
    // bytes are whatever was there, and is replaced on top of it.
    for (name, content) in [
        ("state.json", &b"{ not json"[..]),
        ("notes.md", &b"x\n"[..]),
    ] {
        let bad = push_file(
            &fixture,
            S,
            name,
            content,
            &saved("escadre.yaml", &head(&fixture)),
        );
        let mut store = store_in(&fixture.work, fixture.spawn(), false).taking_over();
        let snapshot = lock_and_read(&mut store);
        let bytes = if name == "state.json" {
            content.to_vec()
        } else {
            Vec::new()
        };
        assert_eq!(
            (snapshot.state, snapshot.bytes, snapshot.diagnostics),
            (State::empty(), bytes, Vec::new()),
            "{name}"
        );
        store.save(&state(ONE_AGENT)).unwrap();
        store.unlock().unwrap();
        assert_eq!(
            fixture
                .git(&fixture.origin, &["log", "-1", "--format=%P", S])
                .trim_end(),
            bad
        );
    }
    // A newer Escadre's state, or another file's, is still refused.
    push_state(&fixture, "{\"version\": 2, \"agents\": {}}", "escadre.yaml");
    let mut store = store_in(&fixture.work, fixture.spawn(), false).taking_over();
    store.lock(record()).unwrap();
    assert_eq!(diagnostic(store.read()).code, "state/version");
    store.unlock().unwrap();
}
