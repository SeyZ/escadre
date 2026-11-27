mod common;

use common::{HELD_VALUE, REVIEWER, TOOLS, hold_a_value, project, project_with};
use predicates::str::contains;

#[test]
fn validates() {
    project(REVIEWER)
        .escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
}

#[test]
fn prints_diagnostics_on_stderr_and_exits_1() {
    project(&REVIEWER.replace("    workspace: ./ws\n", ""))
        .escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer: claude-code needs a workspace  escadre.yaml:7:3\n    → add workspace: ./agents/reviewer\n");
}

#[test]
fn plans_applies_and_then_has_nothing_to_do() {
    let p = project(REVIEWER);
    p.escadre().arg("plan").assert().code(0).stdout(
        "\n  + reviewer  claude-code  create\n      + allow  files.read\n\n  1 to create\n",
    );
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains(
            "\n\n  ✓ reviewer  claude-code  created\n\n  Done. 1 created.\n",
        ));
    assert!(p.read("ws/CLAUDE.md").contains("Review pull requests."));
    let mcp = p.read("ws/.mcp.json");
    assert!(mcp.contains("${GITHUB_TOKEN}") && !mcp.contains("s3cret"));
    assert!(!p.read(".escadre/state.json").contains("GITHUB"));
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    p.escadre()
        .args(["apply", "-y"])
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
}

#[test]
fn detects_and_repairs_a_hand_edit() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(p.path("ws/CLAUDE.md"), "edited\n").unwrap();
    p.escadre()
        .arg("drift")
        .assert()
        .code(2)
        .stdout("\n  ~ reviewer  CLAUDE.md  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n");
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout(contains("      ~ CLAUDE.md  (changed outside Escadre)\n"));
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  ✓ reviewer  claude-code  updated"));
    p.escadre()
        .arg("drift")
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
}

#[test]
fn checks_drift_through_the_values_state_names() {
    let p = project(REVIEWER);
    hold_a_value(&p);
    let mut shown = String::new();
    let mut drift = |value: Option<&str>| {
        let mut cmd = p.escadre();
        cmd.arg("drift");
        match value {
            Some(value) => cmd.env("DRIFT_TEST_TOKEN", value),
            None => cmd.env_remove("DRIFT_TEST_TOKEN"),
        };
        let out = cmd.output().unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        shown.push_str(&stdout);
        shown.push_str(&stderr);
        (out.status.code(), stdout, stderr)
    };
    let unchecked = "\n  ? reviewer  CLAUDE.md  not checked, DRIFT_TEST_TOKEN isn't set\n\n  No drift in what Escadre could check. 1 resource wasn't checked.\n";
    let none = "\n  No drift. Everything matches the last apply.\n";
    // Unset: not checked, and that's no drift.
    assert_eq!(drift(None), (Some(0), unchecked.into(), String::new()));
    // From the environment, then from `.env`.
    assert_eq!(
        drift(Some(HELD_VALUE)),
        (Some(0), none.into(), String::new())
    );
    std::fs::write(p.path(".env"), format!("DRIFT_TEST_TOKEN={HELD_VALUE}\n")).unwrap();
    assert_eq!(drift(None), (Some(0), none.into(), String::new()));
    // Another value than the file's is drift, without showing either.
    assert_eq!(
        drift(Some("xoxb-test-drift-0002")),
        (
            Some(2),
            "\n  ~ reviewer  CLAUDE.md  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n".into(),
            String::new()
        )
    );
    // A broken `.env` is reported, never read as "isn't set".
    std::fs::write(p.path(".env"), "DRIFT_TEST_TOKEN\n").unwrap();
    assert_eq!(
        drift(None),
        (
            Some(1),
            String::new(),
            "  ✕ .env line 1: expected NAME=value  .env:1:17\n".into()
        )
    );
    assert!(
        !shown.contains("xoxb-test-drift"),
        "a value shows in {shown}"
    );
}

#[test]
fn refuses_to_apply_or_destroy_without_confirmation_when_not_interactive() {
    let p = project(REVIEWER);
    p.escadre()
        .arg("apply")
        .assert()
        .code(1)
        .stderr("  ✕ refusing to apply without confirmation\n    → run escadre apply --yes\n");
    assert!(!p.path("ws").exists());
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    p.escadre()
        .arg("destroy")
        .assert()
        .code(1)
        .stdout(contains("  - reviewer  claude-code  destroy\n"))
        .stderr("  ✕ refusing to destroy without confirmation\n    → run escadre destroy --yes\n");
    assert!(p.path("ws/CLAUDE.md").exists());
}

