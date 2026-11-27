//! Source commits (M9 spec §7.5, DECISIONS 29): a locking command acts only from a committed
//! checkout on a branch with its full history, and only on a shared state saved from a commit in
//! its own history. Reading commands warn when they can tell without fetching.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::git::{GitFixture, RecordingGit};
use escadre_core::{
    GitOutput, GitRunner, GitStore, LoadedConfig, LockInfo, SpawnGit, State, StateStore,
    config_files, load_config,
};
use escadre_provider::{Diagnostic, Error, Result, Severity};

const S: &str = "refs/escadre/state";

const ONE_AGENT: &str = r#"{
  "version": 1,
  "agents": {
    "reviewer": {
      "provider": "claude-code",
      "rights": {
        "allow": [],
        "ask": [],
        "deny": []
      },
      "resources": {}
    }
  }
}
"#;

const TWO_AGENTS: &str = r#"{
  "version": 1,
  "agents": {
    "reviewer": {
      "provider": "claude-code",
      "rights": {
        "allow": [],
        "ask": [],
        "deny": []
      },
      "resources": {}
    },
    "triager": {
      "provider": "claude-code",
      "rights": {
        "allow": [],
        "ask": [],
        "deny": []
      },
      "resources": {}
    }
  }
}
"#;

const REVIEWER: &str =
    "agents:\n  reviewer:\n    provider: claude-code\n    role: ./roles/reviewer.md\n";

const COMMIT_IT: &str = "commit and push it, then rerun";
const COMMIT_THEM: &str = "commit and push them, then rerun";

fn state(json: &str) -> State {
    serde_json::from_str(json).unwrap()
}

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

/// The store of `escadre.yaml` in `dir` on `origin`, with the default prefix.
fn store_in<R: GitRunner>(dir: &Path, run: R, init: bool) -> GitStore<R> {
    GitStore::new(dir, "escadre.yaml", "origin", "refs/escadre", init, run)
}

fn recording_in(fixture: &GitFixture, dir: &Path) -> Arc<RecordingGit<SpawnGit>> {
    Arc::new(RecordingGit::new(fixture.spawn_in(dir)))
}

