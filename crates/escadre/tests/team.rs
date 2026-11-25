//! `validate` with owners, audiences, people and a state backend (M9 spec §2, §3.1, §4.1).

mod common;

use common::project_with;
use serde_json::{Value, json};

/// An obviously fake token that is a valid handle with an `@` in front.
const SECRET: &str = "ghp_FAKEfake0123456789FAKEfake0123456789";

/// `reviewer` on `claude-code`, with `lines` (each indented four spaces) after `provider`.
fn reviewer(lines: &str) -> String {
    format!(
        "agents:\n  reviewer:\n    provider: claude-code\n{lines}    workspace: ./ws\n    role: ./reviewer.md\n"
    )
}

#[test]
fn validates_owners_audiences_people_and_a_git_backend() {
    let config = format!(
        "state:\n  backend: git\n  remote: origin\n  prefix: refs/escadre\n\npeople:\n  \"@alice\":\n    slack: U024BE7LH\n    telegram: 123456789\n\n{}",
        reviewer("    owner: \"@alice\"\n    audience: private\n")
    );
    project_with(&config)
        .escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n")
        .stderr("");
}

#[test]
fn suggests_quotes_for_an_owner_written_with_a_bare_at() {
    project_with(&reviewer("    owner: @alice\n"))
        .escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ unexpected character: `@'  escadre.yaml:4:12\n    → put values that start with @ in quotes, e.g. owner: \"@alice\"\n");
}

#[test]
fn names_the_agent_whose_owner_or_audience_is_wrong() {
    project_with(&reviewer("    owner: alice\n    audience: team\n"))
        .escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer: \"alice\" isn't an email, a @handle or a @org/team  escadre.yaml:4:5\n    → write owner: \"@alice\", with the quotes\n  ✕ reviewer: unknown audience \"team\"  escadre.yaml:5:5\n    → use private or shared\n");
}

#[test]
fn reports_people_and_state_problems_without_an_agent() {
    let config = format!(
        "state:\n  backend: git\n  prefix: refs/escadre/state/eu\npeople:\n  \"@acme/support\": {{}}\n  \"@alice\":\n    slack: bob\n{}",
        reviewer("")
    );
    project_with(&config)
        .escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ \"refs/escadre/state/eu\" isn't a valid state prefix  escadre.yaml:3:3\n    → use refs/ and lowercase names other than state and lock, e.g. refs/escadre/eu\n  ✕ \"@acme/support\" is a team, and people lists persons  escadre.yaml:5:3\n    → remove it from people\n  ✕ \"bob\" isn't a Slack member ID  escadre.yaml:7:5\n    → copy the member ID from the person's Slack profile, e.g. U024BE7LH\n");
}

#[test]
fn never_prints_the_credentials_in_a_remote_url() {
    let config = format!(
        "state:\n  backend: git\n  remote: https://x-access-token:SECRET@github.com/acme/agents.git\n{}",
        reviewer("")
    );
    let p = project_with(&config);
    p.escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ state.remote has credentials in it  escadre.yaml:3:3\n    → remove them from the URL, git reads them from its credential helper\n");
    let out = p.escadre().args(["validate", "--json"]).output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stdout.contains("state/remote-credentials") && !stdout.contains("SECRET"),
        "{stdout}"
    );
}

#[test]
fn refuses_an_unknown_state_backend() {
    project_with(&format!("state:\n  backend: s3\n{}", reviewer("")))
        .escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ unknown state backend \"s3\"  escadre.yaml:2:3\n    → use local or git\n");
}

/// DECISIONS 130 (a), (b): a secret-looking people key or owner is never shown, in the text or
/// in `--json`, while each row still points at where it is written.
#[test]
fn never_prints_a_secret_looking_people_key_or_owner() {
    let config = format!(
        "people:\n  \"@{SECRET}/x\": {{}}\n  \"@alice\":\n    slack: U024BE7LH\n  \"@{SECRET}\":\n    slack: U024BE7LH\n    telegram: bob\n  \"@{}\": {{}}\n{}",
        SECRET.to_uppercase(),
        reviewer(&format!("    owner: \"@{SECRET}\"\n"))
    );
    let p = project_with(&config);
    p.escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ a people key is a team, and people lists persons (it looks like it holds a secret, so it isn't shown)  escadre.yaml:2:3\n    → remove it from people\n  ✕ U024BE7LH belongs to two people (one name looks like it holds a secret, so it isn't shown)  escadre.yaml:6:5\n  ✕ \"bob\" isn't a Telegram user ID  escadre.yaml:7:5\n    → use the numeric ID, e.g. 123456789\n  ✕ two people keys are the same person (they look like they hold a secret, so they aren't shown)  escadre.yaml:8:3\n    → keep one\n  ✕ reviewer: isn't an email, a @handle or a @org/team (it looks like it holds a secret, so it isn't shown)  escadre.yaml:12:5\n    → use an email, or a quoted \"@handle\" or \"@org/team\"\n");
    let out = p.escadre().args(["validate", "--json"]).output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        !stdout.to_lowercase().contains(&SECRET.to_lowercase()),
        "{stdout}"
    );
    let document: Value = serde_json::from_str(&stdout).unwrap();
    let at = |line, col| json!({ "file": "escadre.yaml", "line": line, "col": col });
    assert_eq!(
        document,
        json!({
            "version": 1,
            "command": "validate",
            "ok": false,
            "diagnostics": [
                {
                    "severity": "error",
                    "code": "people/team",
                    "message": "a people key is a team, and people lists persons (it looks like it holds a secret, so it isn't shown)",
                    "fix": "remove it from people",
                    "path": ["people"],
                    "location": at(2, 3)
                },
                {
                    "severity": "error",
                    "code": "people/duplicate-id",
                    "message": "U024BE7LH belongs to two people (one name looks like it holds a secret, so it isn't shown)",
                    "path": ["people"],
                    "location": at(6, 5)
                },
                {
                    "severity": "error",
                    "code": "people/bad-id",
                    "message": "\"bob\" isn't a Telegram user ID",
                    "fix": "use the numeric ID, e.g. 123456789",
                    "path": ["people"],
                    "location": at(7, 5)
                },
                {
                    "severity": "error",
                    "code": "people/duplicate",
                    "message": "two people keys are the same person (they look like they hold a secret, so they aren't shown)",
                    "fix": "keep one",
                    "path": ["people"],
                    "location": at(8, 3)
                },
                {
                    "severity": "error",
                    "code": "owner/format",
                    "message": "isn't an email, a @handle or a @org/team (it looks like it holds a secret, so it isn't shown)",
                    "fix": "use an email, or a quoted \"@handle\" or \"@org/team\"",
                    "agent": "reviewer",
                    "path": ["agents", "reviewer", "owner"],
                    "location": at(12, 5)
                }
            ]
        })
    );
}
