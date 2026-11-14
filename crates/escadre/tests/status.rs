//! `escadre status` (M7 spec §8, §11): one word per agent, in precedence order, with §8.3's exit
//! codes, on this machine, over SSH and in an account.

mod common;

use std::sync::Arc;

use common::{Fleet, project_with};
use escadre_claude_managed_agents::testing::{FakeAccount, serve, serve_workspaces};
use serde_json::{Value, json};

fn agent(name: &str) -> String {
    format!(
        "  {name}:\n    provider: claude-code\n    workspace: ./{name}\n    role: ./reviewer.md\n"
    )
}

/// Every request sent is a `GET`: status never changes an account.
fn only_gets(calls: &[String]) {
    assert!(!calls.is_empty());
    for call in calls {
        assert!(call.starts_with("GET "), "{call}");
    }
}

#[test]
fn reports_each_state_in_precedence_order() {
    let p = project_with(&format!(
        "agents:\n{}{}{}{}",
        agent("kept"),
        agent("edited"),
        agent("gone"),
        agent("old")
    ));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(
        p.path("escadre.yaml"),
        format!(
            "agents:\n{}{}{}{}",
            agent("kept"),
            agent("edited"),
            agent("gone"),
            agent("fresh")
        ),
    )
    .unwrap();
    // edited: one file changed; gone: every file deleted; old: removed from the config and drifted.
    std::fs::write(p.path("edited/CLAUDE.md"), "mine\n").unwrap();
    std::fs::remove_dir_all(p.path("gone")).unwrap();
    std::fs::write(p.path("old/CLAUDE.md"), "mine\n").unwrap();
    let state = p.read(".escadre/state.json");
    p.escadre()
        .arg("status")
        .assert()
        .code(2)
        .stdout("\n  kept    claude-code  ok\n  edited  claude-code  drifted\n  gone    claude-code  missing\n  fresh   claude-code  pending\n  old     claude-code  orphaned\n\n  5 agents: 1 ok, 1 pending, 1 drifted, 1 missing, 1 orphaned\n")
        .stderr("");
    // `drift` still reports the orphan's change; status never writes.
    let drift = p.escadre().arg("drift").output().unwrap();
    assert!(
        String::from_utf8(drift.stdout)
            .unwrap()
            .contains("  ~ old     CLAUDE.md")
    );
    assert!(!p.path("fresh").exists());
    assert!(!p.path("gone").exists());
    assert_eq!(p.read("old/CLAUDE.md"), "mine\n");
    assert_eq!(p.read(".escadre/state.json"), state);
    assert!(!p.path(".escadre/state.lock").exists());
    let out = p.escadre().args(["status", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stderr.is_empty());
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document["status"],
        json!([
            { "agent": "kept", "provider": "claude-code", "state": "ok" },
            { "agent": "edited", "provider": "claude-code", "state": "drifted",
              "resources": [{ "label": "CLAUDE.md", "kind": "changed" }] },
            { "agent": "gone", "provider": "claude-code", "state": "missing",
              "resources": [{ "label": "CLAUDE.md", "kind": "deleted" }, { "label": ".claude/settings.json", "kind": "deleted" }] },
            { "agent": "fresh", "provider": "claude-code", "state": "pending" },
            { "agent": "old", "provider": "claude-code", "state": "orphaned",
              "resources": [{ "label": "CLAUDE.md", "kind": "changed" }] }
        ])
    );
    assert_eq!(
        (document["command"].clone(), document["ok"].clone()),
        (json!("status"), json!(true))
    );
}

#[test]
fn calls_a_change_to_escadre_yaml_pending_and_exits_0() {
    let p = project_with(&format!("agents:\n{}", agent("reviewer")));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    p.escadre()
        .arg("status")
        .assert()
        .code(0)
        .stdout("\n  reviewer  claude-code  ok\n\n  1 agent: 1 ok\n");
    std::fs::write(
        p.path("escadre.yaml"),
        format!(
            "agents:\n{}    rights:\n      allow: [files.read]\n",
            agent("reviewer")
        ),
    )
    .unwrap();
    p.escadre()
        .arg("status")
        .assert()
        .code(0)
        .stdout("\n  reviewer  claude-code  pending\n\n  1 agent: 1 pending\n");
}

