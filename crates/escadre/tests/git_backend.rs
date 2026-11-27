//! The git backend through the CLI (M9 spec §6.4, §7.1, §7.4 to §7.6, §7.10, §9): `plan`,
//! `plan --offline`, `apply`, `destroy`, `drift`, `status` and `state unlock` against a bare
//! repository. The state, its lock and the commit each save came from live on `refs/escadre/*`
//! of `origin`; nothing lands in the checkout.

mod common;

use common::git::{ID, LOCK, STATE, Shared, left};
use common::{REVIEWER, empty_project, project};
use serde_json::Value;

/// `reviewer` on `ci`, owned, after `state: { backend: git }`: state diagnostics point at
/// `escadre.yaml:1:1`, as §6.4 shows them.
const CONFIG: &str = "state:\n  backend: git\ntargets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    rights:\n      allow: [files.read]\n";
/// `CONFIG` with M1's `github` tool, which reads `${GITHUB_TOKEN}` (`s3cret` in every test run).
const WITH_TOOL: &str = "state:\n  backend: git\ntools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\ntargets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    tools: [github]\n    rights:\n      allow: [files.read]\n";
/// A GITHUB_TOKEN the masker knows: long enough for M4's rules, unlike the harness's `s3cret`.
const TOKEN: &str = "canary-token-0001";
const PLAN: &str = "\n  + reviewer  claude-code  create  on ci  owned by @alice\n      + allow  files.read\n\n  1 to create\n";
const APPLIED: &str = "\n  ✓ reviewer  claude-code  created  on ci\n\n  Done. 1 created.\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";
const OFFLINE: &str = "  Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.\n";
const NONE_READING: &str = "  ! origin has no state at refs/escadre/state yet, so this starts from nothing  escadre.yaml:1:1\n    → if this repository has applied before, find the state before you apply\n";
const NONE_LOCKING: &str = "  ✕ origin has no state at refs/escadre/state  escadre.yaml:1:1\n    → for your first apply with shared state, rerun with --init-state; to bring .escadre/state.json, run escadre state push .escadre/state.json\n";
const EXISTS: &str = "  ✕ --init-state starts a new state, but origin already has one at refs/escadre/state  escadre.yaml:1:1\n    → rerun without --init-state\n";
/// §6.4's two blocks.
const LOCKED: &str = "  ✕ escadre apply is using the state on origin, for alice@laptop since 2026-11-10 14:03 UTC (lock 3f9a1c07b2de)  escadre.yaml:1:1\n    → wait for it to finish, or if that run was interrupted, rerun with --force-unlock 3f9a1c07b2de\n";
const FORCE_UNLOCKED: &str = "  ! removed lock 3f9a1c07b2de, taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC  escadre.yaml:1:1\n";
const IN_USE: &str = "  ! escadre apply is using the state on origin, for alice@laptop since 2026-11-10 14:03 UTC, so it can change once that run finishes  escadre.yaml:1:1\n";
const MISMATCH: &str = "  ✕ the lock is 3f9a1c07b2de, taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC, not 9b20c4d17e55  escadre.yaml:1:1\n    → if that run is gone, rerun with 3f9a1c07b2de\n";
const NO_LOCK: &str = "  ! there's no lock to remove  escadre.yaml:1:1\n";
const REMOVED: &str = "\n  ✓ Removed lock 3f9a1c07b2de, taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC.\n";
const LOCAL_IGNORED: &str = "  ! Escadre keeps the state in origin and ignores .escadre/state.json  escadre.yaml:1:1\n    → delete .escadre/state.json, or bring it in with escadre state push .escadre/state.json\n";
const DIRTY: &str = "  ✕ reviewer.md isn't committed, so the state couldn't name the commit it came from  escadre.yaml:1:1\n    → commit and push it, then rerun\n";
const DETACHED: &str = "  ✕ HEAD is detached, so this checkout isn't on a branch  escadre.yaml:1:1\n    → switch to the branch you apply from, for example git switch main\n";
const SHALLOW: &str = "  ✕ this checkout is shallow, so Escadre can't check which commits the state came from  escadre.yaml:1:1\n    → fetch the full history with git fetch --unshallow (actions/checkout: fetch-depth: 0)\n";

