//! `escadre doctor` (M7 spec §9, §11, §13): six checks in order, one failure per check, and
//! nothing written, nothing repaired, nothing but `--version` run.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::{Fleet, Project, Tools, project_with, write_files};
use escadre_claude_managed_agents::testing::{FakeAccount, serve};
use escadre_provider::http::Method;
use serde_json::{Value, json};

/// Every file under `root` with its bytes, to prove `doctor` wrote nothing.
fn snapshot(root: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                files.insert(
                    path.display().to_string(),
                    std::fs::read(&path).unwrap_or_default(),
                );
            }
        }
    }
    files
}

const REVIEWER: &str = "agents:\n  reviewer:\n    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n";

fn doctor(p: &Project, tools: &Tools) -> (Option<i32>, String, String) {
    let out = p.escadre_with(tools).arg("doctor").output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// Gives `p`'s home the OpenClaw config `openclaw.json` holds.
fn openclaw_config(p: &Project, json: &str) {
    let oc = p.home.path().join(".openclaw");
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(oc.join("openclaw.json"), json).unwrap();
}

const EXPLICIT: &str = "{\"agents\": {\"ownership\": \"explicit\"}}\n";

/// The pid of a process that has ended.
fn gone_pid() -> u32 {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    let gone = child.id();
    child.wait().unwrap();
    gone
}

#[test]
fn passes_every_check_on_a_healthy_project() {
    let p = project_with(REVIEWER);
    let tools = Tools::new(&["claude"]);
    p.escadre_with(&tools)
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    let before = (snapshot(p.dir.path()), snapshot(p.home.path()));
    let runs = tools.runs().len();
    assert_eq!(
        doctor(&p, &tools),
        (
            Some(0),
            "\n  ✓ escadre.yaml is valid (1 agent)\n  ✓ .escadre/state.json is readable (1 agent) and not in use\n  ✓ claude-code 2.1.322 on this machine\n  ✓ 1 agent checked where it runs, nothing to report\n\n  All checks passed.\n".to_string(),
            String::new()
        )
    );
    assert_eq!(
        (snapshot(p.dir.path()), snapshot(p.home.path())),
        before,
        "nothing written"
    );
    assert_eq!(tools.runs().len(), runs + 1);
    tools.assert_only_version();
}

#[test]
fn reports_the_spec_example_where_each_check_finds_it() {
    let fleet = Fleet::new(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\nchannels:\n  help:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n  triager:\n    provider: codex\n    on: ci\n    workspace: ~/agents/triager\n    role: ./reviewer.md\n    rights:\n      allow: [shell]\n  support:\n    provider: openclaw\n    workspace: ./support\n    role: ./reviewer.md\n    listens: [help]\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./reviewer.md\n",
    );
    let tools = Tools::new(&["claude", "openclaw"]);
    tools.install(&fleet.root.path().join("ci-1.internal/bin"), "codex");
    let oc = fleet.project.home.path().join(".openclaw");
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(
        oc.join("openclaw.json"),
        "{\"agents\": {\"ownership\": \"explicit\"}}\n",
    )
    .unwrap();
    let codex_home = fleet.home("ci-1.internal").join(".codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    std::fs::write(codex_home.join("AGENTS.md"), "Be terse.\n").unwrap();
    let before = (
        snapshot(fleet.project.dir.path()),
        snapshot(fleet.project.home.path()),
        snapshot(&fleet.home("ci-1.internal")),
    );
    let server = serve(FakeAccount::new());
    let out = fleet
        .escadre()
        .env(
            "PATH",
            format!(
                "{}:{}",
                fleet.bin_path(),
                tools.search_path("").to_string_lossy()
            ),
        )
        .env("SLACK_APP_TOKEN", "xapp-1-canary-app-token-0001")
        .env("ANTHROPIC_API_KEY", "sk-ant-canary-5e1b7c")
        .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
        .arg("doctor")
        .output()
        .unwrap();
    let url = server.url();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        stdout,
        format!(
            "\n  ✓ escadre.yaml is valid (4 agents)\n  ✓ no state yet, nothing applied\n  ✓ variables are set: SLACK_APP_TOKEN, ANTHROPIC_API_KEY\n  ✕ support: SLACK_BOT_TOKEN isn't set  escadre.yaml:7:5\n    → export it, or add it to .env next to escadre.yaml\n  ✓ ci-1.internal answers over SSH\n  ✓ claude-code 2.1.322 on this machine\n  ✓ openclaw 2026.11.2 on this machine\n  ✓ codex 0.167.0 on ci-1.internal\n  ✓ claude-managed-agents answers with ANTHROPIC_API_KEY at {url}\n  ! ESCADRE_ANTHROPIC_BASE_URL is set, so Escadre talks to {url}\n    → unset it to use https://api.anthropic.com\n  ! triager on ci-1.internal: ~/.codex/AGENTS.md adds instructions to every agent on this machine\n    → empty it, or move its content into a role file\n\n  1 check failed, 2 warnings.\n"
        )
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stderr.is_empty());
    for value in ["xapp-1-canary-app-token-0001", "sk-ant-canary-5e1b7c"] {
        assert!(!stdout.contains(value), "never a value");
    }
    assert_eq!(
        server.account().calls(),
        [
            "GET /v1/agents?limit=1",
            "GET /v1/agents?limit=100",
            "GET /v1/skills?source=custom&limit=100"
        ]
    );
    assert!(
        server
            .account()
            .requests()
            .iter()
            .all(|r| r.method == Method::Get)
    );
    assert_eq!(tools.runs().len(), 3);
    tools.assert_only_version();
    assert_eq!(
        (
            snapshot(fleet.project.dir.path()),
            snapshot(fleet.project.home.path()),
            snapshot(&fleet.home("ci-1.internal")),
        ),
        before,
        "nothing written here or on the host"
    );
}

#[test]
fn fails_one_check_at_a_time() {
    let tools = Tools::new(&["claude"]);
    let run = |p: &Project| doctor(p, &tools);
    // 1. An invalid config: its diagnostics, and checks 3 to 6 skipped.
    let p = project_with("agents:\n  reviewer:\n    provider: claude-code\n");
    let (code, stdout, _) = run(&p);
    assert_eq!(code, Some(1));
    assert!(stdout.starts_with("\n  ✕ reviewer: "), "{stdout}");
    assert!(
        stdout.ends_with("  ✓ no state yet, nothing applied\n\n  1 check failed.\n"),
        "{stdout}"
    );
    // 2. Unreadable state, then a live lock, then a stale one (a warning only).
    let p = project_with(REVIEWER);
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    std::fs::write(p.path(".escadre/state.json"), "{ not json").unwrap();
    let (code, stdout, _) = run(&p);
    assert_eq!(code, Some(1));
    assert!(stdout.contains("  ✕ can't read .escadre/state.json: line 1, column 3\n    → restore it from git or a backup\n"), "{stdout}");
    // An unreadable state never hides a live lock.
    let me = std::process::id();
    std::fs::write(
        p.path(".escadre/state.lock"),
        format!("{{\"pid\": {me}, \"command\": \"apply\"}}\n"),
    )
    .unwrap();
    let (code, stdout, _) = run(&p);
    assert_eq!(code, Some(1));
    assert!(stdout.contains(&format!("  ✕ can't read .escadre/state.json: line 1, column 3\n    → restore it from git or a backup\n  ✕ escadre apply (pid {me}) is using .escadre/state.json\n")), "{stdout}");
    std::fs::remove_file(p.path(".escadre/state.json")).unwrap();
    let (code, stdout, _) = run(&p);
    assert_eq!(code, Some(1));
    assert!(
        stdout.contains(&format!(
            "  ✕ escadre apply (pid {me}) is using .escadre/state.json\n"
        )),
        "{stdout}"
    );
    let gone = gone_pid();
    let lock = format!("{{\"pid\": {gone}, \"command\": \"apply\"}}\n");
    std::fs::write(p.path(".escadre/state.lock"), &lock).unwrap();
    let (code, stdout, _) = run(&p);
    assert_eq!(code, Some(0));
    assert!(stdout.contains(&format!("  ✓ no state yet, nothing applied\n  ! .escadre/state.lock was left by escadre apply (pid {gone}), which isn't running\n    → delete .escadre/state.lock, or let the next apply remove it\n")), "{stdout}");
    assert!(stdout.ends_with("\n  All checks passed, 1 warning.\n"));
    assert_eq!(p.read(".escadre/state.lock"), lock, "never removed");
    // 3. A value too short.
    let p = project_with(
        "channels:\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\nagents:\n  support:\n    provider: openclaw\n    workspace: ./ws\n    role: ./reviewer.md\n    listens: [alerts]\n",
    );
    openclaw_config(&p, EXPLICIT);
    let with_openclaw = Tools::new(&["claude", "openclaw"]);
    let out = p
        .escadre_with(&with_openclaw)
        .env("ALERTS_BOT_TOKEN", "x9z")
        .arg("doctor")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("  ✕ support: ALERTS_BOT_TOKEN is shorter than 8 characters"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  ✓ openclaw 2026.11.2 on this machine\n"),
        "{stdout}"
    );
    assert!(!stdout.contains("x9z"), "never the value");
    assert!(!stdout.contains("checked where"), "{stdout}");
    assert!(stdout.ends_with("\n  1 check failed.\n"), "{stdout}");
    with_openclaw.assert_only_version();
    // 5. A missing binary, on this machine.
    let p = project_with(
        "agents:\n  helper:\n    provider: codex\n    workspace: ./ws\n    role: ./reviewer.md\n  fixer:\n    provider: codex\n    workspace: ./fx\n    role: ./reviewer.md\n",
    );
    let (code, stdout, _) = run(&p);
    assert_eq!(code, Some(1));
    assert!(stdout.contains("  ✕ codex isn't installed on this machine (helper, fixer use it)\n    → install it, or change the provider of helper, fixer\n"), "{stdout}");
    assert!(!stdout.contains("checked where"));
    assert!(
        stdout.ends_with("\n  1 check failed, 2 warnings.\n"),
        "{stdout}"
    );
    // 6. An unmanaged file is plan's business, not inspect's.
    let p = project_with(REVIEWER);
    let ws = std::fs::canonicalize(p.dir.path()).unwrap().join("ws");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::write(ws.join("CLAUDE.md"), "mine\n").unwrap();
    let (code, stdout, _) = run(&p);
    assert_eq!(code, Some(0), "{stdout}");
    assert!(
        stdout.contains("  ✓ 1 agent checked where it runs, nothing to report\n"),
        "{stdout}"
    );
    // 6. An inspect error: OpenClaw doesn't let Escadre add agents yet.
    let p = project_with(
        "agents:\n  support:\n    provider: openclaw\n    workspace: ./ws\n    role: ./reviewer.md\n",
    );
    openclaw_config(&p, "{\"agents\": {}}\n");
    let with_openclaw = Tools::new(&["openclaw"]);
    let (code, stdout, _) = doctor(&p, &with_openclaw);
    assert_eq!(code, Some(1), "{stdout}");
    assert!(stdout.contains("  ✓ openclaw 2026.11.2 on this machine\n  ✕ support: OpenClaw needs agents.ownership set to \"explicit\" before Escadre adds agents to ~/.openclaw/openclaw.json\n"), "{stdout}");
    assert!(!stdout.contains("checked where"), "{stdout}");
    assert!(stdout.ends_with("\n  1 check failed.\n"), "{stdout}");
    tools.assert_only_version();
}

/// Two channels sharing one bot fail check 3, so their agents aren't inspected.
#[test]
fn inspects_no_agent_whose_channel_shares_a_bot() {
    let p = project_with(
        "channels:\n  a:\n    type: telegram\n    token: ${A_BOT_TOKEN}\n  b:\n    type: telegram\n    token: ${B_BOT_TOKEN}\nagents:\n  support:\n    provider: openclaw\n    workspace: ./ws\n    role: ./reviewer.md\n    listens: [a]\n  helper:\n    provider: openclaw\n    workspace: ./hs\n    role: ./reviewer.md\n    listens: [b]\n",
    );
    openclaw_config(&p, EXPLICIT);
    let tools = Tools::new(&["openclaw"]);
    let out = p
        .escadre_with(&tools)
        .env("A_BOT_TOKEN", "123456:test-shared-bot-token")
        .env("B_BOT_TOKEN", "123456:test-shared-bot-token")
        .arg("doctor")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1), "{stdout}");
    assert!(
        stdout.contains("channels a and b use the same bot"),
        "{stdout}"
    );
    assert!(!stdout.contains("checked where"), "{stdout}");
    assert!(!stdout.contains("test-shared-bot-token"), "never the value");
    assert!(!stdout.contains("plaintext"), "not inspected: {stdout}");
    assert!(stdout.ends_with("\n  1 check failed.\n"), "{stdout}");
}

