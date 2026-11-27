//! `escadre state push <file>` (M9 spec §7.6, §7.10): replace the state with a file, under the
//! lock, with both backends: strict checks, a prompt, `--yes`, `--json`, the re-serialized bytes,
//! all four trailers, and the takeover of a state saved ahead of `main`.

mod common;

use std::io::{Read, Write};
use std::process::Stdio;

use common::git::{ID, LOCK, STATE, Shared, left};
use common::{REVIEWER, project};
use serde_json::{Value, json};

const CONFIG: &str = "state:\n  backend: git\ntools:\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${DOCS_TOKEN}\ntargets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    tools: [docs]\n    rights:\n      allow: [files.read]\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";

fn run(cmd: &mut assert_cmd::Command) -> (Option<i32>, String, String) {
    let out = cmd.output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// `CONFIG` applied once, with the shared state copied to `state.json` in the checkout, as §7.10
/// fetches it.
fn site() -> Shared {
    let s = Shared::new(CONFIG);
    s.escadre()
        .args(["apply", "--yes", "--init-state"])
        .env("DOCS_TOKEN", "docs-canary-0001")
        .assert()
        .code(0);
    std::fs::write(s.dir().join("state.json"), s.state_json().unwrap()).unwrap();
    s
}

fn shared_state(s: &Shared) -> Value {
    serde_json::from_str(&s.state_json().unwrap()).unwrap()
}

/// `state.json` in the checkout, after `change`.
fn edit(s: &Shared, change: impl FnOnce(&mut Value)) {
    let path = s.dir().join("state.json");
    let mut value: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    change(&mut value);
    std::fs::write(&path, serde_json::to_string_pretty(&value).unwrap() + "\n").unwrap();
}

/// `escadre <args>` in `s` with stdin and stdout on a terminal, through `script`, with `escadre()`'s
/// environment (R6).
fn on_a_terminal(s: &Shared, args: &[&str]) -> std::process::Child {
    let escadre = env!("CARGO_BIN_EXE_escadre");
    let mut cmd = std::process::Command::new("script");
    if cfg!(target_os = "macos") {
        cmd.args(["-q", "/dev/null", escadre]).args(args);
    } else {
        let line = format!("'{escadre}' {}", args.join(" "));
        cmd.args(["-qec", &line, "/dev/null"]);
    }
    cmd.env_clear().current_dir(s.dir());
    for (name, value) in s.escadre().get_envs() {
        if let Some(value) = value {
            cmd.env(name, value);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn pushes_a_file_as_the_shared_state_with_all_four_trailers() {
    let s = site();
    edit(&s, |v| v["agents"]["reviewer"]["owner"] = json!("@bob"));
    let head = s.head();
    assert_eq!(
        run(s.escadre().args(["state", "push", "state.json", "--yes"])),
        (
            Some(0),
            "\n  ✓ Saved state.json as the state on origin (1 agent).\n".to_string(),
            String::new()
        )
    );
    assert_eq!(shared_state(&s)["agents"]["reviewer"]["owner"], "@bob");
    let message = s.state_message().unwrap();
    let lines: Vec<&str> = message.trim_end().lines().collect();
    assert_eq!(lines[..3], ["escadre state push", "", "Who: ci"]);
    assert!(
        lines[3].starts_with("Lock: ") && lines[3].len() == "Lock: ".len() + 12,
        "{message}"
    );
    assert_eq!(lines[4], "Config: escadre.yaml");
    assert_eq!(lines[5], format!("Source: {head}"));
    assert_eq!(lines.len(), 6, "{message}");
    assert_eq!(s.on_origin(LOCK), None);
    // The next plan shows what the pushed state says about the hosts.
    let (code, stdout, _) = run(s.escadre().arg("plan"));
    assert_eq!(code, Some(0));
    assert!(
        stdout.contains("      ~ owner  @alice  (was @bob)\n"),
        "{stdout}"
    );
}

#[test]
fn creates_the_shared_state_from_the_local_one() {
    let local = CONFIG.replacen("state:\n  backend: git\n", "", 1);
    let s = Shared::new(&local);
    s.escadre()
        .args(["apply", "--yes"])
        .env("DOCS_TOKEN", "docs-canary-0001")
        .assert()
        .code(0);
    s.configure(&format!("state:\n  backend: git\n{local}"));
    assert_eq!(
        run(s
            .escadre()
            .args(["state", "push", ".escadre/state.json", "--yes"])),
        (
            Some(0),
            "\n  ✓ Saved .escadre/state.json as the state on origin (1 agent).\n".to_string(),
            String::new()
        )
    );
    let local_bytes = std::fs::read_to_string(s.dir().join(".escadre/state.json")).unwrap();
    assert_eq!(
        s.state_json().unwrap(),
        local_bytes,
        "the local backend's bytes, re-serialized"
    );
    std::fs::remove_dir_all(s.dir().join(".escadre")).unwrap();
    assert_eq!(
        run(s
            .escadre()
            .args(["apply", "--yes"])
            .env("DOCS_TOKEN", "docs-canary-0001")),
        (Some(0), NO_CHANGES.to_string(), String::new())
    );
}

#[test]
fn asks_before_replacing_and_changes_nothing_when_you_decline() {
    let s = site();
    edit(&s, |v| v["agents"]["reviewer"]["owner"] = json!("@bob"));
    let saved = s.on_origin(STATE);
    let mut child = on_a_terminal(&s, &["state", "push", "state.json"]);
    let mut stdout = child.stdout.take().unwrap();
    let mut seen = Vec::new();
    let mut buffer = [0u8; 512];
    while !String::from_utf8_lossy(&seen).contains("(y/N) ") {
        let n = stdout.read(&mut buffer).unwrap();
        assert!(n > 0, "no prompt in {:?}", String::from_utf8_lossy(&seen));
        seen.extend_from_slice(&buffer[..n]);
    }
    assert!(
        String::from_utf8_lossy(&seen)
            .contains("  Replace the state on origin (1 agent) with state.json (1 agent)? (y/N) "),
        "{}",
        String::from_utf8_lossy(&seen)
    );
    assert!(s.on_origin(LOCK).is_some(), "held while it asks");
    let lock: Value = serde_json::from_str(&s.lock_json().unwrap()).unwrap();
    assert_eq!(lock["command"], "state push");
    child.stdin.as_mut().unwrap().write_all(b"n\n").unwrap();
    stdout.read_to_end(&mut seen).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(0));
    assert!(String::from_utf8_lossy(&seen).contains("  Nothing changed."));
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), None);
}

#[test]
fn needs_confirmation_without_a_terminal_or_with_json() {
    let s = site();
    let saved = s.on_origin(STATE);
    let refusal = "  ✕ refusing to replace the state without confirmation  escadre.yaml:1:1\n    → run escadre state push state.json --yes\n";
    assert_eq!(
        run(s.escadre().args(["state", "push", "state.json"])),
        (Some(1), String::new(), refusal.to_string())
    );
    let (code, stdout, _) = run(s.escadre().args(["state", "push", "state.json", "--json"]));
    assert_eq!(code, Some(1));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["diagnostics"][0]["code"],
        "state/needs-confirmation"
    );
    assert!(document.get("statePush").is_none());
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), None, "locked, then unlocked");
}

