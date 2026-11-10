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
        agent: agent.into(),
        host: None,
        label: label.into(),
        kind,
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