/// DECISIONS 76: a takeover file a killed command left blocks every stale takeover until someone
/// deletes it, and is healed by the next command that holds the lock. `doctor` says which.
#[test]
fn says_what_removes_a_lock_left_behind() {
    let tools = Tools::new(&["claude"]);
    let p = project_with(REVIEWER);
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    let (dead, taker) = (gone_pid(), gone_pid());
    let lock = format!("{{\"pid\": {dead}, \"command\": \"apply\"}}\n");
    let takeover = format!("{{\"pid\": {taker}, \"command\": \"apply\"}}\n");
    std::fs::write(p.path(".escadre/state.lock"), &lock).unwrap();
    std::fs::write(p.path(".escadre/state.lock.takeover"), &takeover).unwrap();
    // A stale lock behind a dead takeover: the next apply can't remove it.
    let (code, stdout, _) = doctor(&p, &tools);
    assert_eq!(code, Some(1), "{stdout}");
    assert!(stdout.contains(&format!("  ✓ escadre.yaml is valid (1 agent)\n  ✕ .escadre/state.lock was left by escadre apply (pid {dead}), which isn't running, and .escadre/state.lock.takeover by escadre apply (pid {taker}), which isn't running either\n    → delete .escadre/state.lock.takeover and .escadre/state.lock: the next apply can't take over while .escadre/state.lock.takeover is there\n")), "{stdout}");
    assert!(
        !stdout.contains("not in use") && !stdout.contains("no state yet"),
        "{stdout}"
    );
    assert!(stdout.ends_with("\n  1 check failed.\n"), "{stdout}");
    assert!(!stdout.contains("let the next apply remove it"), "{stdout}");
    assert_eq!(
        (
            p.read(".escadre/state.lock"),
            p.read(".escadre/state.lock.takeover")
        ),
        (lock.clone(), takeover.clone()),
        "never removed"
    );
    let refused = p
        .escadre_with(&tools)
        .args(["apply", "--yes"])
        .output()
        .unwrap();
    assert_eq!(refused.status.code(), Some(1), "what doctor said is true");
    // Only the takeover file: the next apply heals it, as doctor says.
    std::fs::remove_file(p.path(".escadre/state.lock")).unwrap();
    let (code, stdout, _) = doctor(&p, &tools);
    assert_eq!(code, Some(0), "{stdout}");
    assert!(stdout.contains(&format!("  ✓ no state yet, nothing applied\n  ! .escadre/state.lock.takeover was left by escadre apply (pid {taker}), which isn't running\n    → delete it, or let the next apply remove it\n")), "{stdout}");
    assert_eq!(p.read(".escadre/state.lock.takeover"), takeover);
    p.escadre_with(&tools)
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    assert!(
        !p.path(".escadre/state.lock.takeover").exists(),
        "the next apply removed it"
    );
    let (_, stdout, _) = doctor(&p, &tools);
    assert!(!stdout.contains("state.lock"), "{stdout}");
    // A takeover file that can't be read blocks every stale takeover, and nothing heals it.
    std::fs::create_dir(p.path(".escadre/state.lock.takeover")).unwrap();
    let (code, stdout, _) = doctor(&p, &tools);
    assert_eq!(code, Some(0), "{stdout}");
    assert!(stdout.contains("  ✓ .escadre/state.json is readable (1 agent) and not in use\n  ! can't read .escadre/state.lock.takeover, so no command can take over a lock left behind\n    → delete .escadre/state.lock.takeover\n"), "{stdout}");
    assert!(
        p.path(".escadre/state.lock.takeover").is_dir(),
        "never removed"
    );
}