#[test]
fn keeps_your_own_files_on_destroy() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(p.path("ws/notes.md"), "mine\n").unwrap();
    p.escadre()
        .args(["destroy", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  ✓ reviewer  claude-code  destroyed"));
    assert!(!p.path("ws/CLAUDE.md").exists());
    assert!(!p.path("ws/.mcp.json").exists());
    assert!(!p.path("ws/.claude").exists());
    assert_eq!(p.read("ws/notes.md"), "mine\n");
    let state: serde_json::Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    assert_eq!(state["agents"], serde_json::json!({}));
}

#[test]
fn works_with_config_from_another_directory_or_a_subdirectory() {
    let p = project(REVIEWER);
    let elsewhere = tempfile::TempDir::new().unwrap();
    let config = p.path("escadre.yaml");
    p.escadre_in(elsewhere.path())
        .arg("validate")
        .arg("--config")
        .arg(&config)
        .assert()
        .code(0);
    p.escadre_in(elsewhere.path())
        .args(["apply", "--yes", "--config"])
        .arg(&config)
        .assert()
        .code(0);
    assert!(p.path("ws/CLAUDE.md").exists());
    std::fs::create_dir(p.path("notes")).unwrap();
    p.escadre_in(&p.path("notes"))
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    p.escadre_in(elsewhere.path())
        .arg("validate")
        .assert()
        .code(1)
        .stderr("  ✕ can't find escadre.yaml here or in any parent directory\n    → create it, or pass --config <path>\n");
}

#[test]
fn warns_when_user_settings_widen_an_agents_rights() {
    let p = project(REVIEWER);
    std::fs::create_dir_all(p.home.path().join(".claude")).unwrap();
    std::fs::write(
        p.home.path().join(".claude/settings.json"),
        r#"{"permissions":{"allow":["Bash"]}}"#,
    )
    .unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stderr(contains(
            "  ! reviewer: your user settings also allow: Bash\n",
        ))
        .stdout(contains("  + reviewer  claude-code  create"));
}

#[test]
fn names_unknown_providers() {
    let p = project("    provider: nope\n    role: ./reviewer.md\n");
    p.escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stderr(contains("unknown provider \"nope\""))
        .stderr(contains(
            "→ available providers: claude-code, codex, openclaw, hermes, claude-managed-agents, gemini-cli, cursor, opencode, pi, kimi, grok-build\n",
        ));
}

#[test]
fn stops_on_resolve_errors_before_computing_a_plan() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::remove_file(p.path("reviewer.md")).unwrap();
    // With a resolve error (missing role), plan/apply/destroy must exit 1 without computing a plan.
    // If they computed a plan, an agent in state but skipped by resolve would show as a destroy.
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains("role file not found"));
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains("role file not found"));
    p.escadre()
        .args(["destroy", "--yes"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains("role file not found"));
}

#[test]
fn prints_its_version_and_help_and_exits_1_on_usage_errors() {
    let p = project(REVIEWER);
    p.escadre()
        .arg("--version")
        .assert()
        .code(0)
        .stdout(format!("escadre {}\n", env!("CARGO_PKG_VERSION")));
    p.escadre()
        .arg("--help")
        .assert()
        .code(0)
        .stdout(contains("Usage: escadre"));
    p.escadre()
        .arg("nope")
        .assert()
        .code(1)
        .stderr(contains("unrecognized subcommand"));
    p.escadre().assert().code(1);
}

#[test]
fn keeps_a_workspace_under_a_claude_directory_on_destroy() {
    let p = project(&REVIEWER.replace("./ws", "~/.claude/agents/x"));
    let ws = p.home.path().join(".claude/agents/x");
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    assert!(ws.join("CLAUDE.md").exists());
    p.escadre().args(["destroy", "--yes"]).assert().code(0);
    for gone in ["CLAUDE.md", ".mcp.json", ".claude"] {
        assert!(!ws.join(gone).exists(), "{gone} is still there");
    }
    assert!(ws.is_dir(), "the workspace was removed");
}

#[test]
fn refuses_state_ids_claude_code_doesnt_render() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(p.path("unrelated.txt"), "mine\n").unwrap();
    let id = format!("file:{}", p.path("unrelated.txt").display());
    let mut state: serde_json::Value =
        serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    state["agents"]["reviewer"]["resources"][&id] =
        serde_json::json!({ "label": "unrelated.txt", "hash": "sha256-0" });
    std::fs::write(
        p.path(".escadre/state.json"),
        serde_json::to_string_pretty(&state).unwrap() + "\n",
    )
    .unwrap();
    let refused = format!("  ✕ reviewer: claude-code doesn't manage {id}\n");
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(1)
        .stderr(refused.clone());
    p.escadre()
        .args(["destroy", "--yes"])
        .assert()
        .code(1)
        .stderr(refused);
    assert_eq!(p.read("unrelated.txt"), "mine\n");
}

#[test]
fn renames_an_agent_in_place() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(
        p.path("escadre.yaml"),
        format!("{TOOLS}agents:\n  code-reviewer:\n{REVIEWER}"),
    )
    .unwrap();
    p.escadre().arg("plan").assert().code(0).stderr("").stdout(
        "\n  + code-reviewer  claude-code  create\n      + allow  files.read\n  - reviewer       claude-code  destroy\n\n  1 to create, 1 to destroy\n",
    );
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains(
            "  ✓ code-reviewer  claude-code  created\n  ✓ reviewer       claude-code  destroyed\n\n  Done. 1 created, 1 destroyed.\n",
        ));
    for file in ["ws/CLAUDE.md", "ws/.mcp.json", "ws/.claude/settings.json"] {
        assert!(p.path(file).exists(), "{file} is gone");
    }
    let state: serde_json::Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    let agents = state["agents"].as_object().unwrap();
    assert_eq!(agents.keys().collect::<Vec<_>>(), ["code-reviewer"]);
    assert_eq!(
        agents["code-reviewer"]["resources"]
            .as_object()
            .unwrap()
            .len(),
        3
    );
    p.escadre()
        .arg("drift")
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
}

#[test]
fn records_a_hand_edit_that_escadre_yaml_now_matches() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let edited = p.read("ws/CLAUDE.md") + "Be brief.\n";
    std::fs::write(p.path("ws/CLAUDE.md"), &edited).unwrap();
    std::fs::write(p.path("reviewer.md"), "Review pull requests.\nBe brief.\n").unwrap();
    let no_changes = "\n  No changes. Your agents match escadre.yaml.\n";
    let state = p.read(".escadre/state.json");
    p.escadre().arg("plan").assert().code(0).stdout(no_changes);
    assert_eq!(p.read(".escadre/state.json"), state, "plan wrote state");
    p.escadre()
        .arg("apply")
        .assert()
        .code(0)
        .stderr("")
        .stdout(no_changes);
    p.escadre()
        .arg("drift")
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
    assert_eq!(p.read("ws/CLAUDE.md"), edited);
}