#[test]
fn prints_state_push_as_json() {
    let s = site();
    let (code, stdout, _) =
        run(s
            .escadre()
            .args(["state", "push", "state.json", "--yes", "--json"]));
    assert_eq!(code, Some(0));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["command"], "state-push");
    assert_eq!(
        document["statePush"],
        json!({ "file": "state.json", "agents": 1, "previous": 1 })
    );
    let fresh = Shared::new(CONFIG);
    std::fs::write(fresh.dir().join("state.json"), s.state_json().unwrap()).unwrap();
    let (code, stdout, _) =
        run(fresh
            .escadre()
            .args(["state", "push", "state.json", "--yes", "--json"]));
    assert_eq!(code, Some(0));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["statePush"],
        json!({ "file": "state.json", "agents": 1, "previous": null })
    );
}

#[test]
fn names_a_pushed_file_it_doesnt_show_as_null_in_json() {
    // M9 spec §4.2: a value not shown is `null` in `--json`, and the text says why.
    let s = site();
    let secret = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
    std::fs::rename(s.dir().join("state.json"), s.dir().join(secret)).unwrap();
    let (code, stdout, _) = run(s
        .escadre()
        .args(["state", "push", secret, "--yes", "--json"]));
    assert_eq!(code, Some(0));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["statePush"],
        json!({ "file": null, "agents": 1, "previous": 1 })
    );
    assert!(!stdout.contains(secret), "{stdout}");
    let (code, stdout, _) = run(s.escadre().args(["state", "push", secret, "--yes"]));
    assert_eq!(
        (code, stdout.as_str()),
        (
            Some(0),
            "\n  ✓ Saved a file (it looks like it holds a secret, so it isn't shown) as the state on origin (1 agent).\n"
        )
    );
}