#[test]
fn checks_hosts_and_accounts() {
    let fleet = Fleet::new(
        "targets:\n  lab:\n    hosts: [down.internal]\n  prod:\n    api_key: ${PROD_ANTHROPIC_API_KEY}\nagents:\n  lost:\n    provider: claude-code\n    on: lab\n    workspace: ~/agents/lost\n    role: ./reviewer.md\n  research:\n    provider: claude-managed-agents\n    on: prod\n    model: claude-opus-5-5\n    role: ./reviewer.md\n",
    );
    let server = serve(FakeAccount::new());
    server
        .account()
        .fail(Method::Get, "/v1/agents", 401, "invalid x-api-key");
    let out = fleet
        .escadre()
        .env("PROD_ANTHROPIC_API_KEY", "sk-ant-canary-5e1b7c")
        .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
        .arg("doctor")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(stdout.contains("  ✕ down.internal: can't reach down.internal: ssh: connect to host down.internal port 22: Connection refused\n"), "{stdout}");
    assert!(stdout.contains("  ✕ the Claude API rejected the key in PROD_ANTHROPIC_API_KEY\n    → check its value in your environment or .env\n"), "{stdout}");
    assert!(!stdout.contains("isn't installed"));
    assert!(!stdout.contains("sk-ant-canary-5e1b7c"), "never the key");
    assert_eq!(server.account().calls(), ["GET /v1/agents?limit=1"]);
    // Without the key: no ping and no not-installed, only the missing variable.
    let server = serve(FakeAccount::new());
    let out = fleet
        .escadre()
        .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
        .arg("doctor")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.contains("  ✕ research: PROD_ANTHROPIC_API_KEY isn't set"),
        "{stdout}"
    );
    assert!(!stdout.contains("isn't installed") && !stdout.contains("answers with"));
    assert!(server.account().requests().is_empty(), "nothing sent");
}