fn run(cmd: &mut assert_cmd::Command) -> (Option<i32>, String, String) {
    let out = cmd.output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

fn ok(stdout: &str) -> (Option<i32>, String, String) {
    (Some(0), stdout.to_string(), String::new())
}

fn failed(stderr: &str) -> (Option<i32>, String, String) {
    (Some(1), String::new(), stderr.to_string())
}

/// `s`, applied once with `--init-state`.
fn applied(config: &str) -> Shared {
    let s = Shared::new(config);
    assert_eq!(
        run(s.escadre().args(["apply", "--yes", "--init-state"])),
        ok(&format!("{PLAN}{APPLIED}"))
    );
    s
}

#[test]
fn applies_through_the_shared_state_and_plans_from_it() {
    let s = Shared::new(CONFIG);
    assert_eq!(
        run(s.escadre().arg("plan")),
        (Some(0), PLAN.to_string(), NONE_READING.to_string())
    );
    // `plan` inspects the host; an `apply` refused under the lock reaches none.
    let calls = s.fleet.calls();
    assert_eq!(
        run(s.escadre().args(["apply", "--yes"])),
        failed(NONE_LOCKING)
    );
    assert_eq!(s.on_origin(LOCK), None, "unlocked");
    assert_eq!(s.fleet.calls(), calls, "no host reached");
    let head = s.head();
    assert_eq!(
        run(s.escadre().args(["apply", "--yes", "--init-state"])),
        ok(&format!("{PLAN}{APPLIED}"))
    );
    let text = s
        .state_json()
        .expect("the first save created refs/escadre/state");
    let state: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(text, serde_json::to_string_pretty(&state).unwrap() + "\n");
    assert_eq!(state["agents"]["reviewer"]["owner"], "@alice");
    assert_eq!(state["agents"]["reviewer"]["target"], "ci");
    let message = s.state_message().unwrap();
    let lines: Vec<&str> = message.trim_end().lines().collect();
    assert_eq!(lines.len(), 6, "{message}");
    assert_eq!(lines[..3], ["escadre apply", "", "Who: ci"]);
    let lock = lines[3].strip_prefix("Lock: ").unwrap();
    assert!(
        lock.len() == 12 && lock.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')),
        "{message}"
    );
    assert_eq!(lines[4], "Config: escadre.yaml");
    assert_eq!(lines[5], format!("Source: {head}"));
    assert_eq!(s.on_origin(LOCK), None);
    assert!(!s.dir().join(".escadre").exists(), "nothing local");
    let saved = s.on_origin(STATE);
    assert_eq!(run(s.escadre().arg("plan")), ok(NO_CHANGES));
    assert_eq!(run(s.escadre().args(["apply", "--yes"])), ok(NO_CHANGES));
    assert_eq!(s.on_origin(STATE), saved, "nothing to save");
    for command in ["drift", "status"] {
        let (code, _, stderr) = run(s.escadre().arg(command));
        assert_eq!((code, stderr.as_str()), (Some(0), ""), "{command}");
    }
    assert_eq!(run(s.escadre().args(["destroy", "--yes"])).0, Some(0));
    let state: Value = serde_json::from_str(&s.state_json().unwrap()).unwrap();
    assert_eq!(state["agents"], serde_json::json!({}));
    assert!(s.state_message().unwrap().starts_with("escadre destroy\n"));
    assert_eq!(s.on_origin(LOCK), None);
}

#[test]
fn refuses_init_state_once_origin_has_a_state() {
    let s = applied(CONFIG);
    let saved = s.on_origin(STATE);
    assert_eq!(
        run(s.escadre().args(["apply", "--yes", "--init-state"])),
        failed(EXISTS)
    );
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), None);
}

#[test]
fn warns_reading_commands_that_a_run_holds_the_shared_lock() {
    let s = applied(CONFIG);
    let lock = s.hold(&left());
    for args in [
        &["plan"][..],
        &["plan", "--offline"],
        &["drift"],
        &["status"],
    ] {
        let (code, _, stderr) = run(s.escadre().args(args));
        assert_eq!((code, stderr.as_str()), (Some(0), IN_USE), "{args:?}");
    }
    assert_eq!(
        s.on_origin(LOCK),
        Some(lock),
        "reading never touches the lock"
    );
}