#[test]
fn saves_the_reserialized_state_not_the_files_bytes() {
    let s = site();
    let value: Value = serde_json::from_str(&s.state_json().unwrap()).unwrap();
    std::fs::write(s.dir().join("state.json"), value.to_string()).unwrap();
    let saved = s.on_origin(STATE);
    assert_eq!(
        run(s.escadre().args(["state", "push", "state.json", "--yes"])).0,
        Some(0)
    );
    assert_eq!(s.on_origin(STATE), saved, "the same state: nothing to save");
    edit(&s, |v| v["agents"]["reviewer"]["owner"] = json!("@bob"));
    let compact: Value =
        serde_json::from_str(&std::fs::read_to_string(s.dir().join("state.json")).unwrap())
            .unwrap();
    std::fs::write(s.dir().join("state.json"), compact.to_string()).unwrap();
    assert_eq!(
        run(s.escadre().args(["state", "push", "state.json", "--yes"])).0,
        Some(0)
    );
    assert_eq!(
        s.state_json().unwrap(),
        serde_json::to_string_pretty(&compact).unwrap() + "\n"
    );
}

#[test]
fn refuses_a_shared_audience_an_unknown_field_and_secrets_without_printing_them() {
    let s = site();
    let saved = s.on_origin(STATE);
    let push = |s: &Shared| {
        run(s
            .escadre()
            .args(["state", "push", "state.json", "--yes"])
            .env("DOCS_TOKEN", "docs-canary-0001"))
    };
    edit(&s, |v| {
        v["agents"]["reviewer"]["audience"] = json!("shared")
    });
    assert_eq!(
        push(&s),
        (Some(1), String::new(), "  ✕ state.json: agents.reviewer.audience isn't private (a shared agent's record has no audience)\n    → fix state.json, then rerun escadre state push\n".to_string())
    );
    edit(&s, |v| {
        v["agents"]["reviewer"]
            .as_object_mut()
            .unwrap()
            .remove("audience");
        v["agents"]["reviewer"]["note"] = json!("keep");
    });
    assert_eq!(
        push(&s).2,
        "  ✕ state.json has an unknown field \"note\" at agents.reviewer\n    → fix state.json, then rerun escadre state push\n"
    );
    edit(&s, |v| {
        v["agents"]["reviewer"]
            .as_object_mut()
            .unwrap()
            .remove("note");
        let first = v["agents"]["reviewer"]["resources"]
            .as_object_mut()
            .unwrap()
            .values_mut()
            .next()
            .unwrap();
        first["label"] = json!("CLAUDE.md docs-canary-0001");
    });
    let (code, stdout, stderr) = push(&s);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert_eq!(
        stderr,
        "  ✕ state.json has something that looks like a secret at agents.reviewer.resources[0].label\n    → remove it; state never holds secrets\n"
    );
    // From `.env` too: read for this check only.
    std::fs::write(s.dir().join(".env"), "DOCS_TOKEN=docs-canary-0001\n").unwrap();
    let (code, _, stderr) = run(s.escadre().args(["state", "push", "state.json", "--yes"]));
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("looks like a secret at agents.reviewer.resources[0].label"),
        "{stderr}"
    );
    assert!(!stderr.contains("docs-canary-0001"));
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), None, "refused before locking");
}