#[test]
fn warns_about_variables_a_tool_reads_when_it_runs() {
    let p = project_with(
        "tools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${MY_GITHUB_TOKEN}\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n    tools: [github]\n",
    );
    let tools = Tools::new(&["claude"]);
    let (code, stdout, _) = doctor(&p, &tools);
    assert_eq!(code, Some(0));
    assert!(stdout.contains("  ! MY_GITHUB_TOKEN isn't set here, and reviewer's tool github reads it when it runs  escadre.yaml:5:7\n    → export it where you run claude\n"), "{stdout}");
    assert!(stdout.ends_with("\n  All checks passed, 1 warning.\n"));
    let out = p
        .escadre_with(&tools)
        .env("MY_GITHUB_TOKEN", "ghp_test_runtime_0001")
        .arg("doctor")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.ends_with("\n  All checks passed.\n"), "{stdout}");
}

#[test]
fn warns_about_variables_gemini_cli_reads_from_env_values_when_it_runs() {
    // M8 spec §3.5, §2.4: `jira.*` is denied, so its server isn't written and reads nothing.
    let p = project_with(
        "tools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${MY_GITHUB_TOKEN}\n  jira:\n    command: npx\n    env:\n      JIRA_API_TOKEN: ${MY_JIRA_TOKEN}\nagents:\n  reviewer:\n    provider: gemini-cli\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    tools: [github, jira]\n    rights:\n      deny: [jira.*]\n",
    );
    let tools = Tools::new(&["gemini"]);
    assert_eq!(
        doctor(&p, &tools),
        (
            Some(0),
            "\n  ✓ escadre.yaml is valid (1 agent)\n  ! reviewer: gemini-cli may not ask before shell, web.fetch, web.search, github.* when escadre.yaml doesn't list them  escadre.yaml:16:5\n    → list them where gemini-cli can enforce them, or check its behavior after apply\n  ✓ no state yet, nothing applied\n  ! MY_GITHUB_TOKEN isn't set here, and reviewer's tool github reads it when it runs  escadre.yaml:5:7\n    → export it where you run gemini\n  ✓ gemini-cli 0.67.0 on this machine\n  ! reviewer: Escadre's gemini-cli support for workspace settings in folders it hasn't trusted is experimental\n    → after apply, run gemini in ~/agents/reviewer, trust the folder if it asks, and check /settings\n\n  All checks passed, 3 warnings.\n".to_string(),
            String::new()
        )
    );
    assert_eq!(tools.runs().len(), 1);
    tools.assert_only_version();
}