#[test]
fn refuses_to_apply_while_the_shared_lock_is_held_and_force_unlocks_it() {
    let s = applied(CONFIG);
    s.configure(&CONFIG.replace("allow: [files.read]", "allow: [files.read, files.write]"));
    let lock = s.hold(&left());
    let calls = s.fleet.calls().len();
    for command in ["apply", "destroy"] {
        assert_eq!(
            run(s.escadre().args([command, "--yes"])),
            failed(LOCKED),
            "{command}"
        );
    }
    assert_eq!(s.on_origin(LOCK), Some(lock));
    assert_eq!(s.fleet.calls().len(), calls, "no host reached");
    let (code, stdout, stderr) = run(s.escadre().args(["apply", "--yes", "--force-unlock", ID]));
    assert_eq!((code, stderr.as_str()), (Some(0), FORCE_UNLOCKED));
    assert!(stdout.ends_with("\n  Done. 1 updated.\n"), "{stdout}");
    assert_eq!(s.on_origin(LOCK), None);
}

#[test]
fn removes_a_shared_lock_with_state_unlock() {
    let s = Shared::new(CONFIG);
    let lock = s.hold(&left());
    assert_eq!(
        run(s.escadre().args(["state", "unlock", "9b20c4d17e55"])),
        failed(MISMATCH)
    );
    assert_eq!(s.on_origin(LOCK), Some(lock));
    assert_eq!(run(s.escadre().args(["state", "unlock", ID])), ok(REMOVED));
    assert_eq!(s.on_origin(LOCK), None);
    assert_eq!(
        run(s.escadre().args(["state", "unlock", ID])),
        (Some(0), String::new(), NO_LOCK.to_string())
    );
    s.hold(&left());
    let (code, stdout, stderr) = run(s.escadre().args(["state", "unlock", ID, "--json"]));
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["command"], "state-unlock");
    assert_eq!(document["unlocked"], serde_json::to_value(left()).unwrap());
    assert_eq!(s.on_origin(LOCK), None);
    assert!(s.fleet.calls().is_empty(), "no host reached");
}

#[test]
fn checks_the_checkout_before_locking() {
    let s = applied(CONFIG);
    let saved = s.on_origin(STATE);
    std::fs::write(s.dir().join("reviewer.md"), "Review carefully.\n").unwrap();
    assert_eq!(run(s.escadre().args(["apply", "--yes"])), failed(DIRTY));
    s.git(s.dir(), &["checkout", "-q", "--", "reviewer.md"]);
    s.git(s.dir(), &["checkout", "-q", "--detach"]);
    assert_eq!(run(s.escadre().args(["apply", "--yes"])), failed(DETACHED));
    s.git(s.dir(), &["checkout", "-q", "main"]);
    let url = format!("file://{}", s.origin().display());
    s.git(
        s.remote.path(),
        &["clone", "-q", "--depth", "1", &url, "shallow"],
    );
    let shallow = s.remote.path().join("shallow");
    assert_eq!(
        run(s.escadre_in(&shallow).args(["apply", "--yes"])),
        failed(SHALLOW)
    );
    // A shallow clone still reads: a pull request's plan.
    assert_eq!(run(s.escadre_in(&shallow).arg("plan")), ok(NO_CHANGES));
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), None);
}

#[test]
fn ignores_a_local_state_file_and_says_so() {
    let s = Shared::new(CONFIG);
    std::fs::create_dir_all(s.dir().join(".escadre")).unwrap();
    std::fs::write(s.dir().join(".escadre/state.json"), "{ not json").unwrap();
    assert_eq!(
        run(s.escadre().arg("plan")),
        (
            Some(0),
            PLAN.to_string(),
            format!("{NONE_READING}{LOCAL_IGNORED}")
        )
    );
    assert_eq!(
        run(s.escadre().args(["apply", "--yes", "--init-state"])),
        (
            Some(0),
            format!("{PLAN}{APPLIED}"),
            LOCAL_IGNORED.to_string()
        )
    );
    assert_eq!(
        std::fs::read_to_string(s.dir().join(".escadre/state.json")).unwrap(),
        "{ not json"
    );
}

#[test]
fn plans_offline_from_the_shared_state_without_reaching_a_host() {
    let s = applied(CONFIG);
    std::fs::write(s.dir().join("reviewer.md"), "Review carefully.\n").unwrap();
    s.commit_all("Rewrite the role");
    let calls = s.fleet.calls();
    assert_eq!(
        run(s.escadre().args(["plan", "--offline"])),
        ok(&format!(
            "\n  ~ reviewer  claude-code  update  on ci  owned by @alice\n      ~ role\n\n  1 to update\n{OFFLINE}"
        ))
    );
    assert_eq!(s.fleet.calls(), calls, "no host reached");
}