#[test]
fn checks_the_checkout_but_not_the_source_and_takes_over_a_state_saved_ahead() {
    let s = site();
    let json = std::fs::read_to_string(s.dir().join("state.json")).unwrap();
    // A state saved from a branch main doesn't have.
    s.git(s.dir(), &["checkout", "-q", "-b", "feature"]);
    std::fs::write(s.dir().join("notes.md"), "a branch\n").unwrap();
    let branch = s.commit_all("Try a branch");
    s.git(s.dir(), &["push", "-q", "origin", "feature"]);
    s.git(s.dir(), &["checkout", "-q", "main"]);
    // The branch's commit took `state.json` with it.
    std::fs::write(s.dir().join("state.json"), &json).unwrap();
    s.put(STATE, "state.json", json.as_bytes(), &format!("escadre apply\n\nWho: alice@laptop\nLock: {ID}\nConfig: escadre.yaml\nSource: {branch}\n"));
    let (code, _, stderr) = run(s
        .escadre()
        .args(["apply", "--yes"])
        .env("DOCS_TOKEN", "docs-canary-0001"));
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("which isn't in this checkout's history"),
        "{stderr}"
    );
    // An uncommitted role stops the push like an apply.
    std::fs::write(s.dir().join("reviewer.md"), "Review carefully.\n").unwrap();
    let (code, _, stderr) = run(s.escadre().args(["state", "push", "state.json", "--yes"]));
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with("  ✕ reviewer.md isn't committed"),
        "{stderr}"
    );
    s.git(s.dir(), &["checkout", "-q", "--", "reviewer.md"]);
    // From main: the push takes the state over, and the next apply runs.
    let head = s.head();
    assert_eq!(
        run(s.escadre().args(["state", "push", "state.json", "--yes"])).0,
        Some(0)
    );
    assert!(
        s.state_message()
            .unwrap()
            .trim_end()
            .ends_with(&format!("Source: {head}"))
    );
    assert_eq!(
        run(s
            .escadre()
            .args(["apply", "--yes"])
            .env("DOCS_TOKEN", "docs-canary-0001")),
        (Some(0), NO_CHANGES.to_string(), String::new())
    );
}

#[test]
fn takes_force_unlock_and_refuses_while_a_run_holds_the_lock() {
    let s = site();
    s.hold(&left());
    let (code, _, stderr) = run(s.escadre().args(["state", "push", "state.json", "--yes"]));
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with("  ✕ escadre apply is using the state on origin, for alice@laptop"),
        "{stderr}"
    );
    let (code, stdout, stderr) =
        run(s
            .escadre()
            .args(["state", "push", "state.json", "--yes", "--force-unlock", ID]));
    assert_eq!(code, Some(0));
    assert_eq!(
        stderr,
        "  ! removed lock 3f9a1c07b2de, taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC  escadre.yaml:1:1\n"
    );
    assert_eq!(
        stdout,
        "\n  ✓ Saved state.json as the state on origin (1 agent).\n"
    );
    assert_eq!(s.on_origin(LOCK), None);
}