#[test]
fn warns_about_variables_cursor_reads_in_every_field_when_it_runs() {
    // M8 spec §3.5, §5.5: Cursor expands variables in every field of a server. `jira.*` is
    // denied, so its server is left out of `mcp.json` and reads nothing (§2.4, §5.4).
    let p = project_with(
        "tools:\n  github:\n    command: npx\n    args: [\"${MY_GITHUB_SERVER}\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${MY_GITHUB_TOKEN}\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${MY_DOCS_TOKEN}\n  jira:\n    command: npx\n    env:\n      JIRA_API_TOKEN: ${MY_JIRA_TOKEN}\nagents:\n  reviewer:\n    provider: cursor\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    tools: [github, docs, jira]\n    rights:\n      deny: [jira.*]\n",
    );
    // Cursor's agent where `detect` runs it, and your CLI config in allowlist mode (§5.8, §5.9).
    let tools = Tools::new(&[]);
    tools.install_local_bin(p.home.path(), "agent");
    write_files(
        p.home.path(),
        &[(
            ".cursor/cli-config.json",
            "{\"approvalMode\": \"allowlist\"}\n",
        )],
    );
    let out = p
        .escadre_with_local_bin(&tools)
        .arg("doctor")
        .output()
        .unwrap();
    assert_eq!(
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap()
        ),
        (
            Some(0),
            "\n  ✓ escadre.yaml is valid (1 agent)\n  ! reviewer: cursor may not ask before files.write, web.search when escadre.yaml doesn't list them  escadre.yaml:21:5\n    → list them where cursor can enforce them, or check its behavior after apply\n  ✓ no state yet, nothing applied\n  ! MY_GITHUB_SERVER isn't set here, and reviewer's tool github reads it when it runs  escadre.yaml:4:12\n    → export it where you run agent\n  ! MY_GITHUB_TOKEN isn't set here, and reviewer's tool github reads it when it runs  escadre.yaml:6:7\n    → export it where you run agent\n  ! MY_DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs  escadre.yaml:10:7\n    → export it where you run agent\n  ✓ cursor 2026.11.06 on this machine\n  ! reviewer: Cursor's editor loads reviewer's MCP servers but not its rules, so they apply only to the agent command\n    → use reviewer with agent, not in the editor\n\n  All checks passed, 5 warnings.\n".to_string(),
            String::new()
        )
    );
    assert_eq!(tools.runs().len(), 1);
    tools.assert_only_version();
}