#[test]
fn says_unknown_with_the_reason_when_it_cant_read_an_agent() {
    let p = project_with(
        "agents:\n  helper:\n    provider: codex\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      deny: [shell]\n",
    );
    let ws = std::fs::canonicalize(p.dir.path()).unwrap().join("ws");
    let user = p.home.path().join(".codex/config.toml");
    std::fs::create_dir_all(user.parent().unwrap()).unwrap();
    // A trust table Escadre doesn't write: `inspect` refuses it.
    std::fs::write(
        &user,
        format!(
            "[projects.\"{}\"]\ntrust_level = \"untrusted\"\n",
            ws.display()
        ),
    )
    .unwrap();
    p.escadre()
        .arg("status")
        .assert()
        .code(1)
        .stdout("\n  helper  codex  unknown\n\n  1 agent: 1 unknown\n")
        .stderr(format!(
            "  ✕ helper: ~/.codex/config.toml already has an entry for {ws}\n    → remove that [projects.\"{ws}\"] table, Escadre adds its own\n",
            ws = ws.display()
        ));
    assert!(!p.path(".escadre").exists(), "status writes nothing");
}

#[test]
fn keeps_the_word_when_a_value_isnt_set() {
    let p = project_with(
        "channels:\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\nagents:\n  support:\n    provider: openclaw\n    workspace: ./ws\n    role: ./reviewer.md\n    listens: [alerts]\n",
    );
    let oc = p.home.path().join(".openclaw");
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(
        oc.join("openclaw.json"),
        "{\"agents\": {\"ownership\": \"explicit\"}}\n",
    )
    .unwrap();
    let token = "123456:canary-token-value";
    let applied = p
        .escadre()
        .env("ALERTS_BOT_TOKEN", token)
        .args(["apply", "--yes"])
        .output()
        .unwrap();
    assert_eq!(applied.status.code(), Some(0));
    let out = p.escadre().arg("status").output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  support  openclaw  ok\n\n  1 agent: 1 ok\n"
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("ALERTS_BOT_TOKEN isn't set"), "{stderr}");
    // With the value, the token on disk reads back as its placeholder, and never prints.
    for args in [&["status"][..], &["status", "--json"]] {
        let out = p
            .escadre()
            .env("ALERTS_BOT_TOKEN", token)
            .args(args)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        assert!(!stdout.contains(token) && !stderr.contains(token));
        assert!(!stdout.contains("canary") && !stderr.contains("canary"));
        if args.len() == 1 {
            assert_eq!(stdout, "\n  support  openclaw  ok\n\n  1 agent: 1 ok\n");
            assert!(!stderr.contains("isn't set"), "{stderr}");
        }
    }
}

#[test]
fn reports_agents_on_hosts_and_accounts() {
    let fleet = Fleet::new(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\n  lab:\n    hosts: [down.internal]\n  prod:\n    api_key: ${PROD_ANTHROPIC_API_KEY}\nagents:\n  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n  research:\n    provider: claude-managed-agents\n    on: prod\n    model: claude-opus-5-5\n    role: ./reviewer.md\n  lost:\n    provider: claude-code\n    on: lab\n    workspace: ~/agents/lost\n    role: ./reviewer.md\n",
    );
    let key = "sk-ant-canary-5e1b7c";
    let server = serve(FakeAccount::new());
    let run = |args: &[&str]| {
        fleet
            .escadre()
            .env("PROD_ANTHROPIC_API_KEY", key)
            .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&["status"]);
    assert_eq!(out.status.code(), Some(1), "down.internal can't be read");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  reviewer  claude-code            pending  on ci\n  research  claude-managed-agents  pending  on prod\n  lost      claude-code            unknown  on lab\n\n  3 agents: 2 pending, 1 unknown\n"
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("can't reach down.internal"), "{stderr}");
    assert!(!stderr.contains(key));
    only_gets(&server.calls());
    let config = std::fs::read_to_string(fleet.project.path("escadre.yaml")).unwrap();
    let up = config.split("  lost:\n").next().unwrap().to_string();
    std::fs::write(fleet.project.path("escadre.yaml"), up).unwrap();
    assert_eq!(run(&["apply", "--yes"]).status.code(), Some(0));
    let sent = server.calls().len();
    let out = run(&["status"]);
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  reviewer  claude-code            ok  on ci\n  research  claude-managed-agents  ok  on prod\n\n  2 agents: 2 ok\n"
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    only_gets(&server.calls()[sent..]);
    let out = run(&["status", "--json"]);
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document["status"],
        json!([
            { "agent": "reviewer", "provider": "claude-code", "target": "ci", "state": "ok" },
            { "agent": "research", "provider": "claude-managed-agents", "target": "prod", "state": "ok" }
        ])
    );
}