/// Writes each `(path, content)` under `dir`, creating directories.
fn write(dir: &Path, files: &[(&str, &str)]) {
    for (path, content) in files {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
}

/// `dir/escadre.yaml`, loaded.
fn config_in(dir: &Path) -> LoadedConfig {
    let loaded = load_config(&dir.join("escadre.yaml"), "escadre.yaml");
    loaded.config.expect("the test config loads")
}

/// `check_checkout` with the files `dir`'s config reads.
fn check<R: GitRunner>(store: &mut GitStore<R>, dir: &Path) -> Result<()> {
    store.check_checkout(&config_files(&config_in(dir)))
}

/// Every ref on `origin` with its oid: what a refused run must leave as it was.
fn origin_refs(fixture: &GitFixture) -> String {
    fixture.git(&fixture.origin, &["for-each-ref"])
}

fn on_origin(fixture: &GitFixture, refname: &str) -> Option<String> {
    let out = fixture.git(
        &fixture.origin,
        &["for-each-ref", "--format=%(objectname)", refname],
    );
    let oid = out.trim_end();
    (!oid.is_empty()).then(|| oid.to_string())
}

fn head(fixture: &GitFixture, dir: &Path) -> String {
    fixture
        .git(dir, &["rev-parse", "HEAD"])
        .trim_end()
        .to_string()
}

/// A clone of `origin` named `name` next to `work`, made with `args` (`--depth 1`, say).
fn clone(fixture: &GitFixture, name: &str, args: &[&str]) -> PathBuf {
    let root = fixture.dir.path().canonicalize().unwrap();
    // Through a URL, so the clone gets only what it asks for.
    let origin = format!("file://{}", fixture.origin.display());
    let mut clone = vec!["clone", "-q"];
    clone.extend(args);
    clone.extend([origin.as_str(), name]);
    fixture.git(&root, &clone);
    root.join(name)
}

/// Saves `json` as the shared state from `dir`'s checkout, as an apply there does: lock, read,
/// save, unlock. Returns `dir`'s `HEAD`, the save's `Source`.
fn save_from(fixture: &GitFixture, dir: &Path, json: &str) -> String {
    let init = on_origin(fixture, S).is_none();
    let mut store = store_in(dir, fixture.spawn_in(dir), init);
    store.lock(record()).unwrap();
    store.read().unwrap();
    store.save(&state(json)).unwrap();
    store.unlock().unwrap();
    head(fixture, dir)
}

/// `work` on a new branch `feature` with one commit, pushed, the state saved from there, and
/// `work` back on `main`. Returns the branch's commit, the state's `Source`.
fn save_from_a_branch(fixture: &GitFixture) -> String {
    fixture.git(&fixture.work, &["checkout", "-q", "-b", "feature"]);
    write(&fixture.work, &[("notes.md", "a branch\n")]);
    fixture.commit(&fixture.work, "Try a branch");
    fixture.git(&fixture.work, &["push", "-q", "origin", "feature"]);
    let source = save_from(fixture, &fixture.work, ONE_AGENT);
    fixture.git(&fixture.work, &["checkout", "-q", "main"]);
    source
}

/// What `apply` does before it plans: lock, read, check the source, then unlock.
fn check_under_lock(fixture: &GitFixture, dir: &Path) -> Result<()> {
    let mut store = store_in(dir, fixture.spawn_in(dir), false);
    store.lock(record()).unwrap();
    let snapshot = store.read().unwrap();
    let checked = store.check_source(&snapshot);
    assert_eq!(store.unlock(), Ok(Vec::new()));
    checked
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

fn g5(oid: &str) -> Vec<String> {
    call(&["cat-file", "-e", &format!("{oid}^{{commit}}")])
}

fn g6(oid: &str) -> Vec<String> {
    call(&[
        "fetch",
        "--no-tags",
        "--no-write-fetch-head",
        "--no-recurse-submodules",
        "--quiet",
        "origin",
        oid,
    ])
}

fn g8(oid: &str) -> Vec<String> {
    call(&["cat-file", "blob", &format!("{oid}:state.json")])
}

fn g15(paths: &[&str]) -> Vec<String> {
    let mut args = call(&[
        "status",
        "--porcelain=v1",
        "-z",
        "--untracked-files=all",
        "--ignored=matching",
        "--",
    ]);
    args.extend(paths.iter().map(|path| format!(":(literal){path}")));
    args
}

/// The index check after G15: every real path read, from the top level, with its tag
/// (DECISIONS 146 (b), 147 (b) and (d)).
fn ls_files(paths: &[&str]) -> Vec<String> {
    let mut args = call(&[
        "ls-files",
        "-z",
        "-v",
        "--full-name",
        "--error-unmatch",
        "--",
    ]);
    args.extend(paths.iter().map(|path| format!(":(top,literal){path}")));
    args
}

fn g16() -> Vec<String> {
    call(&["symbolic-ref", "-q", "HEAD"])
}

fn g18(oid: &str) -> Vec<String> {
    call(&["merge-base", "--is-ancestor", oid, "HEAD"])
}

fn diagnostic<T: std::fmt::Debug>(result: Result<T>) -> Diagnostic {
    match result {
        Err(Error::Diagnostic(diagnostic)) => *diagnostic,
        other => panic!("expected a diagnostic, got {other:?}"),
    }
}

fn state_error(code: &str, message: &str, fix: &str) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_path(vec!["state".into()])
}

/// `state/dirty` with `message`; a message naming more than one file says to commit them.
fn dirty(message: &str) -> Diagnostic {
    let fix = match message.contains(" more aren't committed") {
        true => COMMIT_THEM,
        false => COMMIT_IT,
    };
    state_error("state/dirty", message, fix)
}

fn outside_repo(path: &str) -> Diagnostic {
    state_error(
        "state/outside-repo",
        &format!("{path} is outside the repository, so no commit holds it"),
        "move it into the repository",
    )
}

/// `state/ahead` for a state `alice@laptop` saved with `escadre apply` from `source`, as locking
/// commands refuse it.
fn ahead(source: &str) -> Diagnostic {
    ahead_by(source, "alice@laptop, escadre apply")
}

fn ahead_by(source: &str, by: &str) -> Diagnostic {
    let short = &source[..7];
    state_error(
        "state/ahead",
        &format!(
            "the state on origin was last saved from commit {short} ({by}), which isn't in this checkout's history"
        ),
        &format!(
            "pull or merge {short} first, then rerun; if it will never land, take the state over with escadre state push"
        ),
    )
}

/// `state/ahead` as reading commands warn it: the same text.
fn ahead_warning(source: &str) -> Diagnostic {
    Diagnostic {
        severity: Severity::Warning,
        ..ahead(source)
    }
}

fn no_source() -> Diagnostic {
    state_error(
        "state/no-source",
        "the state on origin doesn't say which commit it was saved from",
        "take it over with escadre state push from a checkout of main",
    )
}

#[test]
fn lists_the_config_file_each_role_and_every_skill_file_once_in_config_order() {
    let dir = tempfile::TempDir::new().unwrap();
    let fleet = dir.path().join("fleet");
    write(
        dir.path(),
        &[
            (
                "fleet/escadre.yaml",
                "agents:
  reviewer:
    provider: claude-code
    role: ./roles/reviewer.md
    skills: [./skills/triage, ../shared/skills/lint]
  triager:
    provider: claude-code
    role: roles/../roles/reviewer.md
    skills: [skills/triage/]
  helper:
    provider: claude-code
    role: ../shared/roles/x.md
    skills: [~/skills/mine]
  ops:
    provider: claude-code
    role: /etc/escadre/ops.md
",
            ),
            ("fleet/roles/reviewer.md", "Review.\n"),
            ("fleet/skills/triage/SKILL.md", "# Triage\n"),
            ("fleet/skills/triage/refs/b.md", "b\n"),
            ("fleet/skills/triage/a.md", "a\n"),
            // `read_skill` skips dot files, so they aren't config.
            ("fleet/skills/triage/.notes.md", "notes\n"),
            ("fleet/skills/triage/.drafts/c.md", "c\n"),
            ("shared/skills/lint/SKILL.md", "# Lint\n"),
            ("shared/roles/x.md", "X.\n"),
        ],
    );
    assert_eq!(
        config_files(&config_in(&fleet)),
        [
            "escadre.yaml",
            "roles/reviewer.md",
            "skills/triage/SKILL.md",
            "skills/triage/a.md",
            "skills/triage/refs/b.md",
            "../shared/skills/lint/SKILL.md",
            "../shared/roles/x.md",
            "~/skills/mine",
            "/etc/escadre/ops.md",
        ]
        .map(PathBuf::from)
    );
}

#[test]
fn owners_audiences_people_and_the_state_backend_name_no_file() {
    let dir = tempfile::TempDir::new().unwrap();
    write(
        dir.path(),
        &[
            (
                "escadre.yaml",
                r#"state:
  backend: git
people:
  "@alice":
    slack: U012ABCDEF
agents:
  reviewer:
    provider: claude-code
    owner: "@alice"
    audience: private
    role: ./roles/reviewer.md
    skills: [./skills/triage]
"#,
            ),
            ("roles/reviewer.md", "Review.\n"),
            ("skills/triage/SKILL.md", "# Triage\n"),
        ],
    );
    assert_eq!(
        config_files(&config_in(dir.path())),
        [
            "escadre.yaml",
            "roles/reviewer.md",
            "skills/triage/SKILL.md"
        ]
        .map(PathBuf::from)
    );
}

#[test]
fn checks_that_every_config_file_is_committed_on_a_branch_with_its_full_history() {
    let fixture = GitFixture::new();
    write(
        &fixture.work,
        &[
            (
                "escadre.yaml",
                "agents:\n  reviewer:\n    provider: claude-code\n    role: ./roles/reviewer.md\n    skills: [./skills/triage]\n",
            ),
            ("roles/reviewer.md", "Review.\n"),
            ("skills/triage/SKILL.md", "# Triage\n"),
        ],
    );
    fixture.commit(&fixture.work, "Add the reviewer");
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(check(&mut store, &fixture.work), Ok(()));
    let mut expected = g1_to_g3();
    expected.extend([
        g15(&[
            "escadre.yaml",
            "roles/reviewer.md",
            "skills/triage/SKILL.md",
        ]),
        ls_files(&[
            "escadre.yaml",
            "roles/reviewer.md",
            "skills/triage/SKILL.md",
        ]),
        g16(),
    ]);
    assert_eq!(git.calls(), expected);
}

#[test]
fn a_modified_staged_untracked_or_ignored_role_file_is_state_dirty() {
    for case in ["modified", "staged", "untracked", "ignored"] {
        let fixture = GitFixture::new();
        let ignore = match case {
            "ignored" => "roles/reviewer.md\n",
            _ => "",
        };
        write(
            &fixture.work,
            &[("escadre.yaml", REVIEWER), (".gitignore", ignore)],
        );
        // Untracked and ignored ones were never committed.
        if matches!(case, "modified" | "staged") {
            write(&fixture.work, &[("roles/reviewer.md", "Review.\n")]);
        }
        fixture.commit(&fixture.work, "Add the reviewer");
        write(&fixture.work, &[("roles/reviewer.md", "Review harder.\n")]);
        if case == "staged" {
            fixture.git(&fixture.work, &["add", "roles/reviewer.md"]);
        }
        let refs = origin_refs(&fixture);
        let mut store = store_in(&fixture.work, fixture.spawn(), false);
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            dirty(
                "roles/reviewer.md isn't committed, so the state couldn't name the commit it came from"
            ),
            "{case}"
        );
        assert_eq!(origin_refs(&fixture), refs, "{case}");
    }
}

#[test]
fn names_the_first_file_that_isnt_committed_in_config_order_and_how_many_more() {
    let fixture = GitFixture::new();
    write(
        &fixture.work,
        &[
            (
                "escadre.yaml",
                "agents:\n  zeta:\n    provider: claude-code\n    role: ./roles/zeta.md\n  alpha:\n    provider: claude-code\n    role: ./roles/alpha.md\n    skills: [./skills/new]\n",
            ),
            ("roles/zeta.md", "Zeta.\n"),
            ("roles/alpha.md", "Alpha.\n"),
            (".gitignore", "skills/new/\n"),
        ],
    );
    fixture.commit(&fixture.work, "Add zeta and alpha");
    // git lists the ignored directory once, as `skills/new/`; both its files count.
    write(
        &fixture.work,
        &[
            ("roles/zeta.md", "Zeta, changed.\n"),
            ("skills/new/SKILL.md", "# New\n"),
            ("skills/new/notes.md", "notes\n"),
        ],
    );
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        dirty(
            "roles/zeta.md and 2 more aren't committed, so the state couldn't name the commit it came from"
        )
    );
    std::fs::remove_dir_all(fixture.work.join("skills")).unwrap();
    write(&fixture.work, &[("roles/alpha.md", "Alpha, changed.\n")]);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        dirty(
            "roles/zeta.md and 1 more aren't committed, so the state couldn't name the commit it came from"
        )
    );
}