#[test]
fn leaves_no_ref_or_file_in_the_checkout() {
    let s = Shared::new(CONFIG);
    let refs = s.git(s.dir(), &["for-each-ref", "--format=%(refname)"]);
    s.escadre()
        .args(["apply", "--yes", "--init-state"])
        .assert()
        .code(0);
    s.escadre().args(["destroy", "--yes"]).assert().code(0);
    assert_eq!(
        s.git(s.dir(), &["for-each-ref", "--format=%(refname)"]),
        refs
    );
    assert_eq!(s.git(s.dir(), &["status", "--porcelain"]), "");
    assert!(!s.dir().join(".git/FETCH_HEAD").exists());
    assert!(!s.dir().join(".escadre").exists());
    let on_origin = s.origin_refs();
    assert!(on_origin.contains("\trefs/escadre/state\n"), "{on_origin}");
    assert!(!on_origin.contains("refs/escadre/lock"), "{on_origin}");
}

#[test]
fn runs_git_without_secrets_or_your_git_context() {
    let s = Shared::new(WITH_TOOL);
    s.record_git();
    let other = common::temp_dir();
    s.git(other.path(), &["init", "-q"]);
    let (code, _, stderr) = run(s
        .escadre()
        .args(["apply", "--yes", "--init-state"])
        .env("ANTHROPIC_API_KEY", "sk-ant-canary-0001")
        .env("ANTHROPIC_AUTH_TOKEN", "auth-canary-0001")
        .env("GIT_DIR", other.path().join(".git"))
        .env("GIT_WORK_TREE", other.path())
        .env("GIT_CONFIG_PARAMETERS", "'user.name'='Mallory'"));
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    let log = s.git_env();
    let calls = log.lines().filter(|l| *l == "--").count();
    assert!(calls > 0);
    for name in [
        "GITHUB_TOKEN=",
        "ANTHROPIC_API_KEY=",
        "ANTHROPIC_AUTH_TOKEN=",
        "GIT_DIR=",
        "GIT_WORK_TREE=",
        "GIT_CONFIG_PARAMETERS=",
    ] {
        assert!(
            !log.lines().any(|l| l.starts_with(name)),
            "{name} reached git"
        );
    }
    for value in ["s3cret", "sk-ant-canary-0001", "auth-canary-0001"] {
        assert!(!log.contains(value), "{value} reached git");
    }
    let prompts = log
        .lines()
        .filter(|l| *l == "GIT_TERMINAL_PROMPT=0")
        .count();
    assert_eq!(prompts, calls, "every call fails instead of prompting");
    assert!(s.state_json().is_some(), "saved to this checkout's origin");
    assert_eq!(s.git(other.path(), &["for-each-ref"]), "", "not GIT_DIR's");
}

#[test]
fn never_hands_git_a_variable_the_config_references_even_one_git_may_get() {
    // HTTPS_PROXY is on git's allowlist, but a tool reads it here: the scrub on top keeps it out.
    let proxy = "http://proxy-canary.invalid:3128";
    let referencing = WITH_TOOL.replace("${GITHUB_TOKEN}", "${HTTPS_PROXY}");
    for (config, reaches) in [(referencing.as_str(), false), (WITH_TOOL, true)] {
        let s = Shared::new(config);
        s.record_git();
        s.hold(&left());
        for args in [&["plan"][..], &["state", "unlock", ID]] {
            s.escadre()
                .args(args)
                .env("HTTPS_PROXY", proxy)
                .output()
                .unwrap();
        }
        let log = s.git_env();
        let blocks = log.split("--\n").filter(|b| !b.trim().is_empty());
        let with: Vec<bool> = blocks
            .map(|block| block.lines().any(|l| l == format!("HTTPS_PROXY={proxy}")))
            .collect();
        assert!(!with.is_empty(), "git ran");
        assert!(with.iter().all(|w| *w == reaches), "{config}: {log}");
        assert_eq!(s.on_origin(LOCK), None, "state unlock ran git: {config}");
    }
}

