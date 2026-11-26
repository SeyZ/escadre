//! `status` with shared state (M9 spec §7.7, §7.9, §4.3): read like `plan`, unlocked, with the
//! `imported` state and the shared state named when there's no agent.

mod common;

use common::git::{LOCK, Shared, left};
use serde_json::{Value, json};

const CONFIG: &str = "state:\n  backend: git\nagents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    workspace: ./ws\n    role: ./reviewer.md\n";
const IMPORTED: &str = "  ! triager was imported, and waits for a commit that adds it to escadre.yaml  escadre.yaml:1:1\n    → merge the change that adds it, or remove it from the state with escadre state push\n";

fn run(cmd: &mut assert_cmd::Command) -> (Option<i32>, String, String) {
    let out = cmd.output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// `CONFIG` applied, then `triager` (on `codex`) added to the shared state's `imported`.
fn with_triager() -> Shared {
    let s = Shared::new(CONFIG);
    s.escadre()
        .args(["apply", "--yes", "--init-state"])
        .assert()
        .code(0);
    let mut state: Value = serde_json::from_str(&s.state_json().unwrap()).unwrap();
    state["imported"] = json!({ "triager": { "provider": "codex", "rights": { "allow": [], "ask": [], "deny": [] }, "resources": {} } });
    s.put_state(&(serde_json::to_string_pretty(&state).unwrap() + "\n"));
    s
}

#[test]
fn shows_imported_agents_the_config_lacks_and_exits_0() {
    let s = with_triager();
    assert_eq!(
        run(s.escadre().arg("status")),
        (
            Some(0),
            "\n  reviewer  claude-code  ok\n  triager   codex        imported\n\n  2 agents: 1 ok, 1 imported\n".to_string(),
            IMPORTED.to_string()
        )
    );
    let (code, stdout, _) = run(s.escadre().args(["status", "--json"]));
    assert_eq!(code, Some(0));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["status"],
        json!([
            { "agent": "reviewer", "provider": "claude-code", "state": "ok" },
            { "agent": "triager", "provider": "codex", "state": "imported" }
        ])
    );
    assert_eq!(s.on_origin(LOCK), None, "status never locks");
}

#[test]
fn says_the_lock_is_in_use_and_still_never_locks() {
    let s = with_triager();
    let lock = s.hold(&left());
    let (code, stdout, stderr) = run(s.escadre().arg("status"));
    assert_eq!(code, Some(0));
    assert!(
        stdout.ends_with("\n  2 agents: 1 ok, 1 imported\n"),
        "{stdout}"
    );
    assert_eq!(
        stderr,
        format!(
            "  ! escadre apply is using the state on origin, for alice@laptop since 2026-11-10 14:03 UTC, so it can change once that run finishes  escadre.yaml:1:1\n{IMPORTED}"
        )
    );
    assert_eq!(s.on_origin(LOCK), Some(lock));
}

#[test]
fn says_no_agents_in_escadre_yaml_or_the_state_on_origin() {
    let s = Shared::new("state:\n  backend: git\nagents: {}\n");
    assert_eq!(
        run(s.escadre().arg("status")),
        (
            Some(0),
            "\n  No agents in escadre.yaml or the state on origin.\n".to_string(),
            "  ! origin has no state at refs/escadre/state yet, so this starts from nothing  escadre.yaml:1:1\n    → if this repository has applied before, find the state before you apply\n".to_string()
        )
    );
}