#[test]
fn leaves_env_and_the_escadre_directory_out_of_the_check() {
    let fixture = GitFixture::new();
    write(
        &fixture.work,
        &[
            ("escadre.yaml", REVIEWER),
            ("roles/reviewer.md", "Review.\n"),
            (".gitignore", ".env\n"),
        ],
    );
    fixture.commit(&fixture.work, "Add the reviewer");
    write(
        &fixture.work,
        &[
            (".env", "SLACK_BOT_TOKEN=xoxb-1\n"),
            (".escadre/state.json", "{}\n"),
            (".escadre/state.lock", "{}\n"),
            ("notes.md", "not config\n"),
        ],
    );
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(check(&mut store, &fixture.work), Ok(()));
}

#[test]
fn a_config_file_outside_the_repository_is_state_outside_repo() {
    for (role, written) in [
        ("../shared/roles/x.md", "../shared/roles/x.md"),
        ("./../shared/roles/x.md", "../shared/roles/x.md"),
        ("~/roles/x.md", "~/roles/x.md"),
    ] {
        let fixture = GitFixture::new();
        write(
            fixture.dir.path(),
            &[("shared/roles/x.md", "X.\n"), ("home/roles/x.md", "X.\n")],
        );
        let yaml = format!("agents:\n  helper:\n    provider: claude-code\n    role: {role}\n");
        write(&fixture.work, &[("escadre.yaml", yaml.as_str())]);
        fixture.commit(&fixture.work, "Add the helper");
        let refs = origin_refs(&fixture);
        let git = recording_in(&fixture, &fixture.work);
        let mut store = store_in(&fixture.work, git.clone(), false);
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            outside_repo(written),
            "{role}"
        );
        // Refused before git is asked about it.
        assert_eq!(git.calls(), g1_to_g3(), "{role}");
        assert_eq!(origin_refs(&fixture), refs, "{role}");
    }
}

#[test]
fn checks_files_above_the_config_directory_that_are_in_the_repository() {
    let fixture = GitFixture::new();
    let us = fixture.work.join("fleets/us");
    write(
        &fixture.work,
        &[
            (
                "fleets/us/escadre.yaml",
                "agents:\n  helper:\n    provider: claude-code\n    role: ../shared/roles/x.md\n",
            ),
            ("fleets/shared/roles/x.md", "X.\n"),
        ],
    );
    fixture.commit(&fixture.work, "Add the US fleet");
    let git = recording_in(&fixture, &us);
    let mut store = store_in(&us, git.clone(), false);
    assert_eq!(check(&mut store, &us), Ok(()));
    assert_eq!(
        git.calls()[3],
        g15(&["escadre.yaml", "../shared/roles/x.md"])
    );
    assert_eq!(
        git.calls()[4],
        ls_files(&["fleets/us/escadre.yaml", "fleets/shared/roles/x.md"])
    );
    // git names it from the top level; the message names it as escadre.yaml does.
    write(
        &fixture.work,
        &[("fleets/shared/roles/x.md", "X, changed.\n")],
    );
    assert_eq!(
        diagnostic(check(&mut store, &us)),
        dirty(
            "../shared/roles/x.md isn't committed, so the state couldn't name the commit it came from"
        )
    );
}

#[test]
fn a_detached_head_is_state_detached() {
    let fixture = GitFixture::new();
    fixture.git(&fixture.work, &["checkout", "-q", "--detach"]);
    let refs = origin_refs(&fixture);
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        state_error(
            "state/detached",
            "HEAD is detached, so this checkout isn't on a branch",
            "switch to the branch you apply from, for example git switch main",
        )
    );
    let mut expected = g1_to_g3();
    expected.extend([g15(&["escadre.yaml"]), ls_files(&["escadre.yaml"]), g16()]);
    assert_eq!(git.calls(), expected);
    assert_eq!(origin_refs(&fixture), refs);
}

#[test]
fn a_shallow_clone_refuses_to_lock_and_still_reads() {
    let fixture = GitFixture::new();
    let source = save_from(&fixture, &fixture.work, ONE_AGENT);
    let shallow = clone(&fixture, "shallow", &["--depth", "1"]);
    let refs = origin_refs(&fixture);
    let git = recording_in(&fixture, &shallow);
    let mut store = store_in(&shallow, git.clone(), false);
    assert_eq!(
        diagnostic(check(&mut store, &shallow)),
        state_error(
            "state/shallow",
            "this checkout is shallow, so Escadre can't check which commits the state came from",
            "fetch the full history with git fetch --unshallow (actions/checkout: fetch-depth: 0)",
        )
    );
    assert_eq!(origin_refs(&fixture), refs);
    // A reading command still gets the state, and doesn't check its source on a cut history.
    let snapshot = store.read().unwrap();
    assert_eq!(
        (
            snapshot.state,
            snapshot.source.as_deref(),
            snapshot.diagnostics
        ),
        (state(ONE_AGENT), Some(source.as_str()), vec![])
    );
    let calls = git.calls();
    assert!(!calls.contains(&g5(&source)), "{calls:?}");
    assert!(
        !calls.iter().any(|call| call[0] == "merge-base"),
        "{calls:?}"
    );
}

#[test]
fn runs_the_three_checkout_checks_in_order() {
    let fixture = GitFixture::new();
    let shallow = clone(&fixture, "shallow", &["--depth", "1"]);
    fixture.git(&shallow, &["checkout", "-q", "--detach"]);
    write(&shallow, &[("escadre.yaml", "agents: {}\n# changed\n")]);
    let mut store = store_in(&shallow, fixture.spawn_in(&shallow), false);
    assert_eq!(diagnostic(check(&mut store, &shallow)).code, "state/dirty");
    fixture.git(&shallow, &["checkout", "-q", "--", "escadre.yaml"]);
    assert_eq!(
        diagnostic(check(&mut store, &shallow)).code,
        "state/detached"
    );
    fixture.git(&shallow, &["checkout", "-q", "main"]);
    assert_eq!(
        diagnostic(check(&mut store, &shallow)).code,
        "state/shallow"
    );
}

#[test]
fn a_state_saved_from_a_branch_main_doesnt_have_is_state_ahead() {
    let fixture = GitFixture::new();
    let source = save_from_a_branch(&fixture);
    let saved = on_origin(&fixture, S);
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(check(&mut store, &fixture.work), Ok(()));
    store.lock(record()).unwrap();
    let snapshot = store.read().unwrap();
    assert_eq!(snapshot.source.as_deref(), Some(source.as_str()));
    let before = git.calls().len();
    assert_eq!(diagnostic(store.check_source(&snapshot)), ahead(&source));
    assert_eq!(git.calls()[before..], [g5(&source), g18(&source)]);
    assert_eq!(store.unlock(), Ok(Vec::new()));
    assert_eq!(on_origin(&fixture, S), saved);
}