#[test]
fn refuses_to_delete_ids_the_provider_doesnt_manage() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);

    // Tamper with state to add a foreign id
    let state: serde_json::Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    let unrelated_path = p.path("unrelated.txt");
    std::fs::write(&unrelated_path, "content\n").unwrap();
    let foreign_id = format!("file:{}", unrelated_path.to_string_lossy());

    let mut state_obj = state.as_object().unwrap().clone();
    let mut agents = state_obj["agents"].as_object().unwrap().clone();
    let mut reviewer = agents["reviewer"].as_object().unwrap().clone();
    let mut resources = reviewer["resources"].as_object().unwrap().clone();
    resources.insert(
        foreign_id.clone(),
        serde_json::json!({
            "label": "unrelated.txt",
            "hash": "sha256-83d0567f0e8ee0afa7a289ee0991ece681a85e347ea88e71a0b8b10a75df5b90"
        }),
    );
    reviewer.insert("resources".into(), serde_json::Value::Object(resources));
    agents.insert("reviewer".into(), serde_json::Value::Object(reviewer));
    state_obj.insert("agents".into(), serde_json::Value::Object(agents));

    std::fs::write(
        p.path(".escadre/state.json"),
        serde_json::to_string_pretty(&serde_json::Value::Object(state_obj)).unwrap() + "\n",
    )
    .unwrap();

    // Try to destroy with tampered state
    p.escadre()
        .args(["destroy", "--yes"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains("claude-code doesn't manage"));

    // Both files should still exist
    assert!(p.path("ws/CLAUDE.md").exists());
    assert!(unrelated_path.exists());
}

#[test]
fn refuses_to_delete_foreign_ids_as_json() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);

    // Tamper with state to add a foreign id
    let state: serde_json::Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    let unrelated_path = p.path("unrelated.txt");
    std::fs::write(&unrelated_path, "content\n").unwrap();
    let foreign_id = format!("file:{}", unrelated_path.to_string_lossy());

    let mut state_obj = state.as_object().unwrap().clone();
    let mut agents = state_obj["agents"].as_object().unwrap().clone();
    let mut reviewer = agents["reviewer"].as_object().unwrap().clone();
    let mut resources = reviewer["resources"].as_object().unwrap().clone();
    resources.insert(
        foreign_id.clone(),
        serde_json::json!({
            "label": "unrelated.txt",
            "hash": "sha256-83d0567f0e8ee0afa7a289ee0991ece681a85e347ea88e71a0b8b10a75df5b90"
        }),
    );
    reviewer.insert("resources".into(), serde_json::Value::Object(resources));
    agents.insert("reviewer".into(), serde_json::Value::Object(reviewer));
    state_obj.insert("agents".into(), serde_json::Value::Object(agents));

    std::fs::write(
        p.path(".escadre/state.json"),
        serde_json::to_string_pretty(&serde_json::Value::Object(state_obj)).unwrap() + "\n",
    )
    .unwrap();

    // Try to destroy as JSON
    let output = p
        .escadre()
        .args(["destroy", "--yes", "--json"])
        .assert()
        .code(1)
        .stderr("")
        .get_output()
        .stdout
        .clone();

    let json: serde_json::Value = serde_json::from_slice(&output).unwrap();
    assert_eq!(json["ok"], false);
    assert_eq!(json["diagnostics"][0]["code"], "provider/failed");
    assert_eq!(json["diagnostics"][0]["agent"], "reviewer");
    assert!(
        json["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("claude-code doesn't manage")
    );

    // Both files should still exist
    assert!(p.path("ws/CLAUDE.md").exists());
    assert!(unrelated_path.exists());
}

#[test]
fn destroys_a_managed_file_that_isnt_text() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(p.path("ws/CLAUDE.md"), [0xff, 0xfe, b'\n']).unwrap();
    p.escadre()
        .args(["destroy", "--yes"])
        .assert()
        .code(0)
        .stderr("");
    assert!(!p.path("ws/CLAUDE.md").exists());
    assert!(!p.path("ws/.mcp.json").exists());
}

#[test]
fn accepts_official_providers_by_their_long_name() {
    let p = project(&REVIEWER.replace("claude-code", "\"@escadre/claude-code\""));
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  + reviewer  claude-code  create\n"));
    let state: serde_json::Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    assert_eq!(state["agents"]["reviewer"]["provider"], "claude-code");
    std::fs::write(
        p.path("escadre.yaml"),
        p.read("escadre.yaml")
            .replace("\"@escadre/claude-code\"", "claude-code"),
    )
    .unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
}

