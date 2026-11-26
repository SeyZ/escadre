//! How a value read from the state is shown (DECISIONS 153 (f), 154, 158): `shown`'s rules 1 to
//! 4, for every kind.

use escadre_core::is_name;
use escadre_core::shown::{self, Kind};

const HIDDEN: &str = "(it looks like it holds a secret, so it isn't shown)";

/// A GitHub token split by a zero-width space, which only a judge after cleaning catches.
const SPLIT_TOKEN: &str = "ghp_\u{200b}aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

const KINDS: [(Kind, &str); 13] = [
    (Kind::Agent, "an agent"),
    (Kind::Owner, "an owner"),
    (Kind::Host, "a host"),
    (Kind::Account, "an account"),
    (Kind::Label, "a label"),
    (Kind::Channel, "a channel"),
    (Kind::Right, "a right"),
    (Kind::Target, "a target"),
    (Kind::Bot, "a bot"),
    (Kind::Command, "a command"),
    (Kind::File, "a file"),
    (Kind::Id, "a resource id"),
    (Kind::Variable, "a variable"),
];

#[test]
fn shows_a_clean_value_as_it_is_for_every_kind() {
    for (kind, _) in KINDS {
        assert_eq!(shown::name(kind, "reviewer"), "reviewer");
        assert_eq!(shown::name_json("reviewer"), Some("reviewer".to_string()));
    }
    // A label keeps its spaces, slashes and dots.
    assert_eq!(
        shown::name(Kind::Label, "~/.claude/agents/reviewer.md"),
        "~/.claude/agents/reviewer.md"
    );
}

#[test]
fn strips_escapes_bidi_overrides_and_zero_width_characters() {
    let raw = "re\u{1b}[31mview\u{202e}er\u{200b}";
    assert_eq!(shown::name(Kind::Agent, raw), "re[31mviewer");
    assert_eq!(shown::name_json(raw), Some("re[31mviewer".to_string()));
}

#[test]
fn hides_a_secret_even_when_a_hidden_character_splits_it() {
    for (kind, noun) in KINDS {
        assert_eq!(shown::name(kind, SPLIT_TOKEN), format!("{noun} {HIDDEN}"));
        assert_eq!(
            shown::name(kind, "xoxb-1234567890-abcdefghijkl"),
            format!("{noun} {HIDDEN}")
        );
    }
    assert_eq!(shown::name_json(SPLIT_TOKEN), None);
}

#[test]
fn says_unnamed_for_a_value_left_empty_once_cleaned() {
    for (kind, noun) in KINDS {
        let unnamed = format!("an unnamed {}", noun.split_once(' ').unwrap().1);
        for raw in ["", "\u{1b}", "\u{202e}\u{200b}", "   "] {
            assert_eq!(shown::name(kind, raw), unnamed, "{raw:?}");
            assert_eq!(shown::name_json(raw), None, "{raw:?}");
        }
    }
}

#[test]
fn shows_a_provider_only_when_it_is_a_provider_name() {
    for name in ["codex", "@escadre/codex", "my-plugin"] {
        assert_eq!(shown::provider(name), name);
        assert_eq!(shown::provider_json(name), Some(name.to_string()));
    }
    for raw in [
        "../bin/evil",
        "codex\u{1b}[2J",
        "Codex",
        "",
        "@other/codex",
        SPLIT_TOKEN,
        // DECISIONS 160 (d): a provider name that looks like a token is hidden too.
        "sk-ant-api03-a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6",
        "@escadre/sk-ant-api03-a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6",
    ] {
        assert_eq!(shown::provider(raw), "another provider", "{raw:?}");
        assert_eq!(shown::provider_json(raw), None, "{raw:?}");
    }
}

#[test]
fn shows_a_value_with_a_grammar_only_when_it_matches() {
    assert_eq!(shown::grammar(Kind::Target, "ci", is_name), "ci");
    assert_eq!(shown::grammar_json("ci", is_name), Some("ci".to_string()));
    for raw in ["../etc", "ci\u{1b}[2J", "", "\u{200b}"] {
        assert_eq!(
            shown::grammar(Kind::Target, raw, is_name),
            "an unnamed target",
            "{raw:?}"
        );
        assert_eq!(shown::grammar_json(raw, is_name), None, "{raw:?}");
    }
    // A value its grammar takes that still looks like a secret.
    let secret = "xoxb-1234567890-abcdefghijkl";
    assert!(is_name(secret));
    assert_eq!(
        shown::grammar(Kind::Target, secret, is_name),
        format!("a target {HIDDEN}")
    );
    assert_eq!(shown::grammar_json(secret, is_name), None);
    assert_eq!(
        shown::grammar(Kind::Target, SPLIT_TOKEN, is_name),
        format!("a target {HIDDEN}")
    );
}