#[test]
fn warns_about_variables_opencode_reads_in_every_field_when_it_runs() {
    // M8 spec §3.5, §6.5: OpenCode substitutes `{env:NAME}` in every string of a server.
    // `jira.*` is denied, so its server is left out of `mcp` and reads nothing (§2.4). `notes.*`
    // is denied too, but `notes.search` is allowed, so its server stays and reads its host (§6.4).
    let p = project_with(
        "tools:\n  github:\n    command: npx\n    args: [\"${MY_GITHUB_SERVER}\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${MY_GITHUB_TOKEN}\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${MY_DOCS_TOKEN}\n  jira:\n    command: npx\n    env:\n      JIRA_API_TOKEN: ${MY_JIRA_TOKEN}\n  notes:\n    url: https://${MY_NOTES_HOST}/mcp\nagents:\n  reviewer:\n    provider: opencode\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    tools: [github, docs, jira, notes]\n    rights:\n      allow: [notes.search]\n      deny: [jira.*, notes.*]\n",
    );
    let tools = Tools::new(&["opencode"]);
    assert_eq!(
        doctor(&p, &tools),
        (
            Some(0),
            "\n  ✓ escadre.yaml is valid (1 agent)\n  ✓ no state yet, nothing applied\n  ! MY_GITHUB_SERVER isn't set here, and reviewer's tool github reads it when it runs  escadre.yaml:4:12\n    → export it where you run opencode\n  ! MY_GITHUB_TOKEN isn't set here, and reviewer's tool github reads it when it runs  escadre.yaml:6:7\n    → export it where you run opencode\n  ! MY_DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs  escadre.yaml:10:7\n    → export it where you run opencode\n  ! MY_NOTES_HOST isn't set here, and reviewer's tool notes reads it when it runs  escadre.yaml:16:5\n    → export it where you run opencode\n  ✓ opencode 1.1.53 on this machine\n  ✓ 1 agent checked where it runs, nothing to report\n\n  All checks passed, 4 warnings.\n".to_string(),
            String::new()
        )
    );
    assert_eq!(tools.runs().len(), 1);
    tools.assert_only_version();
}

#[test]
fn warns_about_variables_of_a_denied_server_opencode_keeps_for_a_tool_it_asks_before() {
    // M8 spec §6.4: asking before one of a server's tools keeps it in `mcp` too, so it reads
    // its variables although its `<tool>.*` is denied.
    let p = project_with(
        "tools:\n  notes:\n    url: https://${MY_NOTES_HOST}/mcp\nagents:\n  reviewer:\n    provider: opencode\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    tools: [notes]\n    rights:\n      ask: [notes.search]\n      deny: [notes.*]\n",
    );
    let tools = Tools::new(&["opencode"]);
    assert_eq!(
        doctor(&p, &tools),
        (
            Some(0),
            "\n  ✓ escadre.yaml is valid (1 agent)\n  ✓ no state yet, nothing applied\n  ! MY_NOTES_HOST isn't set here, and reviewer's tool notes reads it when it runs  escadre.yaml:3:5\n    → export it where you run opencode\n  ✓ opencode 1.1.53 on this machine\n  ✓ 1 agent checked where it runs, nothing to report\n\n  All checks passed, 1 warning.\n".to_string(),
            String::new()
        )
    );
    assert_eq!(tools.runs().len(), 1);
    tools.assert_only_version();
}