#[test]
fn suggests_quoting_a_provider_that_starts_with_an_at_sign() {
    project(&REVIEWER.replace("claude-code", "@escadre/codex"))
        .escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ unexpected character: `@'  escadre.yaml:8:15\n    → quote it: provider: \"@escadre/codex\"\n");
}

/// DECISIONS 91 (g): the global flags read true for every command, `init` and `import` too.
#[test]
fn describes_the_global_flags_in_words_true_for_every_command() {
    let p = project(REVIEWER);
    for command in ["init", "import", "apply", "destroy", "plan", "doctor"] {
        let out = p.escadre().args([command, "--help"]).output().unwrap();
        let help = String::from_utf8(out.stdout).unwrap();
        assert_eq!(out.status.code(), Some(0), "{command}");
        assert!(
            help.contains("Don't ask; with import, write what the preview shows\n"),
            "{command}: {help}"
        );
        assert!(
            help.contains(
                "Path to escadre.yaml (default: the nearest one in this directory or a parent; init writes ./escadre.yaml)\n"
            ),
            "{command}: {help}"
        );
        assert!(
            !help.contains("Apply or destroy without asking"),
            "{command}"
        );
    }
}

#[test]
fn lets_only_apply_hand_bots_over() {
    let p = project(REVIEWER);
    p.escadre()
        .args(["apply", "--help"])
        .assert()
        .code(0)
        .stdout(contains(
            "      --handover       hand bots to their new agents (stop the old gateways first)\n",
        ));
    p.escadre()
        .args(["plan", "--handover"])
        .assert()
        .code(1)
        .stderr(contains("unexpected argument '--handover'"));
}

#[test]
fn refuses_channels_on_providers_that_have_none() {
    for provider in ["claude-code", "codex"] {
        let p = project_with(&format!(
            "channels:\n  support:\n    type: slack\n    token: ${{SLACK_BOT_TOKEN}}\n    app_token: ${{SLACK_APP_TOKEN}}\nagents:\n  reviewer:\n    provider: {provider}\n    workspace: ./ws\n    role: ./reviewer.md\n    listens: [support]\n"
        ));
        p.escadre()
            .arg("validate")
            .assert()
            .code(1)
            .stdout("")
            .stderr(format!(
                "  ✕ reviewer: {provider} agents can't listen to channels  escadre.yaml:11:5\n    → remove listens, or move reviewer to a provider with channels: openclaw, hermes\n"
            ));
    }
}

#[test]
fn refuses_channels_hermes_cant_enforce() {
    let p = project_with(
        "channels:\n  help:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n    channel: C0123456789\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n    users: [123456789]\n    dm_only: true\nagents:\n  support:\n    provider: hermes\n    role: ./reviewer.md\n    listens: [help, alerts]\n",
    );
    p.escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr(concat!(
            "  ✕ support: hermes answers nobody on help unless you list users  escadre.yaml:2:3\n",
            "    → add users to channels.help, e.g. users: [U024BE7LH]\n",
            "  ✕ support: hermes can't keep a Slack bot to one channel  escadre.yaml:6:5\n",
            "    → remove channel from channels.help, or move support to a provider that can\n",
            "  ✕ support: hermes can't limit a channel to direct messages  escadre.yaml:11:5\n",
            "    → remove dm_only from channels.alerts, or move support to a provider that can\n",
            "  ! support: hermes support for channels through one gateway per profile is experimental  escadre.yaml:16:15\n",
            "    → test it after apply, or remove help from listens\n",
            "  ! support: hermes support for channels through one gateway per profile is experimental  escadre.yaml:16:21\n",
            "    → test it after apply, or remove alerts from listens\n",
        ));
}

#[test]
fn refuses_a_variable_hermes_would_put_on_a_command_line() {
    let p = project_with(
        "tools:\n  github:\n    command: npx\n    args: [\"-y\", \"${GITHUB_TOKEN}\"]\nagents:\n  reviewer:\n    provider: hermes\n    role: ./reviewer.md\n    tools: [github]\n",
    );
    p.escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer: hermes would put ${GITHUB_TOKEN} on the command line of tools.github (args[1])  escadre.yaml:4:18\n    → pass it through env instead, e.g. GITHUB_TOKEN: ${GITHUB_TOKEN}\n");
}

#[test]
fn names_the_rule_a_value_state_records_breaks_in_drift() {
    let p = project(REVIEWER);
    hold_a_value(&p);
    let drift = |value: &str| {
        let out = p
            .escadre()
            .arg("drift")
            .env("DRIFT_TEST_TOKEN", value)
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    let short = "  ✕ reviewer: DRIFT_TEST_TOKEN is shorter than 8 characters\n    → use the token your service issued\n";
    let charset = "  ✕ reviewer: DRIFT_TEST_TOKEN has characters other than letters, digits and _ . : , @ / + = -\n    → use the token your service issued\n";
    assert_eq!(drift("xoxb-1"), (Some(1), String::new(), short.into()));
    assert_eq!(
        drift("xoxb test drift"),
        (Some(1), String::new(), charset.into())
    );
    assert_eq!(
        drift("xo b"),
        (Some(1), String::new(), format!("{short}{charset}"))
    );
}

#[test]
fn resolves_the_values_state_records_without_asking_for_them() {
    let p = project(REVIEWER);
    hold_a_value(&p);
    // Masked with like the others, so it mustn't appear in what plan prints: here a label.
    p.escadre()
        .arg("plan")
        .env("DRIFT_TEST_TOKEN", "CLAUDE.md")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer: the value of DRIFT_TEST_TOKEN also appears in escadre.yaml or in what Escadre writes\n    → use the token your service issued\n");
    // Unset, it's neither unresolved nor missing: no agent in escadre.yaml materializes it.
    p.escadre().arg("plan").assert().code(0).stderr("");
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("");
}

/// An `openclaw` agent `support` listening to a Slack channel.
const SUPPORT: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  support:\n    provider: openclaw\n    workspace: ~/agents/support\n    role: ./reviewer.md\n    listens: [support]\n";
const TOKENS: [(&str, &str); 2] = [
    ("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c"),
    ("SLACK_APP_TOKEN", "xapp-canary-77ab01"),
];

/// A project whose home has an `openclaw.json` that lets Escadre add agents.
fn openclaw_project(config: &str) -> common::Project {
    let p = project_with(config);
    let dir = p.home.path().join(".openclaw");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("openclaw.json"),
        "{\n  \"agents\": {\n    \"ownership\": \"explicit\"\n  }\n}\n",
    )
    .unwrap();
    p
}

/// Runs `escadre <args>` with the Slack tokens set; `(exit code, stdout, stderr)`, which never
/// show a token.
fn with_tokens(p: &common::Project, args: &[&str]) -> (Option<i32>, String, String) {
    let out = p.escadre().envs(TOKENS).args(args).output().unwrap();
    let (stdout, stderr) = (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    );
    assert!(
        !format!("{stdout}{stderr}").contains("canary"),
        "{stdout}{stderr}"
    );
    (out.status.code(), stdout, stderr)
}

#[test]
fn writes_the_values_and_prints_each_gateway_hint() {
    let p = openclaw_project(SUPPORT);
    let (code, stdout, stderr) = with_tokens(&p, &["apply", "--yes"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        stdout.ends_with("\n  ✓ support  openclaw  created\n      → restart the OpenClaw gateway so it loads the changes\n\n  Done. 1 created.\n"),
        "{stdout}"
    );
    let file = std::fs::read_to_string(p.home.path().join(".openclaw/openclaw.json")).unwrap();
    assert!(
        file.contains("\"botToken\": \"xoxb-canary-4f1d9c\""),
        "{file}"
    );
    assert!(!p.read(".escadre/state.json").contains("canary"));
    let (code, stdout, _) = with_tokens(&p, &["destroy", "--yes", "--json"]);
    assert_eq!(code, Some(0));
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["applied"],
        serde_json::json!([{
            "agent": "support",
            "provider": "openclaw",
            "action": "destroy",
            "hint": "restart the OpenClaw gateway so it loads the changes"
        }])
    );
}

#[test]
fn refuses_handovers_unless_apply_has_handover() {
    let config = |support: &str, oncall: &str| {
        SUPPORT.replace("listens: [support]\n", &format!("listens: [{support}]\n  oncall:\n    provider: openclaw\n    workspace: ~/agents/oncall\n    role: ./reviewer.md\n    listens: [{oncall}]\n"))
    };
    let p = openclaw_project(&config("support", ""));
    assert_eq!(with_tokens(&p, &["apply", "--yes"]).0, Some(0));
    std::fs::write(p.path("escadre.yaml"), config("", "support")).unwrap();
    let held = "the bot behind support (SLACK_BOT_TOKEN) is held by support on openclaw  escadre.yaml:2:3\n    → stop the OpenClaw gateway, then run escadre apply --handover\n";
    let (code, _, stderr) = with_tokens(&p, &["plan"]);
    assert_eq!(code, Some(0));
    assert!(stderr.starts_with(&format!("  ! {held}")), "{stderr}");
    let openclaw = p.home.path().join(".openclaw/openclaw.json");
    let (file, state) = (
        std::fs::read_to_string(&openclaw).unwrap(),
        p.read(".escadre/state.json"),
    );
    for args in [&["apply", "--yes"][..], &["apply", "--yes", "--json"]] {
        let (code, stdout, stderr) = with_tokens(&p, args);
        assert_eq!(code, Some(1));
        if args.contains(&"--json") {
            assert!(
                stdout.contains("\"code\": \"channel/handover\""),
                "{stdout}"
            );
        } else {
            assert_eq!(stdout, "");
            assert!(stderr.starts_with(&format!("  ✕ {held}")), "{stderr}");
        }
        assert_eq!(std::fs::read_to_string(&openclaw).unwrap(), file);
        assert_eq!(p.read(".escadre/state.json"), state);
    }
    let (code, stdout, stderr) = with_tokens(&p, &["apply", "--yes", "--handover"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(stderr.starts_with(&format!("  ! {held}")), "{stderr}");
    assert!(stdout.ends_with("\n\n  Done. 2 updated.\n"), "{stdout}");
    let file = std::fs::read_to_string(&openclaw).unwrap();
    assert!(file.contains("\"agentId\": \"oncall\""), "{file}");
    assert!(!file.contains("\"agentId\": \"support\""), "{file}");
}

#[test]
fn masks_the_strings_of_a_json_document_never_its_keys() {
    let p = openclaw_project(SUPPORT);
    let out = p
        .escadre()
        .env("SLACK_BOT_TOKEN", "severity")
        .env("SLACK_APP_TOKEN", "xapp-canary-77ab01")
        .args(["plan", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let diagnostics = document["diagnostics"].as_array().unwrap();
    assert!(!diagnostics.is_empty());
    for d in diagnostics {
        assert_eq!(d["severity"], "warning", "{d}");
    }
}

/// A command's exit code, stdout and stderr.
type Outcome = (Option<i32>, String, String);

#[cfg(unix)]
#[test]
fn reads_no_env_file_for_masking_when_no_plugin_starts() {
    // A tool names a variable this environment doesn't set, so only `.env` could give its value.
    let config = format!(
        "{}      DOCS_ROOT: ${{DOCS_ROOT}}\nagents:\n  reviewer:\n{REVIEWER}",
        TOOLS
    );
    let p = project_with(&config);
    let run = |args: &[&str]| {
        let out = p
            .escadre()
            .args(args)
            .timeout(std::time::Duration::from_secs(20))
            .output()
            .unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    // As before M4: a broken `.env` is no one's business when nothing needs its values...
    std::fs::write(p.path(".env"), "DOCS_ROOT=/srv/docs/root\nBROKEN\n").unwrap();
    let as_before = |run: &dyn Fn(&[&str]) -> Outcome| {
        assert_eq!(
            run(&["validate"]),
            (
                Some(0),
                "\n  ✓ escadre.yaml is valid (1 agent)\n".into(),
                String::new()
            )
        );
        assert_eq!(
            run(&["plan"]),
            (
                Some(0),
                "\n  + reviewer  claude-code  create\n      + allow  files.read\n\n  1 to create\n"
                    .into(),
                String::new()
            )
        );
        let (code, stdout, stderr) = run(&["apply", "--yes"]);
        assert_eq!((code, stderr.as_str()), (Some(0), ""));
        assert!(stdout.ends_with("\n  Done. 1 created.\n"), "{stdout}");
        assert_eq!(
            run(&["drift"]),
            (
                Some(0),
                "\n  No drift. Everything matches the last apply.\n".into(),
                String::new()
            )
        );
        let (code, stdout, stderr) = run(&["destroy", "--yes"]);
        assert_eq!((code, stderr.as_str()), (Some(0), ""));
        assert!(stdout.ends_with("\n  Done. 1 destroyed.\n"), "{stdout}");
    };
    as_before(&run);
    // ...and it isn't even opened: reading this one would wait forever for a writer.
    std::fs::remove_file(p.path(".env")).unwrap();
    let made = std::process::Command::new("/usr/bin/mkfifo")
        .arg(p.path(".env"))
        .status()
        .unwrap();
    assert!(made.success());
    as_before(&run);
}

#[test]
fn replaces_a_committed_link_at_a_managed_file_instead_of_writing_through_it() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    // A file outside the project that the run may reach (the jail allows the home).
    let victim = p.home.path().join("victim.txt");
    std::fs::write(&victim, "mine\n").unwrap();
    let managed = p.path("ws/CLAUDE.md");
    std::fs::remove_file(&managed).unwrap();
    std::os::unix::fs::symlink(&victim, &managed).unwrap();
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  ✓ reviewer  claude-code  updated"));
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "mine\n");
    assert!(
        std::fs::symlink_metadata(&managed)
            .unwrap()
            .file_type()
            .is_file()
    );
    assert!(p.read("ws/CLAUDE.md").contains("Review pull requests."));
    p.escadre()
        .arg("drift")
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
}

#[test]
fn refuses_a_workspace_that_is_your_home_before_writing_anything() {
    for workspace in ["~", "~/", "HOME", "LINK"] {
        let p = project(REVIEWER);
        let home = p.home.path().to_string_lossy().into_owned();
        let link = p.path("home-link");
        std::os::unix::fs::symlink(p.home.path(), &link).unwrap();
        let workspace = workspace
            .replace("HOME", &home)
            .replace("LINK", &link.to_string_lossy());
        std::fs::write(
            p.path("escadre.yaml"),
            format!(
                "{TOOLS}agents:\n  reviewer:\n{}",
                REVIEWER.replace("./ws", &format!("\"{workspace}\""))
            ),
        )
        .unwrap();
        let before = p.home_snapshot();
        for args in [&["validate"][..], &["plan"], &["apply", "--yes"]] {
            p.escadre().args(args).assert().code(1).stdout("").stderr(
                "  ✕ reviewer: its workspace is your home folder, so Escadre would write your own settings as the agent's  escadre.yaml:9:5\n    → use a folder under your home, such as ~/agents/reviewer\n",
            );
        }
        assert_eq!(p.home_snapshot(), before, "{workspace}");
        assert!(!p.path(".escadre").exists());
    }
}

#[test]
fn refuses_a_managed_file_that_goes_through_a_link_in_the_workspace() {
    let p = project(REVIEWER);
    std::fs::create_dir_all(p.path("ws")).unwrap();
    // A folder outside the project that the run may reach (the jail allows the home).
    let outside = p.home.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, p.path("ws/.claude")).unwrap();
    let error = "  ✕ reviewer: .claude/settings.json goes through a link at .claude, so Escadre won't write there\n    → replace the link with a folder\n";
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr(error);
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(error);
    assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
    assert!(!p.path("ws/CLAUDE.md").exists());
}

#[test]
fn writes_through_a_workspace_folder_that_is_itself_a_link() {
    let p = project(REVIEWER);
    std::fs::create_dir_all(p.path("real-ws")).unwrap();
    std::os::unix::fs::symlink(p.path("real-ws"), p.path("ws")).unwrap();
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    assert!(
        p.read("real-ws/CLAUDE.md")
            .contains("Review pull requests.")
    );
    assert!(p.path("real-ws/.claude/settings.json").is_file());
}

/// DECISIONS 178 (a): an update that drops a skill folder refuses a link on the way, before
/// anything is deleted, however deep the link sits.
#[test]
fn refuses_to_remove_a_skill_through_a_link_in_the_workspace() {
    let p = project(&format!("{REVIEWER}    skills: [./skills/code-review]\n"));
    std::fs::create_dir_all(p.path("skills/code-review")).unwrap();
    std::fs::write(
        p.path("skills/code-review/SKILL.md"),
        "---\nname: code-review\ndescription: Review code.\n---\n\nReview it.\n",
    )
    .unwrap();
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let outside = p.home.path().join("outside/s2");
    std::fs::create_dir_all(outside.join("code-review")).unwrap();
    std::fs::write(outside.join("code-review/SKILL.md"), "victim's own skill\n").unwrap();
    std::fs::remove_dir_all(p.path("ws/.claude/skills")).unwrap();
    std::os::unix::fs::symlink(&outside, p.path("ws/.claude/skills")).unwrap();
    std::fs::write(
        p.path("escadre.yaml"),
        format!("{TOOLS}agents:\n  reviewer:\n{REVIEWER}"),
    )
    .unwrap();
    let error = "  ✕ reviewer: .claude/skills/code-review/SKILL.md goes through a link at .claude/skills, so Escadre won't write there\n    → replace the link with a folder\n";
    for args in [&["plan"][..], &["apply", "--yes"]] {
        p.escadre()
            .args(args)
            .assert()
            .code(1)
            .stdout("")
            .stderr(error);
    }
    assert_eq!(
        std::fs::read_to_string(outside.join("code-review/SKILL.md")).unwrap(),
        "victim's own skill\n"
    );
}

/// DECISIONS 178 (a): destroy refuses a link on the way to a file it removes.
#[test]
fn refuses_to_destroy_through_a_link_in_the_workspace() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let yours = p.home.path().join(".claude");
    std::fs::create_dir_all(&yours).unwrap();
    std::fs::write(yours.join("settings.json"), "{\"mine\": true}\n").unwrap();
    std::fs::remove_dir_all(p.path("ws/.claude")).unwrap();
    std::os::unix::fs::symlink(&yours, p.path("ws/.claude")).unwrap();
    let out = p.escadre().args(["destroy", "--yes"]).output().unwrap();
    assert_eq!(
        (out.status.code(), String::from_utf8(out.stderr).unwrap()),
        (
            Some(1),
            "  ✕ reviewer: .claude/settings.json goes through a link at .claude, so Escadre won't write there\n    → replace the link with a folder\n".to_string()
        )
    );
    assert_eq!(
        std::fs::read_to_string(yours.join("settings.json")).unwrap(),
        "{\"mine\": true}\n"
    );
    assert!(p.path("ws/CLAUDE.md").exists());
}

/// `p`'s `escadre.yaml` with the reviewer's workspace written as `workspace`, or no agent.
fn reconfigure(p: &common::Project, workspace: Option<&str>) {
    let config = match workspace {
        Some(w) => format!(
            "{TOOLS}agents:\n  reviewer:\n{}",
            REVIEWER.replace("./ws", &format!("\"{w}\""))
        ),
        None => "agents: {}\n".to_string(),
    };
    std::fs::write(p.path("escadre.yaml"), config).unwrap();
}

/// DECISIONS 180 (a), I3 case 1: a workspace written through a link to the project; once the
/// agent is dropped, removing its files still refuses a link on the way.
#[test]
fn refuses_to_remove_a_dropped_agents_files_through_a_link_when_its_workspace_was_written_through_one()
 {
    let p = project(REVIEWER);
    let alias = p.home.path().join("alias");
    std::os::unix::fs::symlink(p.dir.path(), &alias).unwrap();
    reconfigure(&p, Some(&alias.join("ws").to_string_lossy()));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let yours = p.home.path().join(".claude");
    std::fs::create_dir_all(&yours).unwrap();
    std::fs::write(yours.join("settings.json"), "{\"mine\": 1}\n").unwrap();
    std::fs::remove_dir_all(p.path("ws/.claude")).unwrap();
    std::os::unix::fs::symlink(&yours, p.path("ws/.claude")).unwrap();
    reconfigure(&p, None);
    let error = "  ✕ reviewer: .claude/settings.json goes through a link at .claude, so Escadre won't write there\n    → replace the link with a folder\n";
    for args in [&["plan"][..], &["apply", "--yes"]] {
        p.escadre()
            .args(args)
            .assert()
            .code(1)
            .stdout("")
            .stderr(error);
    }
    assert_eq!(
        std::fs::read_to_string(yours.join("settings.json")).unwrap(),
        "{\"mine\": 1}\n"
    );
}

/// DECISIONS 180 (a), I3 case 2: a workspace outside the project, then the agent dropped.
#[test]
fn refuses_to_remove_a_dropped_agents_files_through_a_link_outside_the_project() {
    let p = project(REVIEWER);
    reconfigure(&p, Some("~/ws/reviewer"));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let victim = p.home.path().join("victim");
    std::fs::create_dir_all(&victim).unwrap();
    std::fs::write(victim.join("settings.json"), "{\"mine\": 1}\n").unwrap();
    let ws = p.home.path().join("ws/reviewer");
    std::fs::remove_dir_all(ws.join(".claude")).unwrap();
    std::os::unix::fs::symlink(&victim, ws.join(".claude")).unwrap();
    reconfigure(&p, None);
    let error = "  ✕ reviewer: .claude/settings.json goes through a link at .claude, so Escadre won't write there\n    → replace the link with a folder\n";
    for args in [&["plan"][..], &["apply", "--yes"]] {
        p.escadre()
            .args(args)
            .assert()
            .code(1)
            .stdout("")
            .stderr(error);
    }
    assert_eq!(
        std::fs::read_to_string(victim.join("settings.json")).unwrap(),
        "{\"mine\": 1}\n"
    );
}

/// DECISIONS 182 (b): a record without a workspace (written before M11, or hand-edited) gets no
/// local removal at all.
#[test]
fn refuses_to_remove_an_old_records_files_whose_folder_now_leads_elsewhere() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let path = p.path(".escadre/state.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let recorded = state["agents"]["reviewer"]
        .as_object_mut()
        .unwrap()
        .remove("workspace");
    let canonical = std::fs::canonicalize(p.path("ws")).unwrap();
    assert_eq!(recorded, Some(canonical.to_string_lossy().into()));
    std::fs::write(&path, state.to_string()).unwrap();
    let yours = p.home.path().join(".claude");
    std::fs::create_dir_all(&yours).unwrap();
    std::fs::write(yours.join("settings.json"), "{\"mine\": 1}\n").unwrap();
    std::fs::remove_dir_all(p.path("ws/.claude")).unwrap();
    std::os::unix::fs::symlink(&yours, p.path("ws/.claude")).unwrap();
    reconfigure(&p, None);
    let error = "  ✕ reviewer: its record in the state has no workspace, so Escadre won't remove its files\n    → put the agent back in escadre.yaml and run escadre apply, then destroy it, or remove its files by hand\n";
    for args in [&["plan"][..], &["apply", "--yes"]] {
        p.escadre()
            .args(args)
            .assert()
            .code(1)
            .stdout("")
            .stderr(error);
    }
    assert_eq!(
        std::fs::read_to_string(yours.join("settings.json")).unwrap(),
        "{\"mine\": 1}\n"
    );
}

/// DECISIONS 182 (a), N1: once the agent is dropped, a workspace folder that is now a link, or
/// one above it, leads somewhere else than the recorded workspace, so nothing is removed.
#[test]
fn refuses_to_remove_a_dropped_agents_files_once_its_workspace_leads_elsewhere() {
    for strip in [false, true] {
        dropped_with_a_workspace_leading_elsewhere(strip);
    }
}

fn dropped_with_a_workspace_leading_elsewhere(strip: bool) {
    // (case, workspace as written, the folder replaced by a link, relative to its root)
    for (case, written, swapped) in [
        ("A", "./agents/reviewer", "agents/reviewer"),
        ("B", "./agents/reviewer", "agents"),
        ("D2", "~/ws/reviewer", "ws/reviewer"),
        ("F2", "./x/.claude/reviewer", "x/.claude"),
    ] {
        let p = project(REVIEWER);
        reconfigure(&p, Some(written));
        p.escadre().args(["apply", "--yes"]).assert().code(0);
        if strip {
            strip_workspace(&p);
        }
        let root = match written.starts_with('~') {
            true => p.home.path().to_path_buf(),
            false => p.dir.path().to_path_buf(),
        };
        // Where the link leads: a copy of the files, each with other content.
        let outside = p.home.path().join("outside");
        let workspace = root.join(written.trim_start_matches("~/").trim_start_matches("./"));
        let inner = workspace
            .strip_prefix(root.join(swapped))
            .unwrap()
            .to_path_buf();
        for file in ["CLAUDE.md", ".claude/settings.json", ".mcp.json"] {
            let at = outside.join(&inner).join(file);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(&at, "victim\n").unwrap();
        }
        std::fs::remove_dir_all(root.join(swapped)).unwrap();
        std::os::unix::fs::symlink(&outside, root.join(swapped)).unwrap();
        reconfigure(&p, None);
        for args in [&["plan"][..], &["apply", "--yes"]] {
            let out = p.escadre().args(args).output().unwrap();
            let stderr = String::from_utf8(out.stderr).unwrap();
            assert_eq!(out.status.code(), Some(1), "{case} {args:?}: {stderr}");
            let error = match strip {
                false => {
                    "  ✕ reviewer: CLAUDE.md isn't where its record says any more (its workspace leads somewhere else now), so Escadre won't remove it\n    → point the workspace back where it was, or remove its files by hand\n"
                }
                true => NO_WORKSPACE,
            };
            assert_eq!(stderr, error, "{case} {strip} {args:?}");
        }
        for file in ["CLAUDE.md", ".claude/settings.json", ".mcp.json"] {
            assert_eq!(
                std::fs::read_to_string(outside.join(&inner).join(file)).unwrap(),
                "victim\n",
                "{case} {strip} {file}"
            );
        }
    }
}

/// DECISIONS 182 (a), N2: a declared agent whose workspace moved removes its old files from the
/// recorded workspace, so a link there is refused even outside the project.
#[test]
fn refuses_to_remove_a_moved_workspaces_old_files_through_a_link() {
    for strip in [false, true] {
        moved_workspace_with(strip);
    }
}

/// Drops the `workspace` of `p`'s reviewer record, as a record written before M11 lacks it.
fn strip_workspace(p: &common::Project) {
    let path = p.path(".escadre/state.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    state["agents"]["reviewer"]
        .as_object_mut()
        .unwrap()
        .remove("workspace");
    std::fs::write(&path, state.to_string()).unwrap();
}

const NO_WORKSPACE: &str = "  ✕ reviewer: its record in the state has no workspace, so Escadre won't remove its files\n    → put the agent back in escadre.yaml and run escadre apply, then destroy it, or remove its files by hand\n";

fn moved_workspace_with(strip: bool) {
    let p = project(REVIEWER);
    reconfigure(&p, Some("~/ws/reviewer"));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    if strip {
        strip_workspace(&p);
    }
    reconfigure(&p, Some("~/ws2/reviewer"));
    let outside = p.home.path().join("outside/.claude");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("settings.json"), "victim\n").unwrap();
    let old = p.home.path().join("ws/reviewer/.claude");
    std::fs::remove_dir_all(&old).unwrap();
    std::os::unix::fs::symlink(&outside, &old).unwrap();
    let error = match strip {
        false => {
            "  ✕ reviewer: .claude/settings.json goes through a link at .claude, so Escadre won't write there\n    → replace the link with a folder\n"
        }
        true => NO_WORKSPACE,
    };
    for args in [&["plan"][..], &["apply", "--yes"]] {
        p.escadre()
            .args(args)
            .assert()
            .code(1)
            .stdout("")
            .stderr(error);
    }
    assert_eq!(
        std::fs::read_to_string(outside.join("settings.json")).unwrap(),
        "victim\n"
    );
}

/// DECISIONS 182 (c): an apply with nothing to change still records the workspace a record
/// lacks.
#[test]
fn records_a_missing_workspace_on_an_apply_with_no_changes() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let path = p.path(".escadre/state.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let recorded = state["agents"]["reviewer"]
        .as_object_mut()
        .unwrap()
        .remove("workspace");
    std::fs::write(&path, state.to_string()).unwrap();
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    let state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(
        state["agents"]["reviewer"].get("workspace"),
        recorded.as_ref()
    );
}

/// The real folder of each local file's record, read from `p`'s state, by label.
fn folders(p: &common::Project) -> Vec<(String, Option<String>)> {
    let state: serde_json::Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    state["agents"]["reviewer"]["resources"]
        .as_object()
        .unwrap()
        .values()
        .map(|r| {
            (
                r["label"].as_str().unwrap().to_string(),
                r.get("folder").map(|f| f.as_str().unwrap().to_string()),
            )
        })
        .collect()
}

/// DECISIONS 184 (a): each file written here records its real folder, links resolved.
#[test]
fn records_the_real_folder_of_each_file_it_writes() {
    let p = project(REVIEWER);
    std::fs::create_dir_all(p.path("real-ws")).unwrap();
    std::os::unix::fs::symlink(p.path("real-ws"), p.path("ws")).unwrap();
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let real = std::fs::canonicalize(p.path("real-ws")).unwrap();
    let real = real.to_string_lossy();
    assert_eq!(
        folders(&p),
        [
            ("CLAUDE.md".to_string(), Some(real.to_string())),
            (
                ".claude/settings.json".into(),
                Some(format!("{real}/.claude"))
            ),
            (".mcp.json".into(), Some(real.to_string())),
        ]
    );
}

/// DECISIONS 184 (c): a record written before the real folder was, loads, plans no changes,
/// and an apply fills it in.
#[test]
fn records_a_missing_real_folder_on_an_apply_with_no_changes() {
    let p = project(REVIEWER);
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let recorded = folders(&p);
    let path = p.path(".escadre/state.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for resource in state["agents"]["reviewer"]["resources"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        resource.as_object_mut().unwrap().remove("folder");
    }
    std::fs::write(&path, state.to_string()).unwrap();
    assert!(folders(&p).iter().all(|(_, folder)| folder.is_none()));
    let unchanged = "\n  No changes. Your agents match escadre.yaml.\n";
    p.escadre().arg("plan").assert().code(0).stdout(unchanged);
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(unchanged);
    assert_eq!(folders(&p), recorded);
}