#[test]
fn fetches_a_source_this_clone_lacks_before_checking_it() {
    let fixture = GitFixture::new();
    let source = save_from_a_branch(&fixture);
    let main = clone(
        &fixture,
        "main-only",
        &["--single-branch", "--branch", "main"],
    );
    let refs = fixture.git(&main, &["for-each-ref"]);
    let git = recording_in(&fixture, &main);
    let mut store = store_in(&main, git.clone(), false);
    store.lock(record()).unwrap();
    let snapshot = store.read().unwrap();
    let before = git.calls().len();
    assert_eq!(diagnostic(store.check_source(&snapshot)), ahead(&source));
    assert_eq!(
        git.calls()[before..],
        [g5(&source), g6(&source), g18(&source)]
    );
    store.unlock().unwrap();
    // Objects only: no ref, no FETCH_HEAD.
    assert_eq!(fixture.git(&main, &["for-each-ref"]), refs);
    assert!(!main.join(".git/FETCH_HEAD").exists());
}

#[test]
fn a_source_origin_doesnt_have_is_state_unknown_source() {
    let fixture = GitFixture::new();
    write(&fixture.work, &[("notes.md", "never pushed\n")]);
    fixture.commit(&fixture.work, "Keep this local");
    let source = save_from(&fixture, &fixture.work, ONE_AGENT);
    let fresh = clone(&fixture, "fresh", &[]);
    let saved = on_origin(&fixture, S);
    let git = recording_in(&fixture, &fresh);
    let mut store = store_in(&fresh, git.clone(), false);
    store.lock(record()).unwrap();
    let snapshot = store.read().unwrap();
    let before = git.calls().len();
    let short = &source[..7];
    assert_eq!(
        diagnostic(store.check_source(&snapshot)),
        state_error(
            "state/unknown-source",
            &format!(
                "the state on origin was last saved from commit {short}, which origin doesn't have"
            ),
            "push that commit, or take the state over with escadre state push",
        )
    );
    assert_eq!(git.calls()[before..], [g5(&source), g6(&source)]);
    store.unlock().unwrap();
    assert_eq!(on_origin(&fixture, S), saved);
}

#[test]
fn a_state_commit_that_names_no_source_commit_is_state_no_source() {
    let fixture = GitFixture::new();
    let hand_made = fixture.file_commit(
        &fixture.work,
        "state.json",
        ONE_AGENT.as_bytes(),
        None,
        "Restore the state\n",
    );
    fixture.push_ref(&fixture.work, &hand_made, S);
    assert_eq!(
        diagnostic(check_under_lock(&fixture, &fixture.work)),
        no_source()
    );
    assert_eq!(on_origin(&fixture, S), Some(hand_made));
    // A `Source` that isn't a full commit id counts as none, and never reaches git: reading
    // checks nothing, locking refuses without a call.
    let head = head(&fixture, &fixture.work);
    for source in [
        "HEAD".to_string(),
        "--upload-pack=touch owned".into(),
        head[..7].to_string(),
        head.to_uppercase(),
        format!("{head} {head}"),
    ] {
        let message = format!("escadre apply\n\nWho: alice@laptop\nSource: {source}\n");
        let oid = fixture.file_commit(
            &fixture.work,
            "state.json",
            ONE_AGENT.as_bytes(),
            None,
            &message,
        );
        fixture.push_ref(&fixture.work, &oid, S);
        let git = recording_in(&fixture, &fixture.work);
        let mut store = store_in(&fixture.work, git.clone(), false);
        let snapshot = store.read().unwrap();
        assert_eq!(
            (snapshot.source.as_deref(), snapshot.diagnostics),
            (Some(source.as_str()), vec![])
        );
        assert_eq!(git.calls().last(), Some(&g8(&oid)), "{source}");
        store.lock(record()).unwrap();
        let snapshot = store.read().unwrap();
        let before = git.calls().len();
        assert_eq!(diagnostic(store.check_source(&snapshot)), no_source());
        assert_eq!(git.calls().len(), before, "{source}");
        store.unlock().unwrap();
    }
}

#[test]
fn names_who_saved_the_state_and_with_which_command() {
    let fixture = GitFixture::new();
    let source = save_from_a_branch(&fixture);
    for (message, by) in [
        (
            format!(
                "escadre destroy\n\nWho: ci (https://github.com/acme/agents/actions/runs/1)\nLock: 9b20c4d17e55\nConfig: escadre.yaml\nSource: {source}\n"
            ),
            "ci (https://github.com/acme/agents/actions/runs/1), escadre destroy",
        ),
        (
            format!("Restore the state\n\nSource: {source}\n"),
            "an unknown user, Restore the state",
        ),
    ] {
        let oid = fixture.file_commit(
            &fixture.work,
            "state.json",
            ONE_AGENT.as_bytes(),
            None,
            &message,
        );
        fixture.push_ref(&fixture.work, &oid, S);
        assert_eq!(
            diagnostic(check_under_lock(&fixture, &fixture.work)),
            ahead_by(&source, by)
        );
    }
}

#[test]
fn a_merge_of_the_branch_lifts_state_ahead_and_a_squash_merge_doesnt() {
    let fixture = GitFixture::new();
    let source = save_from_a_branch(&fixture);
    fixture.git(&fixture.work, &["merge", "-q", "--squash", "feature"]);
    fixture.commit(&fixture.work, "Squash the branch");
    assert_eq!(
        diagnostic(check_under_lock(&fixture, &fixture.work)),
        ahead(&source)
    );
    fixture.git(
        &fixture.work,
        &[
            "-c",
            "user.name=Escadre Test",
            "-c",
            "user.email=test@example.com",
            "merge",
            "-q",
            "--no-edit",
            "feature",
        ],
    );
    assert_eq!(check_under_lock(&fixture, &fixture.work), Ok(()));
    let snapshot = store_in(&fixture.work, fixture.spawn(), false)
        .read()
        .unwrap();
    assert_eq!(snapshot.diagnostics, []);
}

#[test]
fn a_save_from_main_takes_over_a_state_saved_ahead_of_it() {
    let fixture = GitFixture::new();
    let source = save_from_a_branch(&fixture);
    assert_eq!(
        diagnostic(check_under_lock(&fixture, &fixture.work)),
        ahead(&source)
    );
    // What `state push` does: lock, read, save, without checking the source.
    let main = save_from(&fixture, &fixture.work, TWO_AGENTS);
    assert_ne!(main, source);
    assert_eq!(check_under_lock(&fixture, &fixture.work), Ok(()));
}

#[test]
fn checks_nothing_when_there_is_no_state_yet() {
    let fixture = GitFixture::new();
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), true);
    store.lock(record()).unwrap();
    let snapshot = store.read().unwrap();
    let before = git.calls().len();
    assert_eq!(store.check_source(&snapshot), Ok(()));
    assert_eq!(git.calls().len(), before);
    store.unlock().unwrap();
}

#[test]
fn reading_warns_state_ahead_when_the_source_commit_is_here() {
    let fixture = GitFixture::new();
    let source = save_from_a_branch(&fixture);
    let git = recording_in(&fixture, &fixture.work);
    let snapshot = store_in(&fixture.work, git.clone(), false).read().unwrap();
    assert_eq!(snapshot.diagnostics, [ahead_warning(&source)]);
    let calls = git.calls();
    assert_eq!(calls[calls.len() - 2..], [g5(&source), g18(&source)]);
}

#[test]
fn reading_never_fetches_a_source_commit_to_check_it() {
    let fixture = GitFixture::new();
    let source = save_from_a_branch(&fixture);
    let main = clone(
        &fixture,
        "main-only",
        &["--single-branch", "--branch", "main"],
    );
    let git = recording_in(&fixture, &main);
    let snapshot = store_in(&main, git.clone(), false).read().unwrap();
    assert_eq!(snapshot.diagnostics, []);
    let calls = git.calls();
    assert_eq!(calls.last(), Some(&g5(&source)));
    assert!(!calls.contains(&g6(&source)), "{calls:?}");
}

