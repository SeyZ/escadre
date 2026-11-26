//! `import` with shared state (M9 spec §7.1, §7.5, §7.7, §9): `import --yes` checks the checkout
//! and locks like `apply`, records under `imported` with `owner`, `audience` and `inputs`, and the
//! record survives every apply until a commit adds the agent, then moves into `agents`.

mod common;

use std::path::PathBuf;

use common::git::{ID, LOCK, STATE, Shared, left};
use common::{Tools, files_under};
use serde_json::{Value, json};

/// `writer`, already applied, and `state: { backend: git }`: state diagnostics at
/// `escadre.yaml:1:1`.
const CONFIG: &str = "state:\n  backend: git\nagents:\n  writer:\n    provider: claude-code\n    owner: \"@bob\"\n    workspace: ~/agents/writer\n    role: ./reviewer.md\n";
/// The entry import appends for `reviewer` with `--owner @alice`.
const ENTRY: &str = "  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    rights:\n      allow: [files.read]\n      deny: [shell]\n";
const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
const SETTINGS: &str = "{\n  \"permissions\": {\n    \"defaultMode\": \"default\",\n    \"allow\": [\n      \"Read\"\n    ],\n    \"deny\": [\n      \"Bash\"\n    ]\n  }\n}\n";
const SKILL: &str = "---\nname: code-review\n---\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";
const OFFLINE: &str = "  Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.\n";
const IMPORTED: &str = "  ! reviewer was imported, and waits for a commit that adds it to escadre.yaml  escadre.yaml:1:1\n    → merge the change that adds it, or remove it from the state with escadre state push\n";
const INPUT_KEYS: [&str; 8] = [
    "model",
    "workspace",
    "role",
    "skills",
    "tools",
    "channels",
    "budget",
    "hosts",
];