#[test]
fn reads_back_which_text_is_a_hidden_or_unnamed_form() {
    assert!(shown::is_named(Kind::Agent, "reviewer"));
    assert!(!shown::is_named(
        Kind::Agent,
        &shown::name(Kind::Agent, SPLIT_TOKEN)
    ));
    assert!(!shown::is_named(
        Kind::Agent,
        &shown::name(Kind::Agent, "\u{1b}")
    ));
    assert!(shown::is_named(Kind::Host, "an agent"));
}

mod lines {
    //! The plan, apply and drift lines, and their `--json`, of values a state record gave.

    use escadre_core::{
        AgentAction, AgentChange, DriftItem, DriftKind, Handover, Level, ListensChange,
        OwnershipChange, OwnershipKey, Plan, ResourceAction, ResourceChange, RightsChange, Sign,
        plan_columns, render_apply_line, render_drift, render_plan,
    };
    use serde_json::{Value, json};

    use super::{HIDDEN, SPLIT_TOKEN};

    fn plan(change: AgentChange) -> Plan {
        Plan {
            changes: vec![change],
            ..Plan::default()
        }
    }

    fn deleted(id: &str, host: Option<&str>, label: &str) -> ResourceChange {
        ResourceChange {
            id: id.into(),
            host: host.map(str::to_string),
            label: label.into(),
            action: ResourceAction::Delete,
            ..ResourceChange::default()
        }
    }

    /// U1, U2, U3, U16's text: a destroy, all of whose values come from the state.
    #[test]
    fn shows_a_destroy_read_from_the_state_safely() {
        let mut resource = deleted(
            "file:/w/CLAUDE.md\u{1b}[2J",
            Some(SPLIT_TOKEN),
            "CLA\u{1b}UDE.md",
        );
        resource.account = Some("A\u{202e}B".into());
        resource.channel = Some("sup\u{200b}port".into());
        let change = AgentChange {
            agent: "wri\u{1b}[2Jter\u{202e}".into(),
            provider: "codex\u{1b}".into(),
            target: Some("../etc".into()),
            owner: Some("\u{1b}".into()),
            action: AgentAction::Destroy,
            resources: vec![resource],
            ..AgentChange::default()
        };
        let plan = plan(change);
        assert_eq!(
            render_plan(&plan, false, "escadre.yaml"),
            "\n  - wri[2Jter  another provider  destroy  on an unnamed target\n\n  1 to destroy\n"
        );
        assert_eq!(
            render_apply_line(&plan.changes[0], &plan_columns(&plan), false),
            "  ✓ wri[2Jter  another provider  destroyed  on an unnamed target"
        );
        let json: Value = serde_json::to_value(&plan.changes[0]).unwrap();
        assert_eq!(json["agent"], "wri[2Jter");
        assert_eq!(json["provider"], Value::Null);
        assert_eq!(json["target"], Value::Null);
        assert_eq!(json["owner"], Value::Null);
        assert_eq!(
            json["resources"],
            json!([{ "id": "file:/w/CLAUDE.md[2J", "host": null, "account": "AB", "label": "CLAUDE.md", "action": "delete", "channel": "support" }])
        );
    }

    #[test]
    fn keeps_a_clean_destroy_as_m7_shows_it() {
        let change = AgentChange {
            agent: "writer".into(),
            provider: "codex".into(),
            target: Some("ci".into()),
            action: AgentAction::Destroy,
            resources: vec![deleted(
                "file:/w/AGENTS.md",
                Some("ci-1.internal"),
                "AGENTS.md",
            )],
            ..AgentChange::default()
        };
        let plan = plan(change);
        assert_eq!(
            render_plan(&plan, false, "escadre.yaml"),
            "\n  - writer  codex  destroy  on ci\n\n  1 to destroy\n"
        );
        assert_eq!(
            serde_json::to_value(&plan.changes[0]).unwrap(),
            json!({ "agent": "writer", "provider": "codex", "target": "ci", "action": "destroy", "afterCreate": false, "rights": [], "resources": [{ "id": "file:/w/AGENTS.md", "host": "ci-1.internal", "label": "AGENTS.md", "action": "delete" }] })
        );
    }