#[test]
fn warns_about_variables_pi_reads_in_every_field_when_it_runs() {
    // M8 spec §3.5, §7.5: Pi expands a whole `${NAME}` in `env` and `headers`, and `Bearer
    // ${NAME}` in a header. `jira.*` is denied and `wiki.*` unlisted, so both servers are written
    // with `enabled: false` and no `env`, and read nothing (§2.4, §7.4). `notes.*` is denied too,
    // but `notes.search` is allowed, so its server stays connected and reads its header.
    let p = project_with(
        "tools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${MY_GITHUB_TOKEN}\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${MY_DOCS_TOKEN}\n  jira:\n    command: npx\n    env:\n      JIRA_API_TOKEN: ${MY_JIRA_TOKEN}\n  wiki:\n    command: npx\n    env:\n      WIKI_TOKEN: ${MY_WIKI_TOKEN}\n  notes:\n    url: https://mcp.example.com/notes\n    headers:\n      X-Api-Key: ${MY_NOTES_KEY}\nagents:\n  reviewer:\n    provider: pi\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    tools: [github, docs, jira, wiki, notes]\n    rights:\n      allow: [files.read, files.write, shell, github.*, docs.*, notes.search]\n      deny: [jira.*, notes.*]\n",
    );
    let tools = Tools::new(&["pi"]);
    assert_eq!(
        doctor(&p, &tools),
        (
            Some(0),
            "\n  ✓ escadre.yaml is valid (1 agent)\n  ! reviewer: pi can't ask, so Escadre turns off what escadre.yaml doesn't allow: wiki.*  escadre.yaml:28:5\n    → allow the tools reviewer needs\n  ! reviewer: Escadre's pi support for a variable after Bearer in a header (tools.docs.headers.Authorization) is experimental  escadre.yaml:9:7\n    → check that the server accepts reviewer's calls after apply\n  ✓ no state yet, nothing applied\n  ! MY_GITHUB_TOKEN isn't set here, and reviewer's tool github reads it when it runs  escadre.yaml:5:7\n    → export it where you run pi\n  ! MY_DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs  escadre.yaml:9:7\n    → export it where you run pi\n  ! MY_NOTES_KEY isn't set here, and reviewer's tool notes reads it when it runs  escadre.yaml:21:7\n    → export it where you run pi\n  ✓ pi 1.5.1 on this machine\n  ! reviewer: pi loads reviewer's .pi settings, tools and skills only after you trust ~/agents/reviewer, and pi -p skips them until then\n    → after apply, run pi in ~/agents/reviewer once and trust the project\n\n  All checks passed, 6 warnings.\n".to_string(),
            String::new()
        )
    );
    assert_eq!(tools.runs().len(), 1);
    tools.assert_only_version();
}

#[test]
fn checks_kimi_s_values_as_variables_apply_needs_and_never_as_runtime_variables() {
    // M8 spec §3.5, §8.5: kimi writes its tools' values into `mcp.json` at apply, as hermes
    // does (M7 spec §9.1 check 3), so an unset one is `secret/missing`, not something kimi reads
    // when it runs. `jira.*` is unlisted, so its server isn't written and needs no value (§8.4).
    let p = project_with(
        "tools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${DOCS_TOKEN}\n  jira:\n    command: npx\n    env:\n      JIRA_API_TOKEN: ${MY_JIRA_TOKEN}\nagents:\n  reviewer:\n    provider: kimi\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    tools: [github, docs, jira]\n    rights:\n      allow: [github.*, docs.*]\n",
    );
    let tools = Tools::new(&["kimi"]);
    let doctor = |args: &[&str]| {
        p.escadre_with(&tools)
            .env_remove("GITHUB_TOKEN")
            .env("DOCS_TOKEN", "docs-example-456")
            .arg("doctor")
            .args(args)
            .output()
            .unwrap()
    };
    let out = doctor(&[]);
    assert_eq!(
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap()
        ),
        (
            Some(1),
            "\n  ✓ escadre.yaml is valid (1 agent)\n  ! reviewer: Escadre's kimi support for agents started with kimi --agent-file is experimental  escadre.yaml:15:3\n    → start reviewer in ~/agents/reviewer with kimi --agent-file .kimi-code/agents/reviewer.md; plain kimi doesn't load its rights\n  ✓ no state yet, nothing applied\n  ✓ variables are set: DOCS_TOKEN\n  ✕ reviewer: GITHUB_TOKEN isn't set  escadre.yaml:2:3\n    → export it, or add it to .env next to escadre.yaml\n  ✓ kimi 2.5.2 on this machine\n\n  1 check failed, 1 warning.\n".to_string(),
            String::new()
        )
    );
    let document: Value = serde_json::from_slice(&doctor(&["--json"]).stdout).unwrap();
    let codes: Vec<&str> = document["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["code"].as_str().unwrap())
        .collect();
    assert_eq!(codes, ["kimi/experimental", "secret/missing"]);
    assert_eq!(tools.runs().len(), 2);
    tools.assert_only_version();
}

