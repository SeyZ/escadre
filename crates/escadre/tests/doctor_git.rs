//! `doctor`'s check 2 with the git backend (M9 spec §7.9): one fixture per row, exact lines, the
//! other checks still run after a git failure, and nothing written: no ref, no lock, no file.

mod common;

use common::Tools;
use common::git::{ID, LOCK, STATE, Shared, left, system_git};
use escadre_core::LockInfo;
use serde_json::{Value, json};

const CONFIG: &str = "state:\n  backend: git\nagents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    workspace: ./ws\n    role: ./reviewer.md\n";
const VALID: &str = "\n  ✓ escadre.yaml is valid (1 agent)\n";
const READABLE: &str = "  ✓ the state on origin is readable (1 agent) and not in use\n";
/// Check 5 for the fake `claude`: a sign that checks 3 to 6 ran.
const TOOL: &str = "  ✓ claude-code 2.1.322 on this machine\n";
const NONE: &str = "  ! origin has no state at refs/escadre/state yet, so this starts from nothing  escadre.yaml:1:1\n    → if this repository has applied before, find the state before you apply\n";

fn doctor(s: &Shared, tools: &Tools, args: &[&str]) -> (Option<i32>, String, String) {
    let out = s
        .escadre_with(tools)
        .arg("doctor")
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// `CONFIG`, applied, and the fake `claude`.
fn applied() -> (Shared, Tools) {
    let s = Shared::new(CONFIG);
    let tools = Tools::new(&["claude"]);
    s.escadre_with(&tools)
        .args(["apply", "--yes", "--init-state"])
        .assert()
        .code(0);
    (s, tools)
}

/// The `checks` of a `doctor --json` document whose `check` is `state`.
fn state_checks(stdout: &str) -> Vec<Value> {
    let document: Value = serde_json::from_str(stdout).unwrap();
    document["checks"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|c| c["check"] == "state")
        .cloned()
        .collect()
}

#[test]
fn says_the_shared_state_is_readable_and_not_in_use() {
    let (s, tools) = applied();
    assert_eq!(
        doctor(&s, &tools, &[]),
        (
            Some(0),
            format!(
                "{VALID}{READABLE}{TOOL}  ✓ 1 agent checked where it runs, nothing to report\n\n  All checks passed.\n"
            ),
            String::new()
        )
    );
}

#[test]
fn warns_state_none_when_origin_has_no_state() {
    let s = Shared::new(CONFIG);
    let tools = Tools::new(&["claude"]);
    let (code, stdout, stderr) = doctor(&s, &tools, &[]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert_eq!(
        stdout,
        format!(
            "{VALID}{NONE}{TOOL}  ✓ 1 agent checked where it runs, nothing to report\n\n  All checks passed, 1 warning.\n"
        )
    );
}

#[test]
fn reports_a_held_lock_with_doctors_fix_and_goes_on() {
    let (s, tools) = applied();
    let lock = s.hold(&left());
    let (code, stdout, _) = doctor(&s, &tools, &[]);
    assert_eq!(code, Some(1));
    assert!(
        stdout.starts_with(&format!(
            "{VALID}  ✕ escadre apply is using the state on origin, for alice@laptop since 2026-11-10 14:03 UTC (lock {ID})  escadre.yaml:1:1\n    → wait for it to finish, or if that run was interrupted, remove it with escadre state unlock {ID}\n{TOOL}"
        )),
        "{stdout}"
    );
    assert!(stdout.ends_with("\n  1 check failed.\n"), "{stdout}");
    assert_eq!(s.on_origin(LOCK), Some(lock), "doctor never removes a lock");
}

#[test]
fn shows_a_held_lock_without_an_id_or_a_safe_who_as_the_shared_state_does() {
    let (s, tools) = applied();
    s.hold(&LockInfo {
        id: None,
        who: Some("ghp_\u{200b}aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into()),
        command: "\u{1b}[2Jrm -rf".into(),
        when: Some("yesterday".into()),
        ..left()
    });
    let (code, stdout, _) = doctor(&s, &tools, &[]);
    assert_eq!(code, Some(1));
    let line = "another command is using the state on origin, for an unknown user";
    let fix = "if no escadre is running, delete it with git push origin :refs/escadre/lock";
    assert!(
        stdout.starts_with(&format!(
            "{VALID}  ✕ {line}  escadre.yaml:1:1\n    → {fix}\n{TOOL}"
        )),
        "{stdout}"
    );
    let (_, stdout, _) = doctor(&s, &tools, &["--json"]);
    assert_eq!(
        state_checks(&stdout),
        [json!({ "check": "state", "status": "failed", "message": line, "fix": fix })]
    );
    assert!(
        !stdout.contains("aaaaaaaa") && !stdout.contains("rm -rf"),
        "{stdout}"
    );
}

#[test]
fn reports_an_unreadable_lock_as_state_locked() {
    let (s, tools) = applied();
    s.put(LOCK, "lock.json", b"not json", "escadre lock\n");
    let (code, stdout, _) = doctor(&s, &tools, &[]);
    assert_eq!(code, Some(1));
    assert!(
        stdout.starts_with(&format!(
            "{VALID}  ✕ refs/escadre/lock on origin can't be read, so Escadre treats it as in use  escadre.yaml:1:1\n    → if no escadre is running, delete it with git push origin :refs/escadre/lock\n{TOOL}"
        )),
        "{stdout}"
    );
}

#[test]
fn reports_each_git_failure_and_still_runs_checks_3_to_6() {
    let old_git = format!(
        "#!/bin/sh\ncase \" $* \" in *\" version \"*) echo 'git version 2.25.1'; exit 0;; esac\nexec '{}' \"$@\"\n",
        system_git().display()
    );
    type Break = Box<dyn Fn(&Shared)>;
    let failures: Vec<(&str, Break, &str)> = vec![
        (
            "no git",
            Box::new(|s: &Shared| s.fleet.install("git", "#!/bin/sh\nexit 1\n")),
            "  ✕ state.backend is git, but git isn't installed  escadre.yaml:1:1\n    → install git 2.38 or newer\n",
        ),
        (
            "an old git",
            Box::new(move |s: &Shared| s.fleet.install("git", &old_git)),
            "  ✕ state.backend git needs git 2.38 or newer (found 2.25.1)  escadre.yaml:1:1\n    → upgrade git\n",
        ),
        (
            "no repository",
            Box::new(|s: &Shared| std::fs::remove_dir_all(s.dir().join(".git")).unwrap()),
            "  ✕ escadre.yaml isn't in a git repository, so its state can't be kept in git  escadre.yaml:1:1\n    → run Escadre from a checkout of your repository, or remove state from escadre.yaml\n",
        ),
        (
            "no remote",
            Box::new(|s: &Shared| {
                s.git(s.dir(), &["remote", "remove", "origin"]);
            }),
            "  ✕ this repository has no remote named \"origin\"  escadre.yaml:1:1\n    → add it with git remote add origin <url>, or set state.remote\n",
        ),
        (
            "an unreachable remote",
            Box::new(|s: &Shared| {
                std::fs::rename(s.origin(), s.remote.path().join("moved.git")).unwrap()
            }),
            "  ✕ can't read the state from origin: ",
        ),
    ];
    for (what, break_it, line) in failures {
        let (s, tools) = applied();
        break_it(&s);
        let (code, stdout, _) = doctor(&s, &tools, &[]);
        assert_eq!(code, Some(1), "{what}");
        assert!(
            stdout.starts_with(&format!("{VALID}{line}")),
            "{what}: {stdout}"
        );
        assert!(
            stdout.contains(&format!("\n{TOOL}  ✓ 1 agent checked where it runs")),
            "{what}: checks 3 to 6 still ran: {stdout}"
        );
        assert!(
            stdout.ends_with("\n  1 check failed.\n"),
            "{what}: {stdout}"
        );
    }
}

#[test]
fn reports_an_invalid_newer_or_other_files_state_in_the_shared_wording() {
    let cases = [
        (
            "{ not json",
            "escadre.yaml",
            "  ✕ can't read the state on origin: line 1, column 3  escadre.yaml:1:1\n    → save a good copy with escadre state push (earlier ones are in the history of refs/escadre/state)\n",
        ),
        (
            "{\n  \"version\": 2,\n  \"agents\": {}\n}\n",
            "escadre.yaml",
            "  ✕ the state on origin was written by a newer version of Escadre  escadre.yaml:1:1\n    → upgrade escadre\n",
        ),
        (
            "{\n  \"version\": 1,\n  \"agents\": {}\n}\n",
            "fleets/us/escadre.yaml",
            "  ✕ refs/escadre/state on origin holds the state of fleets/us/escadre.yaml  escadre.yaml:1:1\n    → give this file its own state with prefix: refs/escadre/<name> under state\n",
        ),
    ];
    for (json, config, line) in cases {
        let s = Shared::new(CONFIG);
        let tools = Tools::new(&["claude"]);
        std::fs::create_dir_all(s.dir().join("fleets/us")).unwrap();
        std::fs::write(s.dir().join("fleets/us/escadre.yaml"), "agents: {}\n").unwrap();
        let head = s.commit_all("Add a second fleet");
        let message = format!(
            "escadre apply\n\nWho: alice@laptop\nLock: {ID}\nConfig: {config}\nSource: {head}\n"
        );
        s.put(STATE, "state.json", json.as_bytes(), &message);
        let (code, stdout, _) = doctor(&s, &tools, &[]);
        assert_eq!(code, Some(1), "{line}");
        assert!(
            stdout.starts_with(&format!("{VALID}{line}{TOOL}")),
            "{stdout}"
        );
    }
}

#[test]
fn warns_about_a_local_file_a_moved_config_a_state_saved_ahead_and_imported_agents() {
    let (s, tools) = applied();
    let mut state: Value = serde_json::from_str(&s.state_json().unwrap()).unwrap();
    state["imported"] = json!({ "old": { "provider": "codex", "rights": { "allow": [], "ask": [], "deny": [] }, "resources": {} } });
    s.git(s.dir(), &["checkout", "-q", "-b", "feature"]);
    std::fs::write(s.dir().join("notes.md"), "a branch\n").unwrap();
    let branch = s.commit_all("Try a branch");
    s.git(s.dir(), &["checkout", "-q", "main"]);
    let message = format!(
        "escadre apply\n\nWho: alice@laptop\nLock: {ID}\nConfig: old/escadre.yaml\nSource: {branch}\n"
    );
    let json = serde_json::to_string_pretty(&state).unwrap() + "\n";
    s.put(STATE, "state.json", json.as_bytes(), &message);
    // Never read with the git backend: an unreadable local file changes nothing (DECISIONS 150).
    std::fs::create_dir_all(s.dir().join(".escadre")).unwrap();
    std::fs::write(s.dir().join(".escadre/state.json"), "{ not json").unwrap();
    let short = &branch[..7];
    let (code, stdout, _) = doctor(&s, &tools, &[]);
    assert_eq!(code, Some(0), "{stdout}");
    let expected = format!(
        "{VALID}  ✓ the state on origin is readable (2 agents) and not in use\n  ! Escadre keeps the state in origin and ignores .escadre/state.json  escadre.yaml:1:1\n    → delete .escadre/state.json, or bring it in with escadre state push .escadre/state.json\n  ! refs/escadre/state on origin was written for old/escadre.yaml, which this checkout doesn't have  escadre.yaml:1:1\n    → if you moved that file, take the state over with escadre state push before you apply\n  ! the state on origin was last saved from commit {short} (alice@laptop, escadre apply), which isn't in this checkout's history  escadre.yaml:1:1\n    → pull or merge {short} first, then rerun; if it will never land, take the state over with escadre state push\n  ! old was imported, and waits for a commit that adds it to escadre.yaml  escadre.yaml:1:1\n    → merge the change that adds it, or remove it from the state with escadre state push\n{TOOL}"
    );
    assert!(stdout.starts_with(&expected), "{stdout}");
    assert!(
        stdout.ends_with("\n  All checks passed, 4 warnings.\n"),
        "{stdout}"
    );
}

#[test]
fn never_runs_git_or_reads_the_local_file_for_a_config_with_errors() {
    for config in [
        // Resolves with an error: the state section is never trusted to run git.
        "state:\n  backend: git\n  prefix: nope\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n",
        // Doesn't load at all, but says it keeps its state in git.
        "state:\n  backend: git\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n    colour: blue\n",
    ] {
        let s = Shared::new(config);
        s.record_git();
        let tools = Tools::new(&["claude"]);
        std::fs::create_dir_all(s.dir().join(".escadre")).unwrap();
        std::fs::write(s.dir().join(".escadre/state.json"), "{ not json").unwrap();
        let (code, stdout, _) = doctor(&s, &tools, &[]);
        assert_eq!(code, Some(1), "{stdout}");
        assert!(!stdout.contains("state.json"), "{stdout}");
        assert!(!stdout.contains("state on origin"), "{stdout}");
        assert_eq!(s.git_env(), "", "no git ran: {stdout}");
    }
}

/// DECISIONS 157 (b), review-task-17 m2: check 2 still prints a line when the config has
/// errors, and a file that isn't YAML at all is never taken as the local backend.
#[test]
fn skips_the_state_check_when_escadre_yaml_has_errors() {
    for config in [
        "state:\n  backend: git\n  prefix: nope\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n",
        "state:\n  backend: git\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n    colour: blue\n",
        // Not YAML at all: it may say git, so `.escadre/state.json` stays unread.
        "state: [backend: git\nagents: {\n",
    ] {
        let s = Shared::new(config);
        s.record_git();
        let tools = Tools::new(&["claude"]);
        std::fs::create_dir_all(s.dir().join(".escadre")).unwrap();
        std::fs::write(s.dir().join(".escadre/state.json"), "{ not json").unwrap();
        let (code, stdout, _) = doctor(&s, &tools, &[]);
        assert_eq!(code, Some(1), "{stdout}");
        assert!(
            stdout.contains("\n  - state: skipped, since escadre.yaml has errors\n"),
            "{stdout}"
        );
        assert!(!stdout.contains("state.json"), "{stdout}");
        let (_, stdout, _) = doctor(&s, &tools, &["--json"]);
        assert_eq!(
            state_checks(&stdout),
            [
                json!({ "check": "state", "status": "skipped", "message": "skipped, since escadre.yaml has errors" })
            ]
        );
        assert_eq!(s.git_env(), "", "no git ran: {stdout}");
    }
}

#[test]
fn writes_nothing_and_takes_no_lock() {
    let (s, tools) = applied();
    let (origin, work, status) = (
        s.origin_refs(),
        s.git(s.dir(), &["for-each-ref"]),
        s.git(s.dir(), &["status", "--porcelain"]),
    );
    s.hold(&left());
    let held = s.origin_refs();
    doctor(&s, &tools, &[]);
    assert_eq!(s.origin_refs(), held);
    s.git(s.dir(), &["push", "-q", "origin", &format!(":{LOCK}")]);
    doctor(&s, &tools, &[]);
    assert_eq!(s.origin_refs(), origin, "no new ref, no lock");
    let origin_refs_after = s.origin_refs();
    assert_eq!(s.git(s.dir(), &["for-each-ref"]), work);
    assert_eq!(s.git(s.dir(), &["status", "--porcelain"]), status);
    assert!(!s.dir().join(".escadre").exists());
    // Review-task-17 m1: a fresh clone lacks the state objects, so the read fetches them, and
    // still writes no ref, no `FETCH_HEAD` and no index.
    let clone = s.remote.path().join("clone");
    let origin = s.origin().display().to_string();
    s.git(s.remote.path(), &["clone", "-q", &origin, "clone"]);
    let git_dir = clone.join(".git");
    let (refs, index) = (
        s.git(&clone, &["for-each-ref"]),
        std::fs::metadata(git_dir.join("index"))
            .unwrap()
            .modified()
            .unwrap(),
    );
    let out = s
        .escadre_in(&clone)
        .env(
            "PATH",
            tools.search_path(&format!("{}:", s.fleet.bin_path())),
        )
        .arg("doctor")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains(READABLE), "{stdout}");
    assert!(!git_dir.join("FETCH_HEAD").exists());
    assert_eq!(s.git(&clone, &["for-each-ref"]), refs);
    assert_eq!(
        std::fs::metadata(git_dir.join("index"))
            .unwrap()
            .modified()
            .unwrap(),
        index
    );
    assert!(!clone.join(".escadre").exists());
    assert_eq!(s.origin_refs(), origin_refs_after);
}

#[test]
fn puts_each_state_line_in_checks_as_json() {
    let (s, tools) = applied();
    let (_, stdout, _) = doctor(&s, &tools, &["--json"]);
    assert_eq!(
        state_checks(&stdout),
        [
            json!({ "check": "state", "status": "ok", "message": "the state on origin is readable (1 agent) and not in use" })
        ]
    );
    s.hold(&left());
    let (_, stdout, _) = doctor(&s, &tools, &["--json"]);
    assert_eq!(
        state_checks(&stdout),
        [json!({
            "check": "state",
            "status": "failed",
            "message": format!("escadre apply is using the state on origin, for alice@laptop since 2026-11-10 14:03 UTC (lock {ID})"),
            "fix": format!("wait for it to finish, or if that run was interrupted, remove it with escadre state unlock {ID}")
        })]
    );
    let document: Value = serde_json::from_str(&stdout).unwrap();
    let located = document["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|d| d["code"] == "state/locked")
        .cloned()
        .unwrap();
    assert_eq!(
        located["location"],
        json!({ "file": "escadre.yaml", "line": 1, "col": 1 })
    );
}

/// A plugin that prints `shared-canary-0001` on stderr when `doctor` asks it to inspect: after
/// the shared state is read.
const LATE: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"late","protocol":1}' ;;
    *'"method":"check"'*) r='{"diagnostics":[]}' ;;
    *'"method":"inspect"'*) echo "late: shared-canary-0001" >&2; r='{"diagnostics":[]}' ;;
    *'"method":"render"'*) r='{"resources":[]}' ;;
    *'"method":"read"'*) r='{"content":null}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