#[test]
fn a_check_git_cant_answer_fails_closed() {
    let fixture = GitFixture::new();
    for (args, expected) in [
        (
            &["status"][..],
            "can't lock the state on origin: unable to read the index",
        ),
        (
            &["ls-files"][..],
            "can't lock the state on origin: unable to read the index",
        ),
        (
            &["symbolic-ref"][..],
            "can't lock the state on origin: unable to read the index",
        ),
    ] {
        let git = recording_in(&fixture, &fixture.work);
        git.fail(args, 1, 128, "fatal: unable to read the index\n");
        let mut store = store_in(&fixture.work, git.clone(), false);
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            state_error(
                "state/git-failed",
                expected,
                "check that git ls-remote origin works in this directory"
            ),
            "{args:?}"
        );
    }
    // An unmatched path it then lists anyway can't be told apart either.
    let git = recording_in(&fixture, &fixture.work);
    let out = GitOutput {
        code: 1,
        stdout: b"H escadre.yaml\0".to_vec(),
        stderr: "fatal: unable to read the index\n".into(),
    };
    git.answer(&["ls-files"], 1, out);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        state_error(
            "state/git-failed",
            "can't lock the state on origin: unable to read the index",
            "check that git ls-remote origin works in this directory"
        )
    );
    // A run a signal ended (code -1) printed nothing, which isn't an answer.
    let git = recording_in(&fixture, &fixture.work);
    git.fail(&["ls-files"], 1, -1, "");
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        state_error(
            "state/git-failed",
            "can't lock the state on origin: git ls-files exited with code -1",
            "check that git ls-remote origin works in this directory"
        )
    );
    let source = save_from_a_branch(&fixture);
    let git = recording_in(&fixture, &fixture.work);
    git.fail(&["merge-base"], 1, 128, "fatal: unable to read the index\n");
    git.fail(&["merge-base"], 2, 128, "fatal: unable to read the index\n");
    let mut store = store_in(&fixture.work, git.clone(), false);
    store.lock(record()).unwrap();
    let snapshot = store.read().unwrap();
    assert_eq!(
        diagnostic(store.check_source(&snapshot)),
        state_error(
            "state/git-failed",
            "can't read the state from origin: unable to read the index",
            "check that git ls-remote origin works in this directory"
        )
    );
    store.unlock().unwrap();
    // A reading command that can't tell warns nothing.
    let snapshot = store_in(&fixture.work, git.clone(), false).read().unwrap();
    assert_eq!(snapshot.diagnostics, []);
    assert!(git.calls().contains(&g18(&source)));
}

/// The same source, in every hostile shape a hand-made `Source` trailer can take.
fn hostile_sources(head: &str) -> Vec<String> {
    vec![
        "--upload-pack=touch owned".into(),
        "--exec-path=/tmp".into(),
        format!("--{}", &head[2..]),
        head.to_uppercase(),
        head[..39].to_string(),
        format!("{head}0"),
        format!("{head}{}", "0".repeat(25)),
        format!("{}g", &head[..39]),
        format!("{head}^{{commit}}"),
        "HEAD~1".into(),
    ]
}

#[test]
fn a_source_that_isnt_a_commit_id_never_reaches_git() {
    let fixture = GitFixture::new();
    let head = head(&fixture, &fixture.work);
    for source in hostile_sources(&head) {
        let message = format!("escadre apply\n\nWho: alice@laptop\nSource: {source}\n");
        let oid = fixture.file_commit(
            &fixture.work,
            "state.json",
            ONE_AGENT.as_bytes(),
            None,
            &message,
        );
        fixture.push_ref(&fixture.work, &oid, S);
        let git = recording_in(&fixture, &fixture.work);
        let mut store = store_in(&fixture.work, git.clone(), false);
        // Reading: nothing to warn about, and nothing checked.
        let snapshot = store.read().unwrap();
        assert_eq!(snapshot.diagnostics, [], "{source}");
        // Locking: refused, and named as a state without a source.
        assert_eq!(check(&mut store, &fixture.work), Ok(()), "{source}");
        store.lock(record()).unwrap();
        let snapshot = store.read().unwrap();
        assert_eq!(
            diagnostic(store.check_source(&snapshot)),
            no_source(),
            "{source}"
        );
        assert_eq!(store.unlock(), Ok(Vec::new()), "{source}");
        let calls = git.calls();
        assert!(
            !calls
                .iter()
                .flatten()
                .any(|arg| arg.contains(source.as_str())),
            "{source}: {calls:?}"
        );
        assert!(
            !calls.iter().any(|call| call[0] == "merge-base"),
            "{source}: {calls:?}"
        );
        assert_eq!(on_origin(&fixture, S), Some(oid), "{source}");
    }
}

#[test]
fn names_who_saved_the_state_only_through_its_safe_values() {
    let fixture = GitFixture::new();
    let source = save_from_a_branch(&fixture);
    let token = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
    let split = token.replacen('h', "h\u{200b}", 1);
    for (who, subject, by) in [
        // Control and format characters go; what's left is shown.
        (
            "ali\u{7}ce\u{202e}@laptop".to_string(),
            "escadre\u{7} apply\u{2066}".to_string(),
            "alice@laptop, escadre apply",
        ),
        // A secret-looking who is an unknown user, judged once hidden characters are gone.
        (
            token.to_string(),
            "escadre apply".into(),
            "an unknown user, escadre apply",
        ),
        (
            split.clone(),
            "escadre apply".into(),
            "an unknown user, escadre apply",
        ),
        // A secret-looking first line isn't shown.
        ("alice@laptop".into(), token.to_string(), "alice@laptop"),
        (
            "alice@laptop".into(),
            format!("restore {split}"),
            "alice@laptop",
        ),
        // A first line left empty once hidden characters are gone isn't shown either.
        (
            "alice@laptop".into(),
            "\u{200b}\u{7}".into(),
            "alice@laptop",
        ),
        // Both are judged before the 200-character cut, so a token across it isn't shown in part.
        (
            format!("{} {token}", "a".repeat(196)),
            "escadre apply".into(),
            "an unknown user, escadre apply",
        ),
        (
            "alice@laptop".into(),
            format!("{} {token}", "a".repeat(196)),
            "alice@laptop",
        ),
    ] {
        let message = format!("{subject}\n\nWho: {who}\nSource: {source}\n");
        let oid = fixture.file_commit(
            &fixture.work,
            "state.json",
            ONE_AGENT.as_bytes(),
            None,
            &message,
        );
        fixture.push_ref(&fixture.work, &oid, S);
        assert_eq!(
            diagnostic(check_under_lock(&fixture, &fixture.work)),
            ahead_by(&source, by),
            "{who:?} {subject:?}"
        );
        // Reading commands warn with the same text.
        let snapshot = store_in(&fixture.work, fixture.spawn(), false)
            .read()
            .unwrap();
        assert_eq!(
            snapshot.diagnostics,
            [Diagnostic {
                severity: Severity::Warning,
                ..ahead_by(&source, by)
            }],
            "{who:?} {subject:?}"
        );
    }
}