fn run(cmd: &mut assert_cmd::Command) -> (Option<i32>, String, String) {
    let out = cmd.output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// M7's `~/agents/reviewer` in `s`'s home, holding exactly what Escadre renders, trusted in
/// `~/.claude.json` so the fake `claude`'s listing finds it.
fn workspace(s: &Shared) -> PathBuf {
    let dir = s.home().join("agents/reviewer");
    std::fs::create_dir_all(dir.join(".claude/skills/code-review")).unwrap();
    std::fs::write(
        dir.join("CLAUDE.md"),
        format!("{HEADER}Review pull requests.\n"),
    )
    .unwrap();
    std::fs::write(dir.join(".claude/settings.json"), SETTINGS).unwrap();
    std::fs::write(dir.join(".claude/skills/code-review/SKILL.md"), SKILL).unwrap();
    let projects = json!({ "projects": { dir.to_string_lossy(): {} } });
    std::fs::write(s.home().join(".claude.json"), projects.to_string()).unwrap();
    dir
}

/// `CONFIG` applied with `--init-state`, and M7's `reviewer` waiting in its workspace.
fn site() -> (Shared, Tools, PathBuf) {
    let s = Shared::new(CONFIG);
    let tools = Tools::new(&["claude"]);
    assert_eq!(
        run(s
            .escadre_with(&tools)
            .args(["apply", "--yes", "--init-state"]))
        .0,
        Some(0)
    );
    let ws = workspace(&s);
    (s, tools, ws)
}

fn state(s: &Shared) -> Value {
    serde_json::from_str(&s.state_json().unwrap()).unwrap()
}

fn keys(value: &Value) -> Vec<String> {
    value.as_object().unwrap().keys().cloned().collect()
}

/// `import reviewer --yes --owner @alice` in `s`, which must succeed.
fn import(s: &Shared, tools: &Tools) {
    let (code, stdout, stderr) = run(s
        .escadre_with(tools)
        .args(["import", "reviewer", "--yes", "--owner", "@alice"]));
    assert_eq!((code, stderr.as_str()), (Some(0), ""), "{stdout}");
    assert!(stdout.ends_with("\n  Done. 1 imported.\n"), "{stdout}");
}

#[test]
fn imports_into_imported_with_its_owner_and_inputs() {
    let (s, tools, _) = site();
    let head = s.head();
    let applied = state(&s)["agents"].clone();
    import(&s, &tools);
    assert!(s.fleet.project.read("escadre.yaml").ends_with(ENTRY));
    let saved = state(&s);
    assert_eq!(saved["agents"], applied, "agents untouched");
    let record = &saved["imported"]["reviewer"];
    assert_eq!(
        keys(record),
        [
            "provider",
            "workspace",
            "owner",
            "rights",
            "inputs",
            "resources"
        ]
    );
    assert_eq!(record["owner"], "@alice");
    assert_eq!(keys(&record["inputs"]), INPUT_KEYS);
    let message = s.state_message().unwrap();
    assert!(
        message.starts_with("escadre import\n\nWho: ci\nLock: "),
        "{message}"
    );
    // `git log` ends the message with a blank line.
    let trailers = format!("\nConfig: escadre.yaml\nSource: {head}");
    assert!(message.trim_end().ends_with(&trailers), "{message}");
    // Before you commit what import wrote, the offline plan of this checkout already agrees.
    assert_eq!(
        run(s.escadre_with(&tools).args(["plan", "--offline"])),
        (
            Some(0),
            format!("\n  No changes. escadre.yaml matches the recorded state.\n{OFFLINE}"),
            String::new()
        )
    );
}

#[test]
fn keeps_an_imported_agent_through_an_apply_from_a_main_without_it() {
    let (s, tools, ws) = site();
    import(&s, &tools);
    let files = files_under(&ws);
    let url = format!("file://{}", s.origin().display());
    s.git(s.remote.path(), &["clone", "-q", &url, "main"]);
    let main = s.remote.path().join("main");
    let mut apply = s.escadre_with(&tools);
    apply.current_dir(&main).args(["apply", "--yes"]);
    assert_eq!(
        run(&mut apply),
        (Some(0), NO_CHANGES.to_string(), IMPORTED.to_string())
    );
    assert_eq!(files_under(&ws), files, "its files stay");
    assert_eq!(
        keys(&state(&s)["imported"]),
        ["reviewer"],
        "its record stays"
    );
    // destroy removes what's applied, never what's imported.
    let mut destroy = s.escadre_with(&tools);
    destroy.current_dir(&main).args(["destroy", "--yes"]);
    let (code, _, stderr) = run(&mut destroy);
    assert_eq!((code, stderr.as_str()), (Some(0), IMPORTED));
    assert_eq!(state(&s)["agents"], json!({}));
    assert_eq!(keys(&state(&s)["imported"]), ["reviewer"]);
    assert_eq!(files_under(&ws), files);
}

#[test]
fn moves_the_record_into_agents_with_no_change_once_the_agent_lands() {
    let (s, tools, ws) = site();
    import(&s, &tools);
    let files = files_under(&ws);
    let record = state(&s)["imported"]["reviewer"].clone();
    s.commit_all("Import reviewer");
    assert_eq!(
        run(s.escadre_with(&tools).args(["apply", "--yes"])),
        (Some(0), NO_CHANGES.to_string(), String::new())
    );
    let saved = state(&s);
    assert_eq!(keys(&saved["agents"]), ["writer", "reviewer"]);
    assert_eq!(saved["agents"]["reviewer"], record);
    assert!(saved.get("imported").is_none());
    assert_eq!(files_under(&ws), files, "nothing changed on this machine");
    let saved_oid = s.on_origin(STATE);
    assert_eq!(
        run(s.escadre_with(&tools).args(["apply", "--yes"])).1,
        NO_CHANGES
    );
    assert_eq!(s.on_origin(STATE), saved_oid, "nothing left to move");
}

#[test]
fn adopts_an_owned_agent_with_its_entrys_owner_and_passes_the_final_check() {
    let config = format!(
        "{CONFIG}{}",
        ENTRY.replace("    owner: \"@alice\"\n", "    owner: \"@acme/review\"\n")
    );
    let s = Shared::new(&config);
    std::fs::create_dir_all(s.dir().join("roles")).unwrap();
    std::fs::write(s.dir().join("roles/reviewer.md"), "Review pull requests.\n").unwrap();
    std::fs::create_dir_all(s.dir().join("skills/code-review")).unwrap();
    std::fs::write(s.dir().join("skills/code-review/SKILL.md"), SKILL).unwrap();
    s.commit_all("Add reviewer's role and skill");
    let tools = Tools::new(&["claude"]);
    workspace(&s);
    let (code, stdout, stderr) =
        run(s
            .escadre_with(&tools)
            .args(["import", "reviewer", "--yes", "--init-state"]));
    assert_eq!((code, stderr.as_str()), (Some(0), ""), "{stdout}");
    assert_eq!(
        s.fleet.project.read("escadre.yaml"),
        config,
        "adopted as written"
    );
    let record = &state(&s)["imported"]["reviewer"];
    assert_eq!(record["owner"], "@acme/review");
    assert_eq!(keys(&record["inputs"]), INPUT_KEYS);
}

#[test]
fn refuses_a_bad_owner_flag_before_anything_and_takes_owner_on_import_only() {
    let (s, tools, _) = site();
    let config = s.fleet.project.read("escadre.yaml");
    assert_eq!(
        run(s.escadre_with(&tools).args(["import", "reviewer", "--yes", "--owner", "alice"])),
        (
            Some(1),
            String::new(),
            "  ✕ \"alice\" (from --owner) isn't an email, a @handle or a @org/team\n    → pass it quoted, for example --owner '@alice'\n".to_string()
        )
    );
    assert_eq!(s.fleet.project.read("escadre.yaml"), config);
    assert!(!s.dir().join("roles").exists());
    let help = String::from_utf8(
        s.escadre()
            .args(["import", "--help"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    for (flag, text) in [
        ("--owner <OWNER>", "Owner of the imported agents"),
        (
            "--force-unlock <ID>",
            "Remove the lock an interrupted run left, then continue",
        ),
        (
            "--init-state",
            "Start the shared state from nothing (when there's none yet)",
        ),
        (
            "--path <dir>",
            "also look in this workspace, with --provider set to claude-code, codex, gemini-cli, cursor, opencode, pi, kimi or grok-build",
        ),
    ] {
        assert!(
            help.lines()
                .any(|l| l.trim_start().starts_with(flag) && l.ends_with(text)),
            "{flag}: {help}"
        );
    }
    for command in ["apply", "plan", "destroy", "validate"] {
        let out = s
            .escadre()
            .args([command, "--owner", "@alice"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{command}");
        assert!(
            String::from_utf8(out.stderr)
                .unwrap()
                .contains("unexpected argument '--owner'")
        );
    }
}

#[test]
fn import_yes_checks_the_checkout_and_locks_like_apply() {
    let (s, tools, _) = site();
    let config = s.fleet.project.read("escadre.yaml");
    let saved = s.on_origin(STATE);
    std::fs::write(s.dir().join("reviewer.md"), "Write the docs.\n").unwrap();
    assert_eq!(
        run(s.escadre_with(&tools).args(["import", "reviewer", "--yes", "--owner", "@alice"])),
        (Some(1), String::new(), "  ✕ reviewer.md isn't committed, so the state couldn't name the commit it came from  escadre.yaml:1:1\n    → commit and push it, then rerun\n".to_string())
    );
    s.git(s.dir(), &["checkout", "-q", "--", "reviewer.md"]);
    s.hold(&left());
    let (code, stdout, stderr) = run(s
        .escadre_with(&tools)
        .args(["import", "reviewer", "--yes", "--owner", "@alice"]));
    assert_eq!(code, Some(1));
    assert!(
        stdout.contains("1 to import"),
        "the preview still shows: {stdout}"
    );
    assert!(stderr.ends_with("  ✕ escadre apply is using the state on origin, for alice@laptop since 2026-11-10 14:03 UTC (lock 3f9a1c07b2de)  escadre.yaml:1:1\n    → wait for it to finish, or if that run was interrupted, rerun with --force-unlock 3f9a1c07b2de\n"), "{stderr}");
    assert_eq!(
        s.fleet.project.read("escadre.yaml"),
        config,
        "nothing written"
    );
    assert_eq!(s.on_origin(STATE), saved);
    let (code, _, stderr) = run(s.escadre_with(&tools).args([
        "import",
        "reviewer",
        "--yes",
        "--owner",
        "@alice",
        "--force-unlock",
        ID,
    ]));
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stderr,
        "  ! removed lock 3f9a1c07b2de, taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC  escadre.yaml:1:1\n"
    );
    assert_eq!(keys(&state(&s)["imported"]), ["reviewer"]);
    assert_eq!(s.on_origin(common::git::LOCK), None);
}

#[test]
fn import_changed_compares_the_bytes_of_the_shared_state() {
    let (s, tools, _) = site();
    let config = s.fleet.project.read("escadre.yaml");
    let moved = s.commit_object(
        "state.json",
        s.state_json()
            .unwrap()
            .replace("\"@bob\"", "\"@carol\"")
            .as_bytes(),
        &format!(
            "escadre apply\n\nWho: carol@laptop\nLock: {ID}\nConfig: escadre.yaml\nSource: {}\n",
            s.head()
        ),
    );
    s.record_git();
    std::fs::write(s.fleet.root.path().join("move-state"), &moved).unwrap();
    let (code, _, stderr) = run(s
        .escadre_with(&tools)
        .args(["import", "reviewer", "--yes", "--owner", "@alice"]));
    assert_eq!(code, Some(1));
    assert!(
        stderr.ends_with(
            "  ✕ the state on origin changed while import was running\n    → rerun escadre import\n"
        ),
        "{stderr}"
    );
    assert_eq!(
        s.fleet.project.read("escadre.yaml"),
        config,
        "nothing written"
    );
    assert_eq!(s.on_origin(STATE), Some(moved));
    assert_eq!(s.on_origin(common::git::LOCK), None, "unlocked");
}

#[test]
fn names_the_shared_state_when_an_imported_name_is_taken() {
    let (s, tools, _) = site();
    import(&s, &tools);
    // With its entry, the imported record makes it managed.
    let (code, stdout, stderr) = run(s.escadre_with(&tools).args(["import", "reviewer"]));
    assert_eq!((code, stderr.as_str()), (Some(0), ""), "{stdout}");
    assert!(
        stdout.ends_with("  (already managed)\n\n  1 already managed\n"),
        "{stdout}"
    );
    // The entry isn't committed yet; without it, reviewer is only in the state on origin.
    s.git(s.dir(), &["checkout", "-q", "--", "escadre.yaml"]);
    let (code, _, stderr) = run(s.escadre_with(&tools).args(["import", "reviewer"]));
    assert_eq!(code, Some(1), "{stderr}");
    assert!(
        stderr.contains("reviewer is already in the state on origin"),
        "{stderr}"
    );
    assert!(!stderr.contains(".escadre/state.json"), "{stderr}");
}

#[test]
fn writes_the_owner_into_the_entry_and_the_record_with_the_local_backend() {
    let local = CONFIG.replacen("state:\n  backend: git\n", "", 1);
    let p = common::project_with(&local);
    let tools = Tools::new(&["claude"]);
    let dir = p.home.path().join("agents/reviewer");
    std::fs::create_dir_all(dir.join(".claude/skills/code-review")).unwrap();
    std::fs::write(
        dir.join("CLAUDE.md"),
        format!("{HEADER}Review pull requests.\n"),
    )
    .unwrap();
    std::fs::write(dir.join(".claude/settings.json"), SETTINGS).unwrap();
    std::fs::write(dir.join(".claude/skills/code-review/SKILL.md"), SKILL).unwrap();
    let projects = json!({ "projects": { dir.to_string_lossy(): {} } });
    std::fs::write(p.home.path().join(".claude.json"), projects.to_string()).unwrap();
    p.escadre_with(&tools)
        .args(["import", "reviewer", "--yes", "--owner", "@alice"])
        .assert()
        .code(0)
        .stderr("");
    assert!(p.read("escadre.yaml").ends_with(ENTRY));
    let state: Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    assert_eq!(state["agents"]["reviewer"]["owner"], "@alice");
    assert!(
        state.get("imported").is_none(),
        "M7: the local state belongs to this checkout"
    );
}

/// `origin`'s `post-receive` hook running `then` right after a lock lands.
fn on_lock_push(then: &str) -> String {
    format!(
        "#!/bin/sh\nwhile read old new ref; do\n  if [ \"$ref\" = refs/escadre/lock ]; then\n    case $new in *[!0]*) {then};; esac\n  fi\ndone\nexit 0\n"
    )
}

#[test]
fn stops_with_state_lock_lost_when_its_lock_goes_before_the_locked_read() {
    for (then, how, left) in [
        (
            "git update-ref refs/escadre/lock refs/heads/main",
            "replaced",
            true,
        ),
        ("git update-ref -d refs/escadre/lock", "removed", false),
    ] {
        let (s, tools, _) = site();
        let config = s.fleet.project.read("escadre.yaml");
        let saved = s.on_origin(STATE);
        s.hook("post-receive", &on_lock_push(then));
        let (code, stdout, stderr) = run(s
            .escadre_with(&tools)
            .args(["import", "reviewer", "--yes", "--owner", "@alice"]));
        assert_eq!(code, Some(1), "{how}: {stderr}");
        assert!(stdout.contains("1 to import"), "{how}: {stdout}");
        let id: String = stderr
            .strip_prefix("  ✕ this run's lock (")
            .unwrap_or_default()
            .chars()
            .take(12)
            .collect();
        // Said once: the run holds no lock to remove any more.
        assert_eq!(
            stderr,
            format!(
                "  ✕ this run's lock ({id}) was {how} while it ran  escadre.yaml:1:1\n    → run escadre plan to check the state, then apply again\n"
            ),
            "{how}"
        );
        assert_eq!(
            s.fleet.project.read("escadre.yaml"),
            config,
            "{how}: nothing written"
        );
        assert!(!s.dir().join("roles").exists(), "{how}");
        assert_eq!(s.on_origin(STATE), saved, "{how}: nothing saved");
        assert_eq!(
            s.on_origin(LOCK).is_some(),
            left,
            "{how}: the other lock stays"
        );
    }
}

#[test]
fn never_reads_or_writes_the_local_state_file_with_shared_state() {
    const IGNORED: &str = "  ! Escadre keeps the state in origin and ignores .escadre/state.json  escadre.yaml:1:1\n    → delete .escadre/state.json, or bring it in with escadre state push .escadre/state.json\n";
    // A file that isn't even state: reading it would fail.
    let local = "not json\n";
    let (s, tools, _) = site();
    std::fs::create_dir_all(s.dir().join(".escadre")).unwrap();
    std::fs::write(s.dir().join(".escadre/state.json"), local).unwrap();
    let before = s.state_json().unwrap();
    let config = s.fleet.project.read("escadre.yaml");
    // A failed import puts the shared state back, never the local file.
    let (code, _, stderr) = run(s
        .escadre_with(&tools)
        .env("ESCADRE_TEST_IMPORT_FAULT", "final")
        .args(["import", "reviewer", "--yes", "--owner", "@alice"]));
    assert_eq!(code, Some(1), "{stderr}");
    assert!(
        stderr.starts_with(IGNORED),
        "said once, by the preview's read: {stderr}"
    );
    assert!(
        stderr.ends_with("  ✕ import put everything back: plan shows more than formatting updates for reviewer\n    → please report this with escadre --version\n"),
        "{stderr}"
    );
    assert_eq!(
        s.state_json().unwrap(),
        before,
        "the shared state as it was"
    );
    assert_eq!(s.fleet.project.read("escadre.yaml"), config);
    assert_eq!(s.fleet.project.read(".escadre/state.json"), local);
    let (code, _, stderr) = run(s
        .escadre_with(&tools)
        .args(["import", "reviewer", "--yes", "--owner", "@alice"]));
    assert_eq!((code, stderr.as_str()), (Some(0), IGNORED));
    assert_eq!(keys(&state(&s)["imported"]), ["reviewer"]);
    assert_eq!(s.fleet.project.read(".escadre/state.json"), local);
}

#[test]
fn destroy_leaves_an_imported_record_even_once_its_agent_is_committed() {
    let (s, tools, ws) = site();
    import(&s, &tools);
    let files = files_under(&ws);
    let record = state(&s)["imported"]["reviewer"].clone();
    s.commit_all("Import reviewer");
    let (code, _, stderr) = run(s.escadre_with(&tools).args(["destroy", "--yes"]));
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    let saved = state(&s);
    assert_eq!(saved["agents"], json!({}), "writer destroyed");
    assert_eq!(saved["imported"]["reviewer"], record, "its record stays");
    assert_eq!(files_under(&ws), files, "its files stay");
}

/// `import reviewer --yes --owner @alice --init-state` with no state on origin yet.
fn import_starting(
    s: &Shared,
    tools: &Tools,
    fault: Option<&str>,
) -> (Option<i32>, String, String) {
    let mut cmd = s.escadre_with(tools);
    if let Some(fault) = fault {
        cmd.env("ESCADRE_TEST_IMPORT_FAULT", fault);
    }
    run(cmd.args([
        "import",
        "reviewer",
        "--yes",
        "--owner",
        "@alice",
        "--init-state",
    ]))
}

const PUT_BACK: &str = "  ✕ import put everything back: plan shows more than formatting updates for reviewer\n    → please report this with escadre --version\n";

#[test]
fn a_failed_import_with_init_state_removes_the_state_it_started() {
    let s = Shared::new(CONFIG);
    let tools = Tools::new(&["claude"]);
    workspace(&s);
    let config = s.fleet.project.read("escadre.yaml");
    let (code, _, stderr) = import_starting(&s, &tools, Some("final"));
    assert_eq!((code, stderr.as_str()), (Some(1), PUT_BACK));
    assert_eq!(s.on_origin(STATE), None, "no state left on origin");
    assert_eq!(s.on_origin(LOCK), None, "unlocked");
    assert_eq!(s.fleet.project.read("escadre.yaml"), config);
    // Everything was put back, so the same command can start the state again.
    let (code, stdout, stderr) = import_starting(&s, &tools, None);
    assert_eq!((code, stderr.as_str()), (Some(0), ""), "{stdout}");
    assert_eq!(keys(&state(&s)["imported"]), ["reviewer"]);
}

#[test]
fn says_an_empty_state_stayed_when_it_cant_remove_the_state_it_started() {
    let s = Shared::new(CONFIG);
    let tools = Tools::new(&["claude"]);
    workspace(&s);
    // origin refuses to delete the state ref.
    s.hook(
        "pre-receive",
        "#!/bin/sh\nwhile read old new ref; do\n  if [ \"$ref\" = refs/escadre/state ]; then\n    case $new in *[!0]*) ;; *) exit 1;; esac\n  fi\ndone\nexit 0\n",
    );
    let (code, _, stderr) = import_starting(&s, &tools, Some("final"));
    assert_eq!(code, Some(1), "{stderr}");
    assert_eq!(
        stderr,
        format!(
            "  ! import couldn't remove the state it started at refs/escadre/state on origin, so an empty state stayed there  escadre.yaml:1:1\n    → delete it with git push origin :refs/escadre/state, then rerun with --init-state; or replace it with escadre state push\n{PUT_BACK}"
        )
    );
    assert_eq!(
        s.state_json().as_deref(),
        Some("{\n  \"version\": 1,\n  \"agents\": {}\n}\n"),
        "only an empty state stayed"
    );
    assert_eq!(s.on_origin(LOCK), None, "unlocked");
}

#[test]
fn refuses_force_unlock_without_yes_before_anything() {
    let (s, tools, _) = site();
    let held = s.hold(&left());
    let saved = s.on_origin(STATE);
    assert_eq!(
        run(s
            .escadre_with(&tools)
            .args(["import", "reviewer", "--force-unlock", ID])),
        (
            Some(1),
            String::new(),
            "  ✕ --force-unlock needs --yes, since import without --yes writes nothing\n".into()
        )
    );
    assert_eq!(s.on_origin(LOCK), Some(held), "the lock stays");
    assert_eq!(s.on_origin(STATE), saved);
}

#[test]
fn refuses_to_import_files_an_imported_record_holds() {
    let (s, tools, _) = site();
    import(&s, &tools);
    // The entry isn't committed: only the record in `imported` holds reviewer's files.
    s.git(s.dir(), &["checkout", "-q", "--", "escadre.yaml"]);
    let (code, stdout, stderr) = run(s
        .escadre_with(&tools)
        .args(["import", "reviewer", "--as", "rev2"]));
    let recorded =
        |file: &str| format!("      {file} is recorded for reviewer in the state on origin\n");
    assert_eq!(
        (code, stdout, stderr.as_str()),
        (
            Some(1),
            format!(
                "\n  ✕ rev2  claude-code  ~/agents/reviewer\n{}{}{}\n  1 can't be imported\n",
                recorded("CLAUDE.md"),
                recorded(".claude/settings.json"),
                recorded(".claude/skills/code-review/SKILL.md")
            ),
            "  ✕ rev2 can't be imported\n"
        )
    );
    assert!(!s.dir().join("roles/rev2.md").exists());
}

#[test]
fn stops_on_an_agent_both_applied_and_imported() {
    const TWICE: &str = "  ✕ the state on origin lists writer both as applied and as imported  escadre.yaml:1:1\n    → remove one of the two with escadre state push\n";
    let (s, tools, _) = site();
    let mut twice = state(&s);
    twice["imported"] = json!({ "writer": twice["agents"]["writer"].clone() });
    let saved = s.put_state(&format!("{twice:#}\n"));
    for args in [&["plan"][..], &["apply", "--yes"]] {
        let (code, stdout, stderr) = run(s.escadre_with(&tools).args(args));
        assert_eq!(
            (code, stdout.as_str(), stderr.as_str()),
            (Some(1), "", TWICE),
            "{args:?}"
        );
    }
    assert_eq!(s.on_origin(STATE), Some(saved), "nothing saved");
    assert_eq!(s.on_origin(LOCK), None, "unlocked");
}

#[test]
fn keeps_escadre_yaml_when_it_can_neither_remove_nor_empty_the_state_it_started() {
    let s = Shared::new(CONFIG);
    let tools = Tools::new(&["claude"]);
    workspace(&s);
    // origin takes the new state ref, then refuses every change to it.
    s.hook(
        "pre-receive",
        "#!/bin/sh\nwhile read old new ref; do\n  if [ \"$ref\" = refs/escadre/state ]; then\n    case $old in *[!0]*) exit 1;; esac\n  fi\ndone\nexit 0\n",
    );
    let (code, _, stderr) = import_starting(&s, &tools, Some("final"));
    // No word of an empty state, which never got there.
    assert_eq!(
        (code, stderr.as_str()),
        (
            Some(1),
            "  ✕ import couldn't restore the state on origin, so it kept escadre.yaml as written\n    → please report this with escadre --version\n"
        )
    );
    assert_eq!(
        keys(&state(&s)["imported"]),
        ["reviewer"],
        "the state as saved"
    );
    assert!(
        s.fleet.project.read("escadre.yaml").ends_with(ENTRY),
        "kept, as the state says"
    );
    assert_eq!(s.on_origin(LOCK), None, "unlocked");
}