    /// U4 to U8: what an update takes from the agent's record. The config's side stays as it is.
    #[test]
    fn shows_what_an_update_takes_from_the_record_safely() {
        let holder = Handover {
            agent: SPLIT_TOKEN.into(),
            provider: "../x".into(),
            target: Some("ci".into()),
            host: Some("h\u{1b}ost".into()),
            released: false,
        };
        let change = AgentChange {
            agent: "reviewer".into(),
            provider: "fake".into(),
            action: AgentAction::Update,
            ownership: vec![
                OwnershipChange {
                    sign: '-',
                    key: OwnershipKey::Owner,
                    value: "@al\u{1b}ice".into(),
                    was: None,
                },
                OwnershipChange {
                    sign: '~',
                    key: OwnershipKey::Owner,
                    value: "@bob".into(),
                    was: Some(SPLIT_TOKEN.into()),
                },
            ],
            rights: vec![
                RightsChange {
                    sign: Sign::Minus,
                    level: Level::Allow,
                    right: "files.read\u{1b}[2J".into(),
                },
                RightsChange {
                    sign: Sign::Plus,
                    level: Level::Deny,
                    right: "shell".into(),
                },
            ],
            listens: vec![
                ListensChange {
                    sign: Sign::Minus,
                    channel: "al\u{202e}erts".into(),
                    handover: None,
                },
                ListensChange {
                    sign: Sign::Plus,
                    channel: "support".into(),
                    handover: Some(holder),
                },
            ],
            resources: vec![deleted("file:/x", Some("ci\u{1b}-1"), "CLA\u{1b}UDE.md")],
            ..AgentChange::default()
        };
        let plan = plan(change);
        assert_eq!(
            render_plan(&plan, false, "escadre.yaml"),
            format!(
                "\n  ~ reviewer  fake  update\n      - owner  @alice\n      ~ owner  @bob  (was an owner {HIDDEN})\n      - allow  files.read[2J\n      + deny   shell\n      - listens  alerts\n      + listens  support  (handover from an agent {HIDDEN} on another provider at host)\n      - ci-1:CLAUDE.md\n\n  1 to update\n"
            )
        );
        let json: Value = serde_json::to_value(&plan.changes[0]).unwrap();
        assert_eq!(
            json["ownership"],
            json!([
                { "sign": "-", "key": "owner", "value": "@alice" },
                { "sign": "~", "key": "owner", "value": "@bob", "was": null }
            ])
        );
        assert_eq!(
            json["rights"],
            json!([
                { "sign": "-", "level": "allow", "right": "files.read[2J" },
                { "sign": "+", "level": "deny", "right": "shell" }
            ])
        );
        assert_eq!(
            json["listens"],
            json!([
                { "sign": "-", "channel": "alerts" },
                { "sign": "+", "channel": "support", "handover": { "agent": null, "provider": null, "target": "ci", "host": "host", "released": false } }
            ])
        );
        assert_eq!(
            json["resources"],
            json!([{ "id": "file:/x", "host": "ci-1", "label": "CLAUDE.md", "action": "delete" }])
        );
    }

    /// U19: every drift value comes from the state.
    #[test]
    fn shows_drift_read_from_the_state_safely() {
        let items = [
            DriftItem {
                agent: SPLIT_TOKEN.into(),
                host: Some("h\u{1b}".into()),
                account: None,
                label: "\u{1b}".into(),
                kind: DriftKind::Unchecked,
                unset: vec!["A\u{1b}B".into(), "GOOD".into()],
            },
            DriftItem {
                agent: "wri\u{1b}ter".into(),
                host: None,
                account: Some("K\u{200b}EY".into()),
                label: "CLAUDE.md".into(),
                kind: DriftKind::Changed,
                unset: Vec::new(),
            },
        ];
        let agent = format!("an agent {HIDDEN}");
        assert_eq!(
            render_drift(&items, false),
            format!(
                "\n  ? {agent}  h:an unnamed label  not checked, an unnamed variable, GOOD aren't set\n  ~ {:<w$}  {:<18}  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it. 1 resource wasn't checked.\n",
                "writer",
                "CLAUDE.md",
                w = agent.chars().count()
            )
        );
        assert_eq!(
            serde_json::to_value(&items).unwrap(),
            json!([
                { "agent": null, "host": "h", "label": null, "kind": "unchecked", "unset": [null, "GOOD"] },
                { "agent": "writer", "account": "KEY", "label": "CLAUDE.md", "kind": "changed" }
            ])
        );
    }
}
