//! `validate` with owners, audiences, people and a state backend (M9 spec §2, §3.1, §4.1).

mod common;

use common::{REVIEWER, project, project_with};
use predicates::str::contains;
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
        .stderr("  ✕ unexpected character: `@'  escadre.yaml:4:12\n    → put values that start with @ in quotes, for example owner: \"@alice\"\n");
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
        .stderr(format!("  ✕ \"refs/escadre/state/eu\" isn't a valid state prefix  escadre.yaml:3:3\n    → use refs/ and lowercase names other than state and lock, for example refs/escadre/eu\n  ✕ \"@acme/support\" is a team, and people lists persons  escadre.yaml:5:3\n    → remove it from people\n  ✕ \"bob\" isn't a Slack member ID  escadre.yaml:7:5\n    → copy the member ID from the person's Slack profile, for example U024BE7LH\n  ! reviewer has no owner  escadre.yaml:9:3\n{ADD_OWNERS}"));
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
        .stderr(format!("  ✕ state.remote has credentials in it  escadre.yaml:3:3\n    → remove them from the URL, git reads them from its credential helper\n  ! reviewer has no owner  escadre.yaml:5:3\n{ADD_OWNERS}"));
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

/// DECISIONS 130 (a), (b) and 132: a secret-looking people key or owner is refused and never
/// shown, in the text or in `--json`, while each row still points at where it is written.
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
        .stderr("  ✕ a people key is a team, and people lists persons (it looks like it holds a secret, so it isn't shown)  escadre.yaml:2:3\n    → remove it from people\n  ✕ people key isn't an email or a @handle (it looks like it holds a secret, so it isn't shown)  escadre.yaml:5:3\n    → use an email, or a quoted \"@handle\"\n  ✕ \"bob\" isn't a Telegram user ID  escadre.yaml:7:5\n    → use the numeric ID, for example 123456789\n  ✕ two people keys are the same person (they look like they hold a secret, so they aren't shown)  escadre.yaml:8:3\n    → keep one\n  ✕ reviewer: isn't an email, a @handle or a @org/team (it looks like it holds a secret, so it isn't shown)  escadre.yaml:12:5\n    → use an email, or a quoted \"@handle\" or \"@org/team\"\n");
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
                    "code": "people/format",
                    "message": "people key isn't an email or a @handle (it looks like it holds a secret, so it isn't shown)",
                    "fix": "use an email, or a quoted \"@handle\"",
                    "path": ["people"],
                    "location": at(5, 3)
                },
                {
                    "severity": "error",
                    "code": "people/bad-id",
                    "message": "\"bob\" isn't a Telegram user ID",
                    "fix": "use the numeric ID, for example 123456789",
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

/// `owner/missing`'s fix, as `validate` prints it.
const ADD_OWNERS: &str = "    → add owner: \"@you\" or owner: you@example.com to each agent\n";

/// `reviewer`, owned by `@alice` (who has a Slack ID), and `triager`, with no owner, both on
/// `claude-code`. `triager` is at line 10.
const ONE_UNOWNED: &str = "people:\n  \"@alice\":\n    slack: U024BE7LH\nagents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    workspace: ./ws\n    role: ./reviewer.md\n  triager:\n    provider: claude-code\n    workspace: ./triage\n    role: ./reviewer.md\n";

#[test]
fn warns_about_agents_without_an_owner_in_validate_plan_apply_and_destroy() {
    let p = project_with(ONE_UNOWNED);
    let warning = format!("  ! triager has no owner  escadre.yaml:10:3\n{ADD_OWNERS}");
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (2 agents)\n")
        .stderr(warning.clone());
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout(contains("  2 to create\n"))
        .stderr(warning.clone());
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  Done. 2 created.\n"))
        .stderr(warning.clone());
    p.escadre()
        .args(["destroy", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  Done. 2 destroyed.\n"))
        .stderr(warning);
}

#[test]
fn prints_exactly_m8s_output_for_a_file_without_team_features() {
    let p = project(REVIEWER);
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n")
        .stderr("");
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  + reviewer  claude-code  create\n      + allow  files.read\n\n  1 to create\n")
        .stderr("");
}

#[test]
fn requires_an_owner_with_validate_strict_even_without_team_features() {
    let p = project(REVIEWER);
    p.escadre()
        .args(["validate", "--strict"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(format!(
            "  ✕ reviewer has no owner  escadre.yaml:7:3\n{ADD_OWNERS}"
        ));
    let out = p
        .escadre()
        .args(["validate", "--strict", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document,
        json!({
            "version": 1,
            "command": "validate",
            "ok": false,
            "diagnostics": [{
                "severity": "error",
                "code": "owner/missing",
                "message": "reviewer has no owner",
                "fix": "add owner: \"@you\" or owner: you@example.com to each agent",
                "path": ["agents", "reviewer"],
                "location": { "file": "escadre.yaml", "line": 7, "col": 3 }
            }]
        })
    );
    // With team features too, and only for the agents that lack one.
    project_with(ONE_UNOWNED)
        .escadre()
        .args(["validate", "--strict"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(format!(
            "  ✕ triager has no owner  escadre.yaml:10:3\n{ADD_OWNERS}"
        ));
}

#[test]
fn keeps_other_warnings_as_warnings_under_strict() {
    let p = project_with(
        "people: {}\nchannels:\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n    users: [123456789]\nagents:\n  support:\n    provider: hermes\n    role: ./reviewer.md\n    listens: [alerts]\n",
    );
    let experimental = "  ! support: Escadre's hermes support for channels through one gateway per profile is experimental  escadre.yaml:11:15\n    → test it after apply, or remove alerts from listens\n";
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n")
        .stderr(format!(
            "{experimental}  ! support has no owner  escadre.yaml:8:3\n{ADD_OWNERS}"
        ));
    p.escadre()
        .args(["validate", "--strict"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(format!(
            "{experimental}  ✕ support has no owner  escadre.yaml:8:3\n{ADD_OWNERS}"
        ));
}

#[test]
fn accepts_strict_on_validate_only() {
    let p = project(REVIEWER);
    p.escadre()
        .args(["validate", "--help"])
        .assert()
        .code(0)
        .stdout(contains(
            "      --strict         Require an owner on every agent\n",
        ));
    for command in [
        "plan", "apply", "destroy", "drift", "status", "doctor", "import", "init",
    ] {
        p.escadre()
            .args([command, "--strict"])
            .assert()
            .code(1)
            .stdout("")
            .stderr(contains("unexpected argument '--strict'"));
    }
}
