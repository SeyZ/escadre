mod common;

use common::{HELD_VALUE, REVIEWER, TOOLS, hold_a_value, project};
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
        .stderr(contains("→ available providers: claude-code, codex\n"));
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