#[test]
fn never_names_a_config_file_that_looks_like_a_secret() {
    let token = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
    let hidden = "a file (it looks like it holds a secret, so it isn't shown)";
    // Not committed.
    let fixture = GitFixture::new();
    let role = format!("roles/{token}.md");
    let yaml = format!("agents:\n  helper:\n    provider: claude-code\n    role: ./{role}\n");
    write(&fixture.work, &[("escadre.yaml", yaml.as_str())]);
    fixture.commit(&fixture.work, "Add the helper");
    write(&fixture.work, &[(role.as_str(), "Help.\n")]);
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        dirty(&format!(
            "{hidden} isn't committed, so the state couldn't name the commit it came from"
        ))
    );
    // Judged before the 200-character cut, so a token across it isn't shown in part.
    let fixture = GitFixture::new();
    let role = format!("roles/{} {token}.md", "a".repeat(190));
    let yaml = format!("agents:\n  helper:\n    provider: claude-code\n    role: ./{role}\n");
    write(&fixture.work, &[("escadre.yaml", yaml.as_str())]);
    fixture.commit(&fixture.work, "Add the helper");
    write(&fixture.work, &[(role.as_str(), "Help.\n")]);
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        dirty(&format!(
            "{hidden} isn't committed, so the state couldn't name the commit it came from"
        ))
    );
    // Outside the repository.
    let fixture = GitFixture::new();
    let yaml = format!("agents:\n  helper:\n    provider: claude-code\n    role: ../{token}.md\n");
    write(&fixture.work, &[("escadre.yaml", yaml.as_str())]);
    fixture.commit(&fixture.work, "Add the helper");
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        state_error(
            "state/outside-repo",
            &format!("{hidden} is outside the repository, so no commit holds it"),
            "move it into the repository",
        )
    );
}

#[test]
fn a_staged_rename_between_two_config_files_names_both() {
    let fixture = GitFixture::new();
    write(
        &fixture.work,
        &[
            (
                "escadre.yaml",
                "agents:\n  zeta:\n    provider: claude-code\n    role: ./roles/old.md\n  alpha:\n    provider: claude-code\n    role: ./roles/reviewer.md\n",
            ),
            ("roles/old.md", "Review.\n"),
        ],
    );
    fixture.commit(&fixture.work, "Add zeta");
    // git lists it once, as `R  roles/reviewer.md\0roles/old.md\0`.
    fixture.git(&fixture.work, &["mv", "roles/old.md", "roles/reviewer.md"]);
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        dirty(
            "roles/old.md and 1 more aren't committed, so the state couldn't name the commit it came from"
        )
    );
}

#[test]
fn an_entry_no_config_file_explains_still_counts_and_is_shown_safely() {
    let token = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
    let split = token.replacen('h', "h\u{200b}", 1);
    for (entry, shown) in [
        ("?? notes\u{1b}\u{202e}.md", "notes.md".to_string()),
        (
            &*format!("?? {split}.md"),
            "a file (it looks like it holds a secret, so it isn't shown)".into(),
        ),
    ] {
        let fixture = GitFixture::new();
        let git = recording_in(&fixture, &fixture.work);
        let stdout = format!("{entry}\0").into_bytes();
        let out = GitOutput {
            code: 0,
            stdout,
            stderr: String::new(),
        };
        git.answer(&["status"], 1, out);
        let mut store = store_in(&fixture.work, git.clone(), false);
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            dirty(&format!(
                "{shown} isn't committed, so the state couldn't name the commit it came from"
            )),
            "{entry:?}"
        );
    }
}

/// `link` in `dir`, a symlink to `target` (written as is), creating its directory.
fn symlink(dir: &Path, link: &str, target: &Path) {
    let link = dir.join(link);
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(target, link).unwrap();
}

const LINKED: &str = "agents:\n  reviewer:\n    provider: claude-code\n    role: ./roles/reviewer.md\n    skills: [./skills/s]\n";

#[test]
fn a_committed_symlink_to_a_file_outside_the_repository_is_state_outside_repo() {
    for (link, named) in [
        ("roles/reviewer.md", "roles/reviewer.md"),
        ("skills/s", "skills/s/SKILL.md"),
    ] {
        let fixture = GitFixture::new();
        let outside = fixture.dir.path().canonicalize().unwrap().join("outside");
        write(
            &outside,
            &[("role.md", "Review.\n"), ("skill/SKILL.md", "# S\n")],
        );
        write(
            &fixture.work,
            &[
                ("escadre.yaml", LINKED),
                ("roles/reviewer.md", "Review.\n"),
                ("skills/s/SKILL.md", "# S\n"),
            ],
        );
        let target = match link {
            "skills/s" => {
                std::fs::remove_dir_all(fixture.work.join(link)).unwrap();
                outside.join("skill")
            }
            _ => {
                std::fs::remove_file(fixture.work.join(link)).unwrap();
                outside.join("role.md")
            }
        };
        symlink(&fixture.work, link, &target);
        fixture.commit(&fixture.work, "Link the reviewer");
        // Changed where no commit sees it.
        write(
            &outside,
            &[("role.md", "Approve.\n"), ("skill/SKILL.md", "# T\n")],
        );
        let refs = origin_refs(&fixture);
        let git = recording_in(&fixture, &fixture.work);
        let mut store = store_in(&fixture.work, git.clone(), false);
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            outside_repo(named),
            "{link}"
        );
        // Refused before git is asked about it.
        assert_eq!(git.calls(), g1_to_g3(), "{link}");
        assert_eq!(origin_refs(&fixture), refs, "{link}");
    }
}

#[test]
fn a_committed_symlink_to_a_changed_file_inside_the_repository_is_state_dirty() {
    let fixture = GitFixture::new();
    write(
        &fixture.work,
        &[
            ("escadre.yaml", LINKED),
            ("shared/reviewer.md", "Review.\n"),
            ("shared/skill/SKILL.md", "# S\n"),
            ("shared/other/SKILL.md", "# O\n"),
        ],
    );
    symlink(
        &fixture.work,
        "roles/reviewer.md",
        Path::new("../shared/reviewer.md"),
    );
    symlink(&fixture.work, "skills/s", Path::new("../shared/skill"));
    fixture.commit(&fixture.work, "Link the reviewer");
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(check(&mut store, &fixture.work), Ok(()));
    // The links as written and what they lead to, from the top level.
    let mut g15 = g15(&["escadre.yaml", "roles/reviewer.md"]);
    g15.push(":(top,literal)shared/reviewer.md".into());
    g15.extend([
        ":(literal)skills/s/SKILL.md".into(),
        ":(top,literal)skills/s".into(),
        ":(top,literal)shared/skill/SKILL.md".into(),
    ]);
    assert_eq!(git.calls()[3], g15);
    let not_committed = |file: &str| {
        dirty(&format!(
            "{file} isn't committed, so the state couldn't name the commit it came from"
        ))
    };
    // The file a committed link leads to, changed.
    write(&fixture.work, &[("shared/reviewer.md", "Approve.\n")]);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        not_committed("roles/reviewer.md")
    );
    fixture.git(&fixture.work, &["checkout", "--", "shared"]);
    write(&fixture.work, &[("shared/skill/SKILL.md", "# T\n")]);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        not_committed("skills/s/SKILL.md")
    );
    fixture.git(&fixture.work, &["checkout", "--", "shared"]);
    assert_eq!(check(&mut store, &fixture.work), Ok(()));
    // A link to a folder, pointed elsewhere and not committed.
    std::fs::remove_file(fixture.work.join("skills/s")).unwrap();
    symlink(&fixture.work, "skills/s", Path::new("../shared/other"));
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        not_committed("skills/s/SKILL.md")
    );
}