#[test]
fn never_hands_git_a_variable_only_the_shared_state_names() {
    // `old` is in the shared state only, holding OLD_BOT_TOKEN: nothing in escadre.yaml names it,
    // so no hide list could know it before the state is read. The allowlist keeps it out anyway.
    let s = Shared::new(CONFIG);
    s.put_state("{\n  \"version\": 1,\n  \"agents\": {\n    \"old\": {\n      \"provider\": \"claude-code\",\n      \"rights\": {\n        \"allow\": [],\n        \"ask\": [],\n        \"deny\": []\n      },\n      \"resources\": {\n        \"file:/nowhere/old/CLAUDE.md\": {\n          \"label\": \"CLAUDE.md\",\n          \"vars\": [\n            \"OLD_BOT_TOKEN\"\n          ],\n          \"hash\": \"sha256-0000000000000000000000000000000000000000000000000000000000000000\"\n        }\n      }\n    }\n  }\n}\n");
    s.record_git();
    for args in [&["plan"][..], &["apply", "--yes"]] {
        s.escadre()
            .args(args)
            .env("OLD_BOT_TOKEN", "xoxb-old-canary-0001")
            .output()
            .unwrap();
    }
    let log = s.git_env();
    assert!(log.lines().filter(|l| *l == "--").count() > 0, "git ran");
    assert!(
        !log.lines().any(|l| l.starts_with("OLD_BOT_TOKEN=")),
        "{log}"
    );
    assert!(!log.contains("xoxb-old-canary-0001"), "{log}");
}

#[test]
fn masks_a_git_line_and_hides_the_credentials_in_its_url() {
    let s = Shared::new(WITH_TOOL);
    s.record_git();
    s.fail_ls_remote("");
    // The masker masks values that follow M4's rules (8 characters or more): `s3cret` doesn't.
    assert_eq!(
        run(s.escadre().arg("plan").env("GITHUB_TOKEN", TOKEN)),
        failed(
            "  ✕ can't read the state from origin: unable to access 'https://***@example.com/${GITHUB_TOKEN}/': Could not resolve host  escadre.yaml:1:1\n    → check that git ls-remote origin works in this directory\n"
        )
    );
    // An API key no config names is masked too, whatever the command.
    s.fail_ls_remote("fatal: proxy said anthropic-canary-0001 and auth-canary-0002\n");
    for args in [&["plan"][..], &["state", "unlock", ID]] {
        let (code, _, stderr) = run(s
            .escadre()
            .args(args)
            .env("ANTHROPIC_API_KEY", "anthropic-canary-0001")
            .env("ANTHROPIC_AUTH_TOKEN", "auth-canary-0002"));
        assert_eq!(code, Some(1), "{args:?}");
        assert!(
            stderr.contains(": proxy said ${ANTHROPIC_API_KEY} and ${ANTHROPIC_AUTH_TOKEN}  "),
            "{args:?}: {stderr}"
        );
    }
}

#[test]
fn masks_a_git_line_before_cutting_it_in_every_command() {
    // GITHUB_TOKEN's value from character 191: cut first, `canary-tok` would be left, which no
    // masker knows.
    let s = Shared::new(WITH_TOOL);
    s.record_git();
    let pad = "a".repeat(190);
    s.fail_ls_remote(&format!("fatal: {pad}{TOKEN} refused\n"));
    let shown: String = format!("{pad}${{GITHUB_TOKEN}}")
        .chars()
        .take(200)
        .collect();
    let line = format!(
        "  ✕ can't read the state from origin: {shown}  escadre.yaml:1:1\n    → check that git ls-remote origin works in this directory\n"
    );
    for args in [&["plan"][..], &["plan", "--offline"], &["apply", "--yes"]] {
        let (code, _, stderr) = run(s.escadre().args(args).env("GITHUB_TOKEN", TOKEN));
        assert_eq!(
            (code, stderr.as_str()),
            (Some(1), line.as_str()),
            "{args:?}"
        );
    }
    let (code, _, stderr) = run(s
        .escadre()
        .args(["state", "unlock", ID])
        .env("GITHUB_TOKEN", TOKEN));
    assert_eq!(code, Some(1));
    assert!(stderr.contains(&shown), "{stderr}");
    assert!(!stderr.contains("canary"), "{stderr}");
}

#[test]
fn names_the_shared_state_where_earlier_messages_named_the_local_file() {
    let s = Shared::new(CONFIG);
    s.put_state("{\n  \"version\": 1,\n  \"agents\": {\n    \"old\": {\n      \"provider\": \"ghost\",\n      \"rights\": {\n        \"allow\": [],\n        \"ask\": [],\n        \"deny\": []\n      },\n      \"resources\": {}\n    }\n  }\n}\n");
    let (code, _, stderr) = run(s.escadre().arg("plan"));
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("  ✕ old: provider \"ghost\" isn't available for old\n    → install escadre-provider-ghost, or remove old from the state with escadre state push\n"),
        "{stderr}"
    );
    assert!(!stderr.contains(".escadre/state.json"), "{stderr}");
}

