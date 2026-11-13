use escadre_core::{
    AgentAction, AgentChange, DriftItem, DriftKind, Level, Outside, Plan, ResourceAction,
    ResourceChange, RightsChange, Sign, plan_columns, render_apply_line, render_apply_summary,
    render_drift, render_plan, render_valid,
};

fn change(agent: &str, provider: &str, action: AgentAction) -> AgentChange {
    AgentChange {
        agent: agent.into(),
        provider: provider.into(),
        target: None,
        action,
        after_create: false,
        rights: vec![],
        resources: vec![],
        next_rights: None,
        replaces: vec![],
        ..Default::default()
    }
}

fn right(sign: Sign, level: Level, right: &str) -> RightsChange {
    RightsChange {
        sign,
        level,
        right: right.into(),
    }
}

fn resource(label: &str, action: ResourceAction, outside: Option<Outside>) -> ResourceChange {
    ResourceChange {
        id: label.into(),
        host: None,
        label: label.into(),
        action,
        outside,
        content: None,
        ..Default::default()
    }
}

fn plan() -> Plan {
    let mut reviewer = change("reviewer", "claude-code", AgentAction::Create);
    reviewer.rights = vec![
        right(Sign::Plus, Level::Allow, "files.read"),
        right(Sign::Plus, Level::Ask, "github.add_issue_comment"),
    ];
    let mut triager = change("triager", "claude-code", AgentAction::Update);
    triager.rights = vec![right(Sign::Minus, Level::Allow, "shell")];
    triager.resources = vec![
        resource("CLAUDE.md", ResourceAction::Update, Some(Outside::Changed)),
        resource(".claude/skills/x/SKILL.md", ResourceAction::Create, None),
        resource(".mcp.json", ResourceAction::Delete, None),
    ];
    let mut old = change("support", "claude-code", AgentAction::Destroy);
    old.after_create = true;
    Plan {
        changes: vec![
            reviewer,
            triager,
            change("support", "codex", AgentAction::Create),
            old,
        ],
        ..Plan::default()
    }
}

#[test]
fn renders_a_plan() {
    assert_eq!(
        render_plan(&plan(), false, "escadre.yaml"),
        [
            "",
            "  + reviewer  claude-code  create",
            "      + allow  files.read",
            "      + ask    github.add_issue_comment",
            "  ~ triager   claude-code  update",
            "      - allow  shell",
            "      ~ CLAUDE.md  (changed outside Escadre)",
            "      + .claude/skills/x/SKILL.md",
            "      - .mcp.json",
            "  + support   codex        create",
            "  - support   claude-code  destroy (after create)",
            "",
            "  2 to create, 1 to update, 1 to destroy",
            "",
        ]
        .join("\n")
    );
}

#[test]
fn colors_signs_providers_and_notes() {
    let mut deleted = change("a", "fake", AgentAction::Update);
    deleted.resources = vec![resource(
        "role",
        ResourceAction::Update,
        Some(Outside::Deleted),
    )];
    assert_eq!(
        render_plan(
            &Plan {
                changes: vec![deleted],
                ..Plan::default()
            },
            true,
            "escadre.yaml"
        ),
        "\n  \x1b[33m~\x1b[39m a  \x1b[2mfake\x1b[22m  update\n      \x1b[33m~\x1b[39m role  \x1b[2m(deleted outside Escadre)\x1b[22m\n\n  1 to update\n"
    );
}