#[test]
fn says_unknown_for_every_agent_on_a_host_it_cant_reach() {
    let fleet = Fleet::new(&format!(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n{}{}",
        "  one:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/one\n    role: ./reviewer.md\n",
        "  two:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/two\n    role: ./reviewer.md\n",
    ));
    fleet.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(fleet.root.path().join("ci-1.internal/down"), "").unwrap();
    let out = fleet.escadre().arg("status").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  one  claude-code  unknown  on ci\n  two  claude-code  unknown  on ci\n\n  2 agents: 2 unknown\n"
    );
    // One failure per host: only the first agent is named, the second is unknown all the same.
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        stderr.matches("can't reach ci-1.internal").count(),
        1,
        "{stderr}"
    );
}

#[test]
fn says_unknown_for_every_agent_in_an_account_that_refuses_its_key() {
    let fleet = Fleet::new(&format!(
        "targets:\n  prod:\n    api_key: ${{PROD_ANTHROPIC_API_KEY}}\nagents:\n{}{}",
        "  research:\n    provider: claude-managed-agents\n    on: prod\n    model: claude-opus-5-5\n    role: ./reviewer.md\n",
        "  triage:\n    provider: claude-managed-agents\n    on: prod\n    model: claude-opus-5-5\n    role: ./reviewer.md\n",
    ));
    let account = Arc::new(FakeAccount::new());
    let server = serve_workspaces(vec![("sk-ant-test-good-7d2e", account)]);
    let run = |key: &str, args: &[&str]| {
        fleet
            .escadre()
            .env("PROD_ANTHROPIC_API_KEY", key)
            .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(
        run("sk-ant-test-good-7d2e", &["apply", "--yes"])
            .status
            .code(),
        Some(0)
    );
    let sent = server.calls().len();
    let refused = "sk-ant-test-revoked-41c9";
    let out = run(refused, &["status"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  research  claude-managed-agents  unknown  on prod\n  triage    claude-managed-agents  unknown  on prod\n\n  2 agents: 2 unknown\n"
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(stderr.matches("  ✕ ").count(), 1, "{stderr}");
    assert!(stderr.contains("  ✕ research"), "{stderr}");
    assert!(
        !stderr.contains("triage"),
        "one failure per account: {stderr}"
    );
    assert!(!stderr.contains(refused), "{stderr}");
    only_gets(&server.calls()[sent..]);
}

#[test]
fn says_when_there_are_no_agents() {
    let p = project_with("agents: {}\n");
    p.escadre()
        .arg("status")
        .assert()
        .code(0)
        .stdout("\n  No agents in escadre.yaml or .escadre/state.json.\n");
    assert!(!p.path(".escadre").exists(), "status writes nothing");
}

#[test]
fn says_unknown_for_every_agent_in_an_account_whose_key_breaks_a_rule() {
    let fleet = Fleet::new(&format!(
        "targets:\n  prod:\n    api_key: ${{PROD_ANTHROPIC_API_KEY}}\nagents:\n{}{}{}",
        "  research:\n    provider: claude-managed-agents\n    on: prod\n    model: claude-opus-5-5\n    role: ./reviewer.md\n",
        "  triage:\n    provider: claude-managed-agents\n    on: prod\n    model: claude-opus-5-5\n    role: ./reviewer.md\n",
        "  plain:\n    provider: claude-code\n    workspace: ./plain\n    role: ./reviewer.md\n",
    ));
    let server = serve(FakeAccount::new());
    let run = |key: &str| {
        fleet
            .escadre()
            .env("PROD_ANTHROPIC_API_KEY", key)
            .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
            .arg("status")
            .output()
            .unwrap()
    };
    let applied = fleet
        .escadre()
        .env("PROD_ANTHROPIC_API_KEY", "sk-ant-test-good-7d2e")
        .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
        .args(["apply", "--yes"])
        .output()
        .unwrap();
    assert_eq!(applied.status.code(), Some(0));
    let sent = server.calls().len();
    // Set, but with characters no key has: the account is never read, for either agent.
    let out = run("sk-ant bad key!");
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  research  claude-managed-agents  unknown  on prod\n  triage    claude-managed-agents  unknown  on prod\n  plain     claude-code            ok\n\n  3 agents: 1 ok, 2 unknown\n"
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("secret/charset") || stderr.contains("has characters other than"),
        "{stderr}"
    );
    assert_eq!(
        server.calls().len(),
        sent,
        "nothing sent with a key that breaks a rule"
    );
}

#[test]
fn says_unknown_when_a_value_is_only_in_a_broken_env_file() {
    let p = project_with(&format!(
        "channels:\n  alerts:\n    type: telegram\n    token: ${{ALERTS_BOT_TOKEN}}\nagents:\n  support:\n    provider: openclaw\n    workspace: ./ws\n    role: ./reviewer.md\n    listens: [alerts]\n{}",
        agent("plain")
    ));
    let oc = p.home.path().join(".openclaw");
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(
        oc.join("openclaw.json"),
        "{\"agents\": {\"ownership\": \"explicit\"}}\n",
    )
    .unwrap();
    let token = "123456:canary-token-value";
    let applied = p
        .escadre()
        .env("ALERTS_BOT_TOKEN", token)
        .args(["apply", "--yes"])
        .output()
        .unwrap();
    assert_eq!(applied.status.code(), Some(0));
    // The value is there, but line 2 lacks its `=`: Escadre can't tell what .env holds.
    std::fs::write(
        p.path(".env"),
        format!("ALERTS_BOT_TOKEN={token}\nBROKEN_LINE value\n"),
    )
    .unwrap();
    let out = p.escadre().arg("status").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  support  openclaw     unknown\n  plain    claude-code  ok\n\n  2 agents: 1 ok, 1 unknown\n"
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains(".env line 2"), "{stderr}");
    assert!(!stderr.contains(token), "{stderr}");
}

#[test]
fn names_a_host_it_cant_reach_once_whatever_the_order_of_agents() {
    let one = |name: &str| {
        format!(
            "  {name}:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/{name}\n    role: ./reviewer.md\n"
        )
    };
    let targets = "targets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n";
    let fleet = Fleet::new(&format!("{targets}{}{}", one("zeta"), one("alpha")));
    fleet.escadre().args(["apply", "--yes"]).assert().code(0);
    // escadre.yaml now lists them in another order than state does.
    std::fs::write(
        fleet.project.path("escadre.yaml"),
        format!("{targets}{}{}", one("alpha"), one("zeta")),
    )
    .unwrap();
    std::fs::write(fleet.root.path().join("ci-1.internal/down"), "").unwrap();
    let out = fleet.escadre().arg("status").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  alpha  claude-code  unknown  on ci\n  zeta   claude-code  unknown  on ci\n\n  2 agents: 2 unknown\n"
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        stderr.matches("can't reach ci-1.internal").count(),
        1,
        "{stderr}"
    );
}