#[test]
fn warns_about_variables_grok_build_reads_in_every_field_when_it_runs() {
    // M8 spec §3.5, §9.5: Grok Build expands `${VAR}` in `url`, `command`, `args`, `env` and
    // `headers` when it loads a server. `jira.*` is denied, so its server is written with
    // `enabled = false` and no `env`, and reads nothing (§2.4, §9.3).
    let p = project_with(
        "tools:\n  github:\n    command: npx\n    args: [\"${MY_GITHUB_SERVER}\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${MY_GITHUB_TOKEN}\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${MY_DOCS_TOKEN}\n  jira:\n    command: npx\n    env:\n      JIRA_API_TOKEN: ${MY_JIRA_TOKEN}\n  notes:\n    url: https://${MY_NOTES_HOST}/mcp\nagents:\n  reviewer:\n    provider: grok-build\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    tools: [github, docs, jira, notes]\n    rights:\n      allow: [web.search]\n      deny: [jira.*]\n",
    );
    let tools = Tools::new(&["grok"]);
    assert_eq!(
        doctor(&p, &tools),
        (
            Some(0),
            "\n  ✓ escadre.yaml is valid (1 agent)\n  ✓ no state yet, nothing applied\n  ! MY_GITHUB_SERVER isn't set here, and reviewer's tool github reads it when it runs  escadre.yaml:4:12\n    → export it where you run grok\n  ! MY_GITHUB_TOKEN isn't set here, and reviewer's tool github reads it when it runs  escadre.yaml:6:7\n    → export it where you run grok\n  ! MY_DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs  escadre.yaml:10:7\n    → export it where you run grok\n  ! MY_NOTES_HOST isn't set here, and reviewer's tool notes reads it when it runs  escadre.yaml:16:5\n    → export it where you run grok\n  ✓ grok-build 1.0.77 on this machine\n  ! reviewer: grok-build loads reviewer's AGENTS.md, skills and MCP servers only once you trust ~/agents/reviewer\n    → trust the folder when grok asks, or start it with grok --trust\n\n  All checks passed, 5 warnings.\n".to_string(),
            String::new()
        )
    );
    assert_eq!(tools.runs().len(), 1);
    tools.assert_only_version();
}

#[test]
fn prints_every_check_in_json() {
    let p = project_with(REVIEWER);
    let tools = Tools::new(&[]);
    let out = p
        .escadre_with(&tools)
        .args(["doctor", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stderr.is_empty());
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document["checks"],
        json!([
            { "check": "config", "status": "ok", "message": "escadre.yaml is valid (1 agent)" },
            { "check": "state", "status": "ok", "message": "no state yet, nothing applied" },
            { "check": "provider", "status": "failed", "message": "claude-code isn't installed on this machine (reviewer uses it)", "fix": "install it, or change the provider of reviewer", "provider": "claude-code" }
        ])
    );
    assert_eq!(
        document["diagnostics"][0]["code"],
        json!("doctor/not-installed")
    );
    assert_eq!(
        (document["command"].clone(), document["ok"].clone()),
        (json!("doctor"), json!(false))
    );
}

#[test]
fn names_the_host_of_a_check_in_json() {
    let fleet = Fleet::new(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n  triager:\n    provider: codex\n    on: ci\n    workspace: ~/agents/triager\n    role: ./reviewer.md\n    rights:\n      allow: [shell]\n",
    );
    let out = fleet.escadre().args(["doctor", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    let checks = document["checks"].as_array().unwrap();
    assert_eq!(
        checks[checks.len() - 2..],
        [
            json!({ "check": "ssh", "status": "ok", "message": "ci-1.internal answers over SSH", "host": "ci-1.internal" }),
            json!({ "check": "provider", "status": "failed", "message": "codex isn't installed on ci-1.internal (triager uses it)", "fix": "install it there, or move triager to another target", "host": "ci-1.internal", "provider": "codex" }),
        ]
    );
}