#[test]
fn renders_an_empty_plan() {
    assert_eq!(
        render_plan(&Plan::default(), false, "escadre.yaml"),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    assert_eq!(
        render_plan(&Plan::default(), false, "fleet.yaml"),
        "\n  No changes. Your agents match fleet.yaml.\n"
    );
}

#[test]
fn renders_apply_progress_and_summary() {
    let plan = plan();
    let columns = plan_columns(&plan);
    assert_eq!(
        render_apply_line(&plan.changes[0], &columns, false),
        "  ✓ reviewer  claude-code  created"
    );
    assert_eq!(
        render_apply_line(&plan.changes[3], &columns, false),
        "  ✓ support   claude-code  destroyed"
    );
    assert_eq!(
        render_apply_summary(&plan),
        "\n  Done. 2 created, 1 updated, 1 destroyed.\n"
    );
    assert_eq!(
        render_apply_summary(&Plan {
            changes: vec![change("a", "fake", AgentAction::Create)],
            ..Plan::default()
        }),
        "\n  Done. 1 created.\n"
    );
}

#[test]
fn renders_drift() {
    let item = |agent: &str, label: &str, kind| DriftItem {
        unset: Vec::new(),
        agent: agent.into(),
        host: None,
        label: label.into(),
        kind,
        account: None,
    };
    assert_eq!(
        render_drift(
            &[
                item("reviewer", "CLAUDE.md", DriftKind::Changed),
                item("reviewer", ".mcp.json", DriftKind::Deleted)
            ],
            false
        ),
        "\n  ~ reviewer  CLAUDE.md  changed outside Escadre\n  - reviewer  .mcp.json  deleted outside Escadre\n\n  2 resources changed outside Escadre. Run escadre apply to restore them.\n"
    );
    assert_eq!(
        render_drift(&[item("a", "x", DriftKind::Changed)], false),
        "\n  ~ a  x  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n"
    );
    assert_eq!(
        render_drift(&[], false),
        "\n  No drift. Everything matches the last apply.\n"
    );
}

#[test]
fn renders_a_valid_config() {
    assert_eq!(
        render_valid("escadre.yaml", 1, false),
        "\n  ✓ escadre.yaml is valid (1 agent)\n"
    );
    assert_eq!(
        render_valid("escadre.yaml", 0, false),
        "\n  ✓ escadre.yaml is valid (0 agents)\n"
    );
    assert_eq!(
        render_valid("fleet.yaml", 2, true),
        "\n  \x1b[32m✓\x1b[39m fleet.yaml is valid (2 agents)\n"
    );
}

fn on(host: &str, label: &str, action: ResourceAction, outside: Option<Outside>) -> ResourceChange {
    ResourceChange {
        host: Some(host.into()),
        ..resource(label, action, outside)
    }
}

/// `reviewer` created on `ci`, `triager` updated on two hosts, `support` moved off `ci`.
fn fleet() -> Plan {
    let mut reviewer = change("reviewer", "claude-code", AgentAction::Create);
    reviewer.target = Some("ci".into());
    reviewer.rights = vec![right(Sign::Plus, Level::Allow, "files.read")];
    let mut triager = change("triager", "claude-code", AgentAction::Update);
    triager.target = Some("ci".into());
    triager.resources = vec![
        on(
            "ci-2.internal",
            "CLAUDE.md",
            ResourceAction::Update,
            Some(Outside::Changed),
        ),
        on("ci-3.internal", "CLAUDE.md", ResourceAction::Create, None),
        on("ci-1.internal", "CLAUDE.md", ResourceAction::Delete, None),
        resource("CLAUDE.md", ResourceAction::Delete, None),
    ];
    let mut old = change("support", "claude-code", AgentAction::Destroy);
    old.after_create = true;
    old.target = Some("ci".into());
    Plan {
        changes: vec![
            reviewer,
            triager,
            change("support", "codex", AgentAction::Create),
            old,
        ],
        ..Plan::default()
    }
}

#[test]
fn renders_targets_and_hosts_in_a_plan() {
    assert_eq!(
        render_plan(&fleet(), false, "escadre.yaml"),
        [
            "",
            "  + reviewer  claude-code  create  on ci",
            "      + allow  files.read",
            "  ~ triager   claude-code  update  on ci",
            "      ~ ci-2.internal:CLAUDE.md  (changed outside Escadre)",
            "      + ci-3.internal:CLAUDE.md",
            "      - ci-1.internal:CLAUDE.md",
            "      - CLAUDE.md",
            "  + support   codex        create",
            "  - support   claude-code  destroy (after create)  on ci",
            "",
            "  2 to create, 1 to update, 1 to destroy",
            "",
        ]
        .join("\n")
    );
    let plan = fleet();
    let columns = plan_columns(&plan);
    assert_eq!(
        render_apply_line(&plan.changes[0], &columns, false),
        "  ✓ reviewer  claude-code  created  on ci"
    );
    assert_eq!(
        render_apply_line(&plan.changes[2], &columns, false),
        "  ✓ support   codex        created"
    );
}

#[test]
fn dims_the_target() {
    let plan = Plan {
        changes: vec![fleet().changes.remove(0)],
        ..Plan::default()
    };
    assert_eq!(
        render_plan(&plan, true, "escadre.yaml"),
        "\n  \x1b[32m+\x1b[39m reviewer  \x1b[2mclaude-code\x1b[22m  create  \x1b[2mon ci\x1b[22m\n      \x1b[32m+\x1b[39m allow  files.read\n\n  1 to create\n"
    );
    assert_eq!(
        render_apply_line(&plan.changes[0], &plan_columns(&plan), true),
        "  \x1b[32m✓\x1b[39m reviewer  \x1b[2mclaude-code\x1b[22m  created  \x1b[2mon ci\x1b[22m"
    );
}

#[test]
fn renders_drift_on_hosts() {
    let item = |host: Option<&str>, label: &str, kind| DriftItem {
        unset: Vec::new(),
        agent: "reviewer".into(),
        host: host.map(Into::into),
        label: label.into(),
        kind,
        account: None,
    };
    assert_eq!(
        render_drift(
            &[
                item(Some("ci-2.internal"), "CLAUDE.md", DriftKind::Changed),
                item(None, ".mcp.json", DriftKind::Deleted)
            ],
            false
        ),
        "\n  ~ reviewer  ci-2.internal:CLAUDE.md  changed outside Escadre\n  - reviewer  .mcp.json                deleted outside Escadre\n\n  2 resources changed outside Escadre. Run escadre apply to restore them.\n"
    );
}

#[test]
fn serializes_changes_and_drift_for_json_output() {
    let mut triager = fleet().changes.remove(1);
    triager.resources[0].content = Some("never shown".into());
    triager.next_rights = Some(escadre_core::RightsState::default());
    assert_eq!(
        serde_json::to_value(&triager).unwrap(),
        serde_json::json!({
            "agent": "triager", "provider": "claude-code", "target": "ci", "action": "update",
            "afterCreate": false, "rights": [],
            "resources": [
                { "id": "CLAUDE.md", "host": "ci-2.internal", "label": "CLAUDE.md", "action": "update", "outside": "changed" },
                { "id": "CLAUDE.md", "host": "ci-3.internal", "label": "CLAUDE.md", "action": "create" },
                { "id": "CLAUDE.md", "host": "ci-1.internal", "label": "CLAUDE.md", "action": "delete" },
                { "id": "CLAUDE.md", "label": "CLAUDE.md", "action": "delete" }
            ]
        })
    );
    assert_eq!(
        serde_json::to_value(&fleet().changes[0].rights).unwrap(),
        serde_json::json!([{ "sign": "+", "level": "allow", "right": "files.read" }])
    );
    assert_eq!(
        serde_json::to_value(fleet().summary()).unwrap(),
        serde_json::json!({ "create": 2, "update": 1, "destroy": 1 })
    );
    let item = DriftItem {
        unset: Vec::new(),
        agent: "reviewer".into(),
        host: None,
        label: ".mcp.json".into(),
        kind: DriftKind::Deleted,
        account: None,
    };
    assert_eq!(
        serde_json::to_value(&item).unwrap(),
        serde_json::json!({ "agent": "reviewer", "label": ".mcp.json", "kind": "deleted" })
    );
}