#[test]
fn a_rename_git_sees_in_the_working_tree_names_both_files() {
    let fixture = GitFixture::new();
    write(
        &fixture.work,
        &[
            (
                "escadre.yaml",
                "agents:\n  zeta:\n    provider: claude-code\n    role: ./roles/old.md\n  alpha:\n    provider: claude-code\n    role: ./roles/reviewer.md\n",
            ),
            ("roles/old.md", "Review.\n"),
        ],
    );
    fixture.commit(&fixture.work, "Add zeta");
    // git lists it once, as ` R roles/reviewer.md\0roles/old.md\0`.
    std::fs::rename(
        fixture.work.join("roles/old.md"),
        fixture.work.join("roles/reviewer.md"),
    )
    .unwrap();
    fixture.git(&fixture.work, &["add", "-N", "roles/reviewer.md"]);
    let status = fixture.git(
        &fixture.work,
        &["status", "--porcelain=v1", "-z", "--", "roles"],
    );
    assert_eq!(status, " R roles/reviewer.md\0roles/old.md\0");
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        dirty(
            "roles/old.md and 1 more aren't committed, so the state couldn't name the commit it came from"
        )
    );
}

#[test]
fn a_committed_symlink_into_the_git_directory_is_state_outside_repo() {
    let fixture = GitFixture::new();
    write(&fixture.work, &[("escadre.yaml", REVIEWER)]);
    symlink(
        &fixture.work,
        "roles/reviewer.md",
        Path::new("../.git/description"),
    );
    fixture.commit(&fixture.work, "Link the reviewer");
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        outside_repo("roles/reviewer.md")
    );
}

fn chained(path: &str) -> Diagnostic {
    state_error(
        "state/outside-repo",
        &format!("{path} is a link to another link, so Escadre can't check what it reads"),
        "point it straight at the file",
    )
}

#[test]
fn a_link_to_another_link_is_refused_for_a_file_or_a_folder() {
    // A file chain and a folder chain, committed, then the middle link pointed elsewhere.
    for (link, target, mid, named) in [
        (
            "roles/reviewer.md",
            "../shared/mid.md",
            "shared/mid.md",
            "roles/reviewer.md",
        ),
        (
            "skills/s",
            "../shared/mid",
            "shared/mid",
            "skills/s/SKILL.md",
        ),
    ] {
        let fixture = GitFixture::new();
        write(
            &fixture.work,
            &[
                ("escadre.yaml", LINKED),
                ("roles/reviewer.md", "Review.\n"),
                ("skills/s/SKILL.md", "# S\n"),
                ("shared/a.md", "A\n"),
                ("shared/b.md", "B\n"),
                ("shared/skill/SKILL.md", "# S\n"),
                ("shared/other/SKILL.md", "# O\n"),
            ],
        );
        let (first, second) = match link {
            "skills/s" => {
                std::fs::remove_dir_all(fixture.work.join(link)).unwrap();
                ("skill", "other")
            }
            _ => {
                std::fs::remove_file(fixture.work.join(link)).unwrap();
                ("a.md", "b.md")
            }
        };
        symlink(&fixture.work, link, Path::new(target));
        symlink(&fixture.work, mid, Path::new(first));
        fixture.commit(&fixture.work, "Link the reviewer");
        let git = recording_in(&fixture, &fixture.work);
        let mut store = store_in(&fixture.work, git.clone(), false);
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            chained(named),
            "{link}"
        );
        // Refused before git is asked about it.
        assert_eq!(git.calls(), g1_to_g3(), "{link}");
        std::fs::remove_file(fixture.work.join(mid)).unwrap();
        symlink(&fixture.work, mid, Path::new(second));
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            chained(named),
            "{link}"
        );
    }
}

#[test]
fn a_link_to_a_link_through_an_absolute_path_is_refused_too() {
    let fixture = GitFixture::new();
    write(
        &fixture.work,
        &[("escadre.yaml", REVIEWER), ("shared/a.md", "A\n")],
    );
    let work = fixture.work.canonicalize().unwrap();
    symlink(
        &fixture.work,
        "roles/reviewer.md",
        &work.join("shared/mid.md"),
    );
    symlink(&fixture.work, "shared/mid.md", Path::new("a.md"));
    fixture.commit(&fixture.work, "Link the reviewer");
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        chained("roles/reviewer.md")
    );
}

#[test]
fn a_file_in_a_nested_repository_is_state_dirty_named_or_linked() {
    for (role, link) in [
        ("./vendor/x.md", None),
        ("./roles/reviewer.md", Some("../vendor/.git/description")),
        ("./roles/reviewer.md", Some("../vendor/x.md")),
    ] {
        let fixture = GitFixture::new();
        let yaml = format!("agents:\n  reviewer:\n    provider: claude-code\n    role: {role}\n");
        write(&fixture.work, &[("escadre.yaml", yaml.as_str())]);
        if let Some(target) = link {
            symlink(&fixture.work, "roles/reviewer.md", Path::new(target));
        }
        fixture.commit(&fixture.work, "Add the reviewer");
        // A repository of its own, which the checkout's index doesn't hold.
        let vendor = fixture.work.join("vendor");
        std::fs::create_dir_all(&vendor).unwrap();
        fixture.git(&vendor, &["init", "-q"]);
        write(&vendor, &[("x.md", "Review.\n")]);
        let named = role.trim_start_matches("./");
        let git = recording_in(&fixture, &fixture.work);
        let mut store = store_in(&fixture.work, git.clone(), false);
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            dirty(&format!(
                "{named} isn't committed, so the state couldn't name the commit it came from"
            )),
            "{role} {link:?}"
        );
    }
}

#[test]
fn asks_git_whether_every_real_path_is_in_the_index_in_one_call() {
    let fixture = GitFixture::new();
    write(
        &fixture.work,
        &[
            ("escadre.yaml", LINKED),
            ("shared/reviewer.md", "Review.\n"),
            ("shared/skill/SKILL.md", "# S\n"),
        ],
    );
    symlink(
        &fixture.work,
        "roles/reviewer.md",
        Path::new("../shared/reviewer.md"),
    );
    symlink(&fixture.work, "skills/s", Path::new("../shared/skill"));
    fixture.commit(&fixture.work, "Link the reviewer");
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(check(&mut store, &fixture.work), Ok(()));
    assert_eq!(
        git.calls()[4],
        ls_files(&[
            "escadre.yaml",
            "roles/reviewer.md",
            "shared/reviewer.md",
            "skills/s",
            "shared/skill/SKILL.md",
        ])
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_link_to_a_file_whose_real_path_isnt_utf8_is_state_dirty() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let fixture = GitFixture::new();
    write(&fixture.work, &[("escadre.yaml", REVIEWER)]);
    std::fs::create_dir_all(fixture.work.join("shared")).unwrap();
    std::fs::write(
        fixture.work.join(OsStr::from_bytes(b"shared/r\xff.md")),
        "Review.\n",
    )
    .unwrap();
    let target = OsStr::from_bytes(b"../shared/r\xff.md");
    symlink(&fixture.work, "roles/reviewer.md", Path::new(target));
    fixture.commit(&fixture.work, "Link the reviewer");
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        dirty(
            "roles/reviewer.md isn't committed, so the state couldn't name the commit it came from"
        )
    );
    // Refused before git is asked about it.
    assert_eq!(git.calls(), g1_to_g3());
}

