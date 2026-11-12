mod common;

use common::{Fleet, REVIEWER, hold_a_value, project};
use serde_json::{Value, json};

/// `serde_json::to_string_pretty(value)` plus a newline: what `--json` prints.
fn document(value: Value) -> String {
    serde_json::to_string_pretty(&value).unwrap() + "\n"
}

fn parse(stdout: &[u8]) -> Value {
    serde_json::from_slice(stdout).unwrap()
}

#[test]
fn validates_as_json() {
    project(REVIEWER)
        .escadre()
        .args(["validate", "--json"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(document(json!({
            "version": 1,
            "command": "validate",
            "ok": true,
            "diagnostics": [],
            "agents": ["reviewer"]
        })));
}

#[test]
fn plans_remote_agents_as_json_without_color() {
    let f = Fleet::new(
        "targets:\n  ci:\n    hosts: [ci-1.internal, ci-2.internal]\nagents:\n  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    rights:\n      allow: [files.read]\n",
    );
    let resource = |host: &str, label: &str| {
        json!({
            "id": format!("ssh://{host}/file:{}/agents/reviewer/{label}", f.home(host).display()),
            "host": host,
            "label": label,
            "action": "create"
        })
    };
    f.escadre()
        .args(["plan", "--json"])
        .env("FORCE_COLOR", "1")
        .assert()
        .code(0)
        .stderr("")
        .stdout(document(json!({
            "version": 1,
            "command": "plan",
            "ok": true,
            "diagnostics": [],
            "changes": [{
                "agent": "reviewer",
                "provider": "claude-code",
                "target": "ci",
                "action": "create",
                "afterCreate": false,
                "rights": [{ "sign": "+", "level": "allow", "right": "files.read" }],
                "resources": [
                    resource("ci-1.internal", "CLAUDE.md"),
                    resource("ci-1.internal", ".claude/settings.json"),
                    resource("ci-2.internal", "CLAUDE.md"),
                    resource("ci-2.internal", ".claude/settings.json"),
                ]
            }],
            "summary": { "create": 1, "update": 0, "destroy": 0 }
        })));
}

#[test]
fn refuses_to_apply_or_destroy_as_json_without_yes() {
    let p = project(REVIEWER);
    let out = p
        .escadre()
        .args(["apply", "--json"])
        .assert()
        .code(1)
        .stderr("");
    let doc = parse(&out.get_output().stdout);
    assert_eq!(doc["ok"], false);
    assert_eq!(
        doc["diagnostics"],
        json!([{
            "severity": "error",
            "code": "apply/needs-confirmation",
            "message": "refusing to apply without confirmation",
            "fix": "run escadre apply --yes"
        }])
    );
    assert_eq!(doc["changes"][0]["action"], "create");
    assert_eq!(
        doc["summary"],
        json!({ "create": 1, "update": 0, "destroy": 0 })
    );
    assert!(doc.get("applied").is_none());
    assert!(!p.path("ws").exists());

    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let out = p
        .escadre()
        .args(["destroy", "--json"])
        .assert()
        .code(1)
        .stderr("");
    let doc = parse(&out.get_output().stdout);
    assert_eq!(doc["diagnostics"][0]["code"], "destroy/needs-confirmation");
    assert_eq!(doc["diagnostics"][0]["fix"], "run escadre destroy --yes");
    assert_eq!(doc["changes"][0]["action"], "destroy");
    assert!(p.path("ws/CLAUDE.md").exists());
}

#[test]
fn applies_and_destroys_as_json() {
    let p = project(REVIEWER);
    let out = p
        .escadre()
        .args(["apply", "--json", "--yes"])
        .assert()
        .code(0)
        .stderr("");
    let doc = parse(&out.get_output().stdout);
    assert_eq!(doc["ok"], true);
    assert_eq!(
        doc["applied"],
        json!([{ "agent": "reviewer", "provider": "claude-code", "action": "create" }])
    );
    let labels: Vec<&str> = doc["changes"][0]["resources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["CLAUDE.md", ".claude/settings.json", ".mcp.json"]);
    assert!(doc["changes"][0]["resources"][0].get("content").is_none());

    let unchanged = p.escadre().args(["apply", "--json"]).assert().code(0);
    let doc = parse(&unchanged.get_output().stdout);
    assert_eq!(
        (&doc["changes"], &doc["summary"]),
        (
            &json!([]),
            &json!({ "create": 0, "update": 0, "destroy": 0 })
        )
    );
    assert!(doc.get("applied").is_none());

    let out = p
        .escadre()
        .args(["destroy", "--json", "-y"])
        .assert()
        .code(0)
        .stderr("");
    let doc = parse(&out.get_output().stdout);
    assert_eq!(doc["command"], "destroy");
    assert_eq!(doc["changes"][0]["resources"][0]["action"], "delete");
    assert_eq!(
        doc["applied"],
        json!([{ "agent": "reviewer", "provider": "claude-code", "action": "destroy" }])
    );
}

#[test]
fn reports_drift_as_json() {
    let f = Fleet::new(
        "targets:\n  ci:\n    hosts: [ci-1.internal, ci-2.internal]\nagents:\n  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n",
    );
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(
        f.home("ci-2.internal").join("agents/reviewer/CLAUDE.md"),
        "edited\n",
    )
    .unwrap();
    f.escadre()
        .args(["drift", "--json"])
        .assert()
        .code(2)
        .stderr("")
        .stdout(document(json!({
            "version": 1,
            "command": "drift",
            "ok": true,
            "diagnostics": [],
            "drift": [{ "agent": "reviewer", "host": "ci-2.internal", "label": "CLAUDE.md", "kind": "changed" }]
        })));
}

#[test]
fn reports_an_unchecked_resource_as_json() {
    let p = project(REVIEWER);
    hold_a_value(&p);
    p.escadre()
        .args(["drift", "--json"])
        .env_remove("DRIFT_TEST_TOKEN")
        .assert()
        .code(0)
        .stderr("")
        .stdout(document(json!({
            "version": 1,
            "command": "drift",
            "ok": true,
            "diagnostics": [],
            "drift": [{ "agent": "reviewer", "label": "CLAUDE.md", "kind": "unchecked", "unset": ["DRIFT_TEST_TOKEN"] }]
        })));
}

#[test]
fn keeps_warnings_in_the_document() {
    let p = project(REVIEWER);
    std::fs::create_dir_all(p.home.path().join(".claude")).unwrap();
    std::fs::write(
        p.home.path().join(".claude/settings.json"),
        r#"{"permissions":{"allow":["Bash"]}}"#,
    )
    .unwrap();
    let out = p
        .escadre()
        .args(["plan", "--json"])
        .assert()
        .code(0)
        .stderr("");
    let doc = parse(&out.get_output().stdout);
    assert_eq!(doc["ok"], true);
    assert_eq!(doc["diagnostics"][0]["severity"], "warning");
    assert_eq!(doc["diagnostics"][0]["code"], "claude-code/user-rights");
    assert_eq!(doc["diagnostics"][0]["agent"], "reviewer");
}

#[test]
fn reports_failures_as_a_document() {
    let p = project(REVIEWER);
    let elsewhere = tempfile::TempDir::new().unwrap();
    p.escadre_in(elsewhere.path())
        .args(["plan", "--json"])
        .assert()
        .code(1)
        .stderr("")
        .stdout(document(json!({
            "version": 1,
            "command": "plan",
            "ok": false,
            "diagnostics": [{
                "severity": "error",
                "code": "config/not-found",
                "message": "can't find escadre.yaml here or in any parent directory",
                "fix": "create it, or pass --config <path>"
            }]
        })));

    let f = Fleet::new(
        "targets:\n  ci:\n    hosts: [down.internal]\nagents:\n  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n",
    );
    f.escadre()
        .args(["apply", "--json", "--yes"])
        .assert()
        .code(1)
        .stderr("")
        .stdout(document(json!({
            "version": 1,
            "command": "apply",
            "ok": false,
            "diagnostics": [{
                "severity": "error",
                "code": "ssh/unreachable",
                "message": "can't reach down.internal: ssh: connect to host down.internal port 22: Connection refused",
                "fix": "check that ssh down.internal works without a password prompt",
                "agent": "reviewer",
                "host": "down.internal"
            }]
        })));
}