#[test]
fn calls_a_drifted_agent_drifted_even_with_a_change_pending() {
    let p = project_with(&format!("agents:\n{}", agent("reviewer")));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(
        p.path("escadre.yaml"),
        format!(
            "agents:\n{}    rights:\n      allow: [files.read]\n",
            agent("reviewer")
        ),
    )
    .unwrap();
    std::fs::write(p.path("reviewer/CLAUDE.md"), "mine\n").unwrap();
    p.escadre()
        .arg("status")
        .assert()
        .code(2)
        .stdout("\n  reviewer  claude-code  drifted\n\n  1 agent: 1 drifted\n");
}

#[test]
fn calls_a_provider_switch_pending() {
    let p = project_with(&format!("agents:\n{}", agent("reviewer")));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  reviewer:\n    provider: codex\n    workspace: ./reviewer\n    role: ./reviewer.md\n    rights:\n      deny: [shell]\n",
    )
    .unwrap();
    p.escadre()
        .arg("status")
        .assert()
        .code(0)
        .stdout("\n  reviewer  codex  pending\n\n  1 agent: 1 pending\n")
        .stderr("");
}

#[test]
fn says_unknown_over_drifted_when_a_value_collides_and_fails_the_json_document() {
    let p = project_with(
        "channels:\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\nagents:\n  support:\n    provider: openclaw\n    workspace: ./ws\n    role: ./reviewer.md\n    listens: [alerts]\n",
    );
    let oc = p.home.path().join(".openclaw");
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(
        oc.join("openclaw.json"),
        "{\"agents\": {\"ownership\": \"explicit\"}}\n",
    )
    .unwrap();
    let token = "123456:canary-token-collides";
    let with_token = |args: &[&str]| {
        p.escadre()
            .env("ALERTS_BOT_TOKEN", token)
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(with_token(&["apply", "--yes"]).status.code(), Some(0));
    // The workspace gone (drifted), and the token pasted into the role (an error naming it).
    std::fs::remove_dir_all(p.path("ws")).unwrap();
    std::fs::write(p.path("reviewer.md"), format!("Use {token}.\n")).unwrap();
    let out = with_token(&["status"]);
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  support  openclaw  unknown\n\n  1 agent: 1 unknown\n"
    );
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains(
            "the value of ALERTS_BOT_TOKEN also appears in escadre.yaml or in what Escadre writes"
        ),
        "{stderr}"
    );
    assert!(!stderr.contains(token) && !stderr.contains("canary"));
    let out = with_token(&["status", "--json"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stderr.is_empty());
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(!stdout.contains(token) && !stdout.contains("canary"));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["ok"], json!(false));
    let codes: Vec<&Value> = document["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| &d["code"])
        .collect();
    assert!(codes.contains(&&json!("secret/collides")), "{codes:?}");
    let status = &document["status"][0];
    assert_eq!(status["state"], json!("unknown"));
    assert!(
        status["resources"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["kind"] == json!("deleted"))
    );
}

#[test]
fn colors_each_word_as_the_spec_says() {
    let p = project_with(&format!("agents:\n{}{}", agent("kept"), agent("edited")));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(
        p.path("escadre.yaml"),
        format!(
            "agents:\n{}{}{}",
            agent("kept"),
            agent("edited"),
            agent("fresh")
        ),
    )
    .unwrap();
    std::fs::write(p.path("edited/CLAUDE.md"), "mine\n").unwrap();
    p.escadre()
        .env_remove("NO_COLOR")
        .env("FORCE_COLOR", "1")
        .arg("status")
        .assert()
        .code(2)
        .stdout("\n  kept    \x1b[2mclaude-code\x1b[22m  \x1b[32mok\x1b[39m\n  edited  \x1b[2mclaude-code\x1b[22m  \x1b[31mdrifted\x1b[39m\n  fresh   \x1b[2mclaude-code\x1b[22m  \x1b[33mpending\x1b[39m\n\n  3 agents: 1 ok, 1 pending, 1 drifted\n");
}