#[test]
fn masks_values_only_the_shared_state_names_once_it_is_read() {
    let s = Shared::new(
        "state:\n  backend: git\nagents:\n  a:\n    provider: late\n    role: ./reviewer.md\n",
    );
    s.fleet.install("escadre-provider-late", LATE);
    // `old`, gone from the config, recorded a file that reads SHARED_ONLY_TOKEN.
    s.put_state("{\n  \"version\": 1,\n  \"agents\": {\n    \"old\": {\n      \"provider\": \"claude-code\",\n      \"rights\": {\n        \"allow\": [],\n        \"ask\": [],\n        \"deny\": []\n      },\n      \"resources\": {\n        \"file:/nowhere/old/CLAUDE.md\": {\n          \"label\": \"CLAUDE.md\",\n          \"vars\": [\n            \"SHARED_ONLY_TOKEN\"\n          ],\n          \"hash\": \"sha256-0000000000000000000000000000000000000000000000000000000000000000\"\n        }\n      }\n    }\n  }\n}\n");
    let out = s
        .escadre()
        .arg("doctor")
        .env("SHARED_ONLY_TOKEN", "shared-canary-0001")
        .output()
        .unwrap();
    let all = String::from_utf8(out.stdout).unwrap() + &String::from_utf8(out.stderr).unwrap();
    assert!(all.contains("late: ${SHARED_ONLY_TOKEN}"), "{all}");
    assert!(!all.contains("shared-canary-0001"), "{all}");
}

#[test]
fn masks_a_git_line_before_cutting_it() {
    let (s, tools) = applied();
    s.record_git();
    // A known key past the 200th character: masked whole first, so no part of it shows.
    s.fail_ls_remote(&format!("fatal: {}canary-token-0001\n", "a".repeat(190)));
    let out = s
        .escadre_with(&tools)
        .arg("doctor")
        .env("ANTHROPIC_API_KEY", "canary-token-0001")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains(&format!(
            "can't read the state from origin: {}${{",
            "a".repeat(190)
        )),
        "{stdout}"
    );
    assert!(!stdout.contains("aaacanary"), "{stdout}");
}