#[test]
fn replaces_the_local_state_file_under_the_lock() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let mut value: Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    value["agents"]["reviewer"]["rights"]["allow"] = json!([]);
    std::fs::write(p.path("state.json"), value.to_string()).unwrap();
    p.escadre()
        .args(["state", "push", "state.json", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ✓ Saved state.json as .escadre/state.json (1 agent).\n");
    assert_eq!(
        p.read(".escadre/state.json"),
        serde_json::to_string_pretty(&value).unwrap() + "\n"
    );
    assert!(!p.path(".escadre/state.lock").exists());
    p.escadre()
        .args(["state", "push", "state.json"])
        .assert()
        .code(1)
        .stderr("  ✕ refusing to replace the state without confirmation\n    → run escadre state push state.json --yes\n");
}

#[test]
fn describes_state_push_in_help() {
    let p = common::empty_project();
    let help = String::from_utf8(
        p.escadre()
            .args(["state", "--help"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(
        help.lines().any(|l| l.trim_start().starts_with("push ")
            && l.ends_with("  Replace the state with a file, under the lock")),
        "{help}"
    );
    let help = String::from_utf8(
        p.escadre()
            .args(["state", "push", "--help"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(
        help.contains("Usage: escadre state push [OPTIONS] <file>"),
        "{help}"
    );
    // Under the State heading, as on apply, destroy and import.
    assert!(
        help.contains("\nState:\n      --force-unlock <id>  Remove the lock an interrupted run left, then continue\n"),
        "{help}"
    );
    let help = String::from_utf8(
        p.escadre()
            .args(["state", "unlock", "--help"])
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(
        help.contains("\n  <id>  The lock's id, as the message about it names it\n"),
        "{help}"
    );
    let out = p.escadre().args(["state", "push"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
}

/// Reads what `child` prints up to and including `until`.
fn read_until(child: &mut std::process::Child, until: &str) -> String {
    let stdout = child.stdout.as_mut().unwrap();
    let mut seen = Vec::new();
    let mut buffer = [0u8; 512];
    while !String::from_utf8_lossy(&seen).contains(until) {
        let n = stdout.read(&mut buffer).unwrap();
        assert!(
            n > 0,
            "no {until:?} in {:?}",
            String::from_utf8_lossy(&seen)
        );
        seen.extend_from_slice(&buffer[..n]);
    }
    String::from_utf8_lossy(&seen).into_owned()
}

#[test]
fn asks_before_creating_the_shared_state_and_saves_when_you_agree() {
    let s = site();
    let fresh = Shared::new(CONFIG);
    std::fs::write(fresh.dir().join("state.json"), s.state_json().unwrap()).unwrap();
    let mut child = on_a_terminal(&fresh, &["state", "push", "state.json"]);
    let seen = read_until(&mut child, "(y/N) ");
    assert!(
        seen.contains("  Create the state on origin from state.json (1 agent)? (y/N) "),
        "{seen}"
    );
    child.stdin.as_mut().unwrap().write_all(b"y\n").unwrap();
    let mut rest = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut rest)
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(0));
    assert!(
        rest.contains("✓ Saved state.json as the state on origin (1 agent)."),
        "{rest}"
    );
    assert_eq!(fresh.state_json(), s.state_json());
    assert_eq!(fresh.on_origin(LOCK), None);
}

#[test]
fn refuses_a_file_it_cant_read_before_locking() {
    let s = site();
    let saved = s.on_origin(STATE);
    assert_eq!(
        run(s.escadre().args(["state", "push", "missing.json", "--yes"])),
        (
            Some(1),
            String::new(),
            "  ✕ can't read missing.json: No such file or directory (os error 2)\n    → fix missing.json, then rerun escadre state push\n".to_string()
        )
    );
    std::fs::write(
        s.dir().join("state.json"),
        "{ \"version\": 2, \"agents\": {} }\n",
    )
    .unwrap();
    assert_eq!(
        run(s.escadre().args(["state", "push", "state.json", "--yes"])).2,
        "  ✕ state.json was written by a newer version of Escadre\n    → upgrade escadre\n"
    );
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), None);
}

#[test]
fn replaces_a_shared_state_that_cant_be_read_or_was_written_for_a_moved_file() {
    let s = site();
    let json = std::fs::read_to_string(s.dir().join("state.json")).unwrap();
    let apply = |s: &Shared| {
        run(s
            .escadre()
            .args(["apply", "--yes"])
            .env("DOCS_TOKEN", "docs-canary-0001"))
    };
    // A state that isn't JSON: apply refuses, and its fix is state push.
    s.put_state("{ not json");
    let (code, _, stderr) = apply(&s);
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("save a good copy with escadre state push"),
        "{stderr}"
    );
    assert_eq!(
        run(s.escadre().args(["state", "push", "state.json", "--yes"])),
        (
            Some(0),
            "\n  ✓ Saved state.json as the state on origin (1 agent).\n".to_string(),
            String::new()
        )
    );
    assert_eq!(apply(&s), (Some(0), NO_CHANGES.to_string(), String::new()));
    // A state written for a file this checkout doesn't have: the push records this one.
    let head = s.head();
    s.put(STATE, "state.json", json.as_bytes(), &format!("escadre apply\n\nWho: alice@laptop\nLock: {ID}\nConfig: old/escadre.yaml\nSource: {head}\n"));
    let (code, _, stderr) = apply(&s);
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("was written for old/escadre.yaml"),
        "{stderr}"
    );
    assert_eq!(
        run(s.escadre().args(["state", "push", "state.json", "--yes"])).0,
        Some(0)
    );
    assert!(
        s.state_message()
            .unwrap()
            .contains("\nConfig: escadre.yaml\n")
    );
    assert_eq!(apply(&s), (Some(0), NO_CHANGES.to_string(), String::new()));
}

#[test]
fn stops_with_state_lock_lost_when_its_lock_goes_before_the_read() {
    for (then, how, left) in [
        (
            "git update-ref refs/escadre/lock refs/heads/main",
            "replaced",
            true,
        ),
        ("git update-ref -d refs/escadre/lock", "removed", false),
    ] {
        let s = site();
        edit(&s, |v| v["agents"]["reviewer"]["owner"] = json!("@bob"));
        s.hook(
            "post-receive",
            &format!("#!/bin/sh\nwhile read old new ref; do\n  if [ \"$ref\" = refs/escadre/lock ]; then\n    case $new in *[!0]*) {then};; esac\n  fi\ndone\nexit 0\n"),
        );
        let saved = s.on_origin(STATE);
        let (code, stdout, stderr) =
            run(s.escadre().args(["state", "push", "state.json", "--yes"]));
        assert_eq!((code, stdout.as_str()), (Some(1), ""), "{how}: {stderr}");
        let id: String = stderr
            .strip_prefix("  ✕ this run's lock (")
            .unwrap_or_default()
            .chars()
            .take(12)
            .collect();
        assert_eq!(
            stderr,
            format!(
                "  ✕ this run's lock ({id}) was {how} while it ran  escadre.yaml:1:1\n    → run escadre plan to check the state, then run escadre state push again\n"
            ),
            "{how}: said once"
        );
        assert_eq!(s.on_origin(STATE), saved, "{how}: nothing saved");
        assert_eq!(
            s.on_origin(LOCK).is_some(),
            left,
            "{how}: the other lock stays"
        );
    }
}

#[test]
fn validates_the_config_before_it_reads_the_file() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let state = p.read(".escadre/state.json");
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  reviewer:\n    provider: nope\n    role: ./reviewer.md\n",
    )
    .unwrap();
    let out = p
        .escadre()
        .args(["state", "push", "missing.json", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("  ✕ reviewer: unknown provider \"nope\""),
        "{stderr}"
    );
    assert!(!stderr.contains("missing.json"), "{stderr}");
    assert_eq!(p.read(".escadre/state.json"), state);
}

#[test]
fn needs_yes_with_json_even_on_a_terminal() {
    let s = site();
    edit(&s, |v| v["agents"]["reviewer"]["owner"] = json!("@bob"));
    let saved = s.on_origin(STATE);
    let mut child = on_a_terminal(&s, &["state", "push", "state.json", "--json"]);
    // An answer is waiting and stdin then closes: a prompt would take it and save, never hang.
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(b"y\n").unwrap();
    drop(stdin);
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1), "{out}");
    assert!(!out.contains("(y/N)"), "{out}");
    assert!(
        out.contains("\"code\": \"state/needs-confirmation\""),
        "{out}"
    );
    assert_eq!(s.on_origin(STATE), saved);
    assert_eq!(s.on_origin(LOCK), None);
}

#[test]
fn refuses_its_file_before_it_locks() {
    let s = site();
    let held = s.hold(&left());
    let saved = s.on_origin(STATE);
    let push = |s: &Shared, file: &str| {
        run(s
            .escadre()
            .args(["state", "push", file, "--yes"])
            .env("DOCS_TOKEN", "docs-canary-0001"))
    };
    assert_eq!(
        push(&s, "missing.json"),
        (
            Some(1),
            String::new(),
            "  ✕ can't read missing.json: No such file or directory (os error 2)\n    → fix missing.json, then rerun escadre state push\n".to_string()
        )
    );
    assert_eq!(s.on_origin(LOCK).as_deref(), Some(held.as_str()));
    edit(&s, |v| {
        let first = v["agents"]["reviewer"]["resources"]
            .as_object_mut()
            .unwrap()
            .values_mut()
            .next()
            .unwrap();
        first["label"] = json!("CLAUDE.md docs-canary-0001");
    });
    assert_eq!(
        push(&s, "state.json"),
        (
            Some(1),
            String::new(),
            "  ✕ state.json has something that looks like a secret at agents.reviewer.resources[0].label\n    → remove it; state never holds secrets\n".to_string()
        )
    );
    assert_eq!(s.on_origin(LOCK).as_deref(), Some(held.as_str()));
    std::fs::write(
        s.dir().join("state.json"),
        "{ \"version\": 2, \"agents\": {} }\n",
    )
    .unwrap();
    assert_eq!(
        push(&s, "state.json"),
        (
            Some(1),
            String::new(),
            "  ✕ state.json was written by a newer version of Escadre\n    → upgrade escadre\n"
                .to_string()
        )
    );
    assert_eq!(s.on_origin(LOCK).as_deref(), Some(held.as_str()));
    assert_eq!(s.on_origin(STATE), saved);
}

#[test]
fn counts_a_shared_state_that_cant_be_read_as_0_agents_in_json() {
    let s = site();
    let push = |s: &Shared| {
        let (code, stdout, _) =
            run(s
                .escadre()
                .args(["state", "push", "state.json", "--yes", "--json"]));
        assert_eq!(code, Some(0), "{stdout}");
        let document: Value = serde_json::from_str(&stdout).unwrap();
        document["statePush"].clone()
    };
    s.put_state("{ not json");
    assert_eq!(
        push(&s),
        json!({ "file": "state.json", "agents": 1, "previous": 0 })
    );
    // A state commit without state.json holds no state at all.
    let head = s.head();
    s.put(
        STATE,
        "notes.txt",
        b"nothing\n",
        &format!(
            "escadre apply\n\nWho: alice@laptop\nLock: {ID}\nConfig: escadre.yaml\nSource: {head}\n"
        ),
    );
    assert_eq!(
        push(&s),
        json!({ "file": "state.json", "agents": 1, "previous": null })
    );
}

#[test]
fn says_when_it_cant_write_the_local_state() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let before = p.read(".escadre/state.json");
    let mut value: Value = serde_json::from_str(&before).unwrap();
    value["agents"]["reviewer"]["rights"]["allow"] = json!([]);
    std::fs::write(p.path("state.json"), value.to_string()).unwrap();
    // The atomic write's temporary file can't be created.
    std::fs::create_dir(p.path(".escadre/state.json.tmp")).unwrap();
    let out = p
        .escadre()
        .args(["state", "push", "state.json", "--yes", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document["diagnostics"][0],
        json!({
            "severity": "error",
            "code": "state/write-failed",
            "message": "can't write .escadre/state.json: Is a directory (os error 21)",
        })
    );
    assert!(document.get("statePush").is_none());
    assert_eq!(p.read(".escadre/state.json"), before);
    assert!(!p.path(".escadre/state.lock").exists());
    p.escadre()
        .args(["state", "push", "state.json", "--yes"])
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ can't write .escadre/state.json: Is a directory (os error 21)\n");
}

#[test]
fn says_to_push_again_when_the_state_moved_under_its_lock() {
    let s = site();
    edit(&s, |v| v["agents"]["reviewer"]["owner"] = json!("@bob"));
    let mut child = on_a_terminal(&s, &["state", "push", "state.json"]);
    read_until(&mut child, "(y/N) ");
    // Another run saves while this one waits at the prompt, holding the lock.
    let moved = s.put_state(&s.state_json().unwrap());
    child.stdin.as_mut().unwrap().write_all(b"y\n").unwrap();
    let mut rest = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut rest)
        .unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1), "{rest}");
    assert!(
        rest.contains("the state on origin changed while this run held the lock  escadre.yaml:1:1\r\n    → someone removed the lock with --force-unlock: run escadre plan, then run escadre state push again\r\n"),
        "{rest:?}"
    );
    assert_eq!(s.on_origin(STATE), Some(moved), "nothing saved");
    assert_eq!(s.on_origin(LOCK), None, "unlocked");
}