#[test]
fn describes_init_state_and_takes_it_on_apply_only() {
    let p = empty_project();
    let help = String::from_utf8(
        p.escadre()
            .args(["apply", "--help"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(
        help.lines()
            .any(|l| l.trim_start().starts_with("--init-state ")
                && l.ends_with("  Start the shared state from nothing (first apply only)")),
        "{help}"
    );
    for command in ["plan", "destroy", "drift", "validate", "status"] {
        let out = p
            .escadre()
            .args([command, "--init-state"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{command}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(
            stderr.contains("unexpected argument '--init-state'"),
            "{stderr}"
        );
    }
}

#[test]
fn ignores_init_state_with_the_local_backend() {
    let p = project(REVIEWER);
    p.escadre()
        .args(["apply", "--yes", "--init-state"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  + reviewer  claude-code  create\n      + allow  files.read\n\n  1 to create\n\n  ✓ reviewer  claude-code  created\n\n  Done. 1 created.\n");
}

#[test]
fn prints_the_same_plan_from_the_shared_state_as_from_the_local_one() {
    // `state` last, so every location is the same with and without it.
    let local = CONFIG.replacen("state:\n  backend: git\n", "", 1);
    let s = Shared::new(&local);
    s.escadre().args(["apply", "--yes"]).assert().code(0);
    let changed = local.replace(
        "    owner: \"@alice\"\n",
        "    owner: \"@bob\"\n    audience: private\n",
    );
    s.configure(&changed);
    let from_file = run(s.escadre().arg("plan"));
    assert_eq!(from_file.0, Some(0));
    assert!(
        from_file
            .1
            .contains("      ~ audience  private  (was shared)\n"),
        "{}",
        from_file.1
    );
    let json = std::fs::read_to_string(s.dir().join(".escadre/state.json")).unwrap();
    std::fs::remove_dir_all(s.dir().join(".escadre")).unwrap();
    s.configure(&format!("{changed}state:\n  backend: git\n"));
    s.put_state(&json);
    assert_eq!(run(s.escadre().arg("plan")), from_file);
    assert_eq!(run(s.escadre().args(["apply", "--yes"])).0, Some(0));
    let state: Value = serde_json::from_str(&s.state_json().unwrap()).unwrap();
    assert_eq!(state["agents"]["reviewer"]["owner"], "@bob");
    assert_eq!(state["agents"]["reviewer"]["audience"], "private");
}

/// A community provider that names `local-canary-0001` on stderr as it starts, then answers
/// every request with nothing to do.
const BOOT: &str = r#"#!/bin/sh
echo "boot: local-canary-0001" >&2
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"boot","protocol":1}' ;;
    *'"method":"check"'*|*'"method":"inspect"'*) r='{"diagnostics":[]}' ;;
    *'"method":"render"'*) r='{"resources":[]}' ;;
    *'"method":"read"'*) r='{"content":null}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

#[test]
fn never_reads_the_local_state_file_it_ignores_even_quietly() {
    // The local file records LOCAL_ONLY_TOKEN: read before the config resolves, as the local
    // backend reads it, it would mask what the plugin prints with that value.
    let local = "{\n  \"version\": 1,\n  \"agents\": {\n    \"old\": {\n      \"provider\": \"claude-code\",\n      \"rights\": {\n        \"allow\": [],\n        \"ask\": [],\n        \"deny\": []\n      },\n      \"resources\": {\n        \"file:/nowhere/old/CLAUDE.md\": {\n          \"label\": \"CLAUDE.md\",\n          \"vars\": [\n            \"LOCAL_ONLY_TOKEN\"\n          ],\n          \"hash\": \"sha256-0000000000000000000000000000000000000000000000000000000000000000\"\n        }\n      }\n    }\n  }\n}\n";
    let agents = "agents:\n  a:\n    provider: boot\n    role: ./reviewer.md\n";
    for (state, shown) in [
        ("state:\n  backend: git\n", "boot: local-canary-0001\n"),
        ("", "boot: ${LOCAL_ONLY_TOKEN}\n"),
    ] {
        let s = Shared::new(&format!("{state}{agents}"));
        s.fleet.install("escadre-provider-boot", BOOT);
        std::fs::create_dir_all(s.dir().join(".escadre")).unwrap();
        std::fs::write(s.dir().join(".escadre/state.json"), local).unwrap();
        let (_, _, stderr) = run(s
            .escadre()
            .arg("plan")
            .env("LOCAL_ONLY_TOKEN", "local-canary-0001"));
        assert!(stderr.contains(shown), "{state:?}: {stderr}");
    }
}

#[test]
fn words_and_locates_the_shared_state_in_the_json_document() {
    let s = applied(CONFIG);
    s.hold(&left());
    let (code, stdout, stderr) = run(s.escadre().args(["plan", "--json"]));
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        doc["diagnostics"],
        serde_json::json!([{
            "severity": "warning",
            "code": "state/in-use",
            "message": "escadre apply is using the state on origin, for alice@laptop since 2026-11-10 14:03 UTC, so it can change once that run finishes",
            "path": ["state"],
            "location": { "file": "escadre.yaml", "line": 1, "col": 1 }
        }])
    );
    // A recorded agent whose provider isn't installed here: its fix names the shared state.
    let mut state: Value = serde_json::from_str(&s.state_json().unwrap()).unwrap();
    let rights = state["agents"]["reviewer"]["rights"].clone();
    state["agents"]["ghost"] =
        serde_json::json!({ "provider": "nonexistent", "rights": rights, "resources": {} });
    s.put_state(&serde_json::to_string_pretty(&state).unwrap());
    let (code, stdout, stderr) = run(s.escadre().args(["plan", "--offline", "--json"]));
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    let doc: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        doc["diagnostics"][1],
        serde_json::json!({
            "severity": "error",
            "code": "provider/unavailable",
            "message": "provider \"nonexistent\" isn't available for ghost",
            "fix": "install escadre-provider-nonexistent, or remove ghost from the state with escadre state push",
            "agent": "ghost"
        }),
        "{stdout}"
    );
    assert_eq!(doc["diagnostics"][0]["code"], "state/in-use", "{stdout}");
}

/// A `proc-receive` hook on `origin` that refuses every push to `refname` with `reason`: unlike
/// `pre-receive`, whose refusal always reads `pre-receive hook declined`, the remote chooses the
/// summary git prints, as a hosting service's push protection does.
fn refuse_pushes(s: &Shared, refname: &str, reason: &str) {
    s.git(&s.origin(), &["config", "receive.procReceiveRefs", refname]);
    let report = format!("ng {refname} {reason}");
    s.hook(
        "proc-receive",
        &format!(
            "#!/bin/sh\nprintf '000eversion=1\\n0000'\nprintf '%04x%s\\n0000' {} '{report}'\n/bin/cat > /dev/null\n",
            report.len() + 5
        ),
    );
}

#[test]
fn masks_what_the_remote_says_refusing_a_push() {
    // GITHUB_TOKEN's value from the summary's character 191: cut first, `canary-tok` would be
    // left, which no masker knows.
    let pad = "a".repeat(164);
    let refused = format!("GH013: {pad}{TOKEN} found in this push");
    let shown: String = format!("[remote rejected] (GH013: {pad}${{GITHUB_TOKEN}}")
        .chars()
        .take(200)
        .collect();
    let s = Shared::new(WITH_TOOL);
    refuse_pushes(&s, LOCK, &refused);
    assert_eq!(
        run(s
            .escadre()
            .args(["apply", "--yes", "--init-state"])
            .env("GITHUB_TOKEN", TOKEN)),
        failed(&format!(
            "  ✕ can't lock the state on origin: {shown}  escadre.yaml:1:1\n    → check that git ls-remote origin works in this directory\n"
        ))
    );
    assert_eq!(s.on_origin(LOCK), None);
    // The lock lands; the save is refused and the lock removed.
    let s = Shared::new(WITH_TOOL);
    refuse_pushes(&s, STATE, &refused);
    assert_eq!(
        run(s
            .escadre()
            .args(["apply", "--yes", "--init-state"])
            .env("GITHUB_TOKEN", TOKEN)),
        (
            Some(1),
            format!("{PLAN}\n"),
            format!(
                "  ✕ reviewer: can't save the state to origin: {shown}  escadre.yaml:1:1\n    → check that git ls-remote origin works in this directory\n"
            )
        )
    );
    assert_eq!(s.on_origin(STATE), None);
    assert_eq!(s.on_origin(LOCK), None);
}