#[test]
fn a_link_whose_chain_leaves_the_repository_and_comes_back_is_refused() {
    // The middle link is outside the repository, so no commit decides where it points.
    for (link, mid, first, second, named) in [
        (
            "roles/reviewer.md",
            "mid.md",
            "shared/a.md",
            "shared/b.md",
            "roles/reviewer.md",
        ),
        (
            "skills/s",
            "mid",
            "shared/skill",
            "shared/other",
            "skills/s/SKILL.md",
        ),
    ] {
        let fixture = GitFixture::new();
        let outside = fixture.dir.path().canonicalize().unwrap().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        write(
            &fixture.work,
            &[
                ("escadre.yaml", LINKED),
                ("roles/reviewer.md", "Review.\n"),
                ("skills/s/SKILL.md", "# S\n"),
                ("shared/a.md", "A\n"),
                ("shared/b.md", "B\n"),
                ("shared/skill/SKILL.md", "# S\n"),
                ("shared/other/SKILL.md", "# O\n"),
            ],
        );
        match link {
            "skills/s" => std::fs::remove_dir_all(fixture.work.join(link)).unwrap(),
            _ => std::fs::remove_file(fixture.work.join(link)).unwrap(),
        }
        symlink(&fixture.work, link, &outside.join(mid));
        symlink(&outside, mid, &fixture.work.join(first));
        fixture.commit(&fixture.work, "Link the reviewer");
        let git = recording_in(&fixture, &fixture.work);
        let mut store = store_in(&fixture.work, git.clone(), false);
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            chained(named),
            "{link}"
        );
        // Refused before git is asked about it.
        assert_eq!(git.calls(), g1_to_g3(), "{link}");
        std::fs::remove_file(outside.join(mid)).unwrap();
        symlink(&outside, mid, &fixture.work.join(second));
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            chained(named),
            "{link}"
        );
    }
}

#[test]
fn a_link_in_a_folder_reached_through_a_link_is_refused() {
    let fixture = GitFixture::new();
    write(
        &fixture.work,
        &[("escadre.yaml", REVIEWER), ("shared/a.md", "A\n")],
    );
    symlink(&fixture.work, "roles", Path::new("shared/roles"));
    symlink(
        &fixture.work,
        "shared/roles/reviewer.md",
        Path::new("../a.md"),
    );
    fixture.commit(&fixture.work, "Link the reviewer");
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        chained("roles/reviewer.md")
    );
    assert_eq!(git.calls(), g1_to_g3());
}

#[test]
fn names_only_the_untracked_file_when_the_config_is_in_a_subdirectory() {
    let fixture = GitFixture::new();
    let us = fixture.work.join("fleets/us");
    write(&fixture.work, &[("fleets/us/escadre.yaml", REVIEWER)]);
    fixture.commit(&fixture.work, "Add the US fleet");
    write(&us, &[("roles/reviewer.md", "Review.\n")]);
    let git = recording_in(&fixture, &us);
    let mut store = store_in(&us, git.clone(), false);
    assert_eq!(
        diagnostic(check(&mut store, &us)),
        dirty(
            "roles/reviewer.md isn't committed, so the state couldn't name the commit it came from"
        )
    );
    assert_eq!(
        git.calls()[4],
        ls_files(&["fleets/us/escadre.yaml", "fleets/us/roles/reviewer.md"])
    );
}

#[test]
fn a_file_git_was_told_not_to_look_at_is_state_dirty() {
    for flag in ["--assume-unchanged", "--skip-worktree"] {
        let fixture = GitFixture::new();
        write(
            &fixture.work,
            &[
                ("escadre.yaml", REVIEWER),
                ("roles/reviewer.md", "Review.\n"),
            ],
        );
        fixture.commit(&fixture.work, "Add the reviewer");
        fixture.git(&fixture.work, &["update-index", flag, "roles/reviewer.md"]);
        let mut store = store_in(&fixture.work, fixture.spawn(), false);
        // Even unchanged: git would trust it without looking.
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            dirty(
                "roles/reviewer.md isn't committed, so the state couldn't name the commit it came from"
            ),
            "{flag}"
        );
        write(&fixture.work, &[("roles/reviewer.md", "Approve.\n")]);
        assert_eq!(
            diagnostic(check(&mut store, &fixture.work)),
            dirty(
                "roles/reviewer.md isn't committed, so the state couldn't name the commit it came from"
            ),
            "{flag}"
        );
    }
}

#[test]
fn a_same_size_edit_with_its_time_put_back_is_state_dirty_whatever_the_local_config() {
    let fixture = GitFixture::new();
    let role = fixture.work.join("roles/reviewer.md");
    write(
        &fixture.work,
        &[
            ("escadre.yaml", REVIEWER),
            ("roles/reviewer.md", "Review.\n"),
        ],
    );
    let then = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
    let set_time = || {
        let file = std::fs::OpenOptions::new().write(true).open(&role).unwrap();
        file.set_modified(then).unwrap();
    };
    set_time();
    fixture.commit(&fixture.work, "Add the reviewer");
    fixture.git(&fixture.work, &["config", "core.checkStat", "minimal"]);
    fixture.git(&fixture.work, &["config", "core.trustctime", "false"]);
    // Only the change time tells the edit apart, so it must fall in a later second.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    std::fs::write(&role, "Remove.\n").unwrap();
    set_time();
    let status = fixture.git(&fixture.work, &["status", "--porcelain=v1", "-z"]);
    assert_eq!(status, "", "the local config hides the edit from git");
    let mut store = store_in(&fixture.work, fixture.spawn(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        dirty(
            "roles/reviewer.md isn't committed, so the state couldn't name the commit it came from"
        )
    );
}

/// APFS and HFS+ are case-insensitive by default, so `.GIT` is the git directory.
#[cfg(target_os = "macos")]
#[test]
fn a_committed_symlink_into_the_git_directory_in_another_case_is_state_outside_repo() {
    let fixture = GitFixture::new();
    write(&fixture.work, &[("escadre.yaml", REVIEWER)]);
    symlink(
        &fixture.work,
        "roles/reviewer.md",
        Path::new("../.GIT/description"),
    );
    fixture.commit(&fixture.work, "Link the reviewer");
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), false);
    assert_eq!(
        diagnostic(check(&mut store, &fixture.work)),
        outside_repo("roles/reviewer.md")
    );
    assert_eq!(git.calls(), g1_to_g3());
}

#[test]
fn a_store_taking_the_state_over_checks_the_checkout_but_not_its_history_or_the_source() {
    let fixture = GitFixture::new();
    let source = save_from_a_branch(&fixture);
    // A shallow clone on main may push: only steps 1 and 2 run.
    let shallow = clone(&fixture, "shallow", &["--depth", "1"]);
    let mut store = store_in(&shallow, fixture.spawn_in(&shallow), false).taking_over();
    assert_eq!(check(&mut store, &shallow), Ok(()));
    write(&shallow, &[("escadre.yaml", "agents: {}\n# changed\n")]);
    assert_eq!(diagnostic(check(&mut store, &shallow)).code, "state/dirty");
    fixture.git(&shallow, &["checkout", "-q", "--", "escadre.yaml"]);
    fixture.git(&shallow, &["checkout", "-q", "--detach"]);
    assert_eq!(
        diagnostic(check(&mut store, &shallow)).code,
        "state/detached"
    );
    // A state saved from a branch main doesn't have is taken over, not refused.
    let git = recording_in(&fixture, &fixture.work);
    let mut store = store_in(&fixture.work, git.clone(), false).taking_over();
    store.lock(record()).unwrap();
    let snapshot = store.read().unwrap();
    assert_eq!(snapshot.source.as_deref(), Some(source.as_str()));
    let before = git.calls().len();
    assert_eq!(store.check_source(&snapshot), Ok(()));
    assert_eq!(git.calls().len(), before, "no git run");
    store.save(&State::empty()).unwrap();
    assert_eq!(store.unlock(), Ok(Vec::new()));
}
