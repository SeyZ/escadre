//! Owners and audiences in plan, apply and state (M9 spec §6.1, §6.3, §7.8).

mod common;

use std::os::unix::fs::MetadataExt;
use std::sync::Arc;

use common::{MemoryFs, ctx_for, fake, fakes, resolved, resolver, spec, state_for, write_fixture};
use escadre_core::{
    AgentAction, AgentChange, AgentState, Audience, Level, ListensChange, OwnershipChange,
    OwnershipKey, Plan, ResolvedAgent, ResourceState, RetiringState, RightsChange, RightsState,
    Sign, State, apply_plan, compute_plan, read_state, render_plan, write_state,
};
use escadre_provider::Provider;
use indexmap::IndexMap;

/// `name` on `provider`, owned by `owner`, with `audience`, its resources rendered.
fn owned(
    name: &str,
    provider: &Arc<dyn Provider>,
    owner: Option<&str>,
    audience: Audience,
) -> ResolvedAgent {
    let mut agent = spec(name);
    agent.provider = provider.name().into();
    ResolvedAgent {
        owner: owner.map(str::to_string),
        audience,
        ..resolved(agent, provider)
    }
}

/// `agents` applied: their files in `fs`, and each record holding the agent's owner and audience.
fn applied(agents: &[ResolvedAgent], fs: &MemoryFs) -> State {
    let mut state = state_for(agents, fs);
    for agent in agents {
        let record = state.agents.get_mut(&agent.spec.name).unwrap();
        record.owner = agent.owner.clone();
        record.audience = agent.audience;
    }
    state
}

fn line(sign: char, key: OwnershipKey, value: &str, was: Option<&str>) -> OwnershipChange {
    OwnershipChange {
        sign,
        key,
        value: value.into(),
        was: was.map(str::to_string),
    }
}

/// Each change as (agent, provider, action, after create, owner, audience, ownership lines).
type Owned = (
    String,
    String,
    AgentAction,
    bool,
    Option<String>,
    Audience,
    Vec<OwnershipChange>,
);

fn owners(plan: &Plan) -> Vec<Owned> {
    plan.changes
        .iter()
        .map(|c| {
            (
                c.agent.clone(),
                c.provider.clone(),
                c.action,
                c.after_create,
                c.owner.clone(),
                c.audience,
                c.ownership.clone(),
            )
        })
        .collect()
}

fn owned_change(
    agent: &str,
    provider: &str,
    action: AgentAction,
    after_create: bool,
    owner: Option<&str>,
    audience: Audience,
    ownership: Vec<OwnershipChange>,
) -> Owned {
    (
        agent.into(),
        provider.into(),
        action,
        after_create,
        owner.map(str::to_string),
        audience,
        ownership,
    )
}

#[test]
fn takes_owners_from_the_config_and_a_destroys_from_its_state_record() {
    let fs = MemoryFs::new();
    let fake = fake().arc();
    let state = applied(
        &[
            owned("triager", &fake, None, Audience::Shared),
            owned("legacy", &fake, Some("@carol"), Audience::Shared),
            owned("quiet", &fake, Some("@dan"), Audience::Private),
        ],
        &fs,
    );
    let out = compute_plan(
        &[
            owned("support", &fake, Some("@acme/support"), Audience::Shared),
            owned("reviewer", &fake, Some("@alice"), Audience::Private),
            owned("triager", &fake, Some("bob@acme.com"), Audience::Shared),
            owned("quiet", &fake, Some("@dan"), Audience::Private),
        ],
        &state,
        &resolver([fake.clone()]),
        &ctx_for(&fs),
    );
    assert_eq!(out.diagnostics, vec![]);
    use AgentAction::{Create, Destroy, Update};
    assert_eq!(
        owners(&out.plan),
        [
            owned_change(
                "support",
                "fake",
                Create,
                false,
                Some("@acme/support"),
                Audience::Shared,
                vec![]
            ),
            owned_change(
                "reviewer",
                "fake",
                Create,
                false,
                Some("@alice"),
                Audience::Private,
                vec![]
            ),
            owned_change(
                "triager",
                "fake",
                Update,
                false,
                Some("bob@acme.com"),
                Audience::Shared,
                vec![line('+', OwnershipKey::Owner, "bob@acme.com", None)]
            ),
            owned_change(
                "legacy",
                "fake",
                Destroy,
                false,
                Some("@carol"),
                Audience::Shared,
                vec![]
            ),
        ]
    );
    // Only its owner changed: no resource, rights or listens line.
    let triager = &out.plan.changes[2];
    assert_eq!(
        (&triager.resources, &triager.rights, &triager.listens),
        (&vec![], &vec![], &vec![])
    );
    assert_eq!(
        render_plan(&out.plan, false, "escadre.yaml"),
        [
            "",
            "  + support   fake  create  owned by @acme/support",
            "  + reviewer  fake  create  owned by @alice  (private)",
            "  ~ triager   fake  update  owned by bob@acme.com",
            "      + owner  bob@acme.com",
            "  - legacy    fake  destroy  owned by @carol",
            "",
            "  2 to create, 1 to update, 1 to destroy",
            "",
        ]
        .join("\n")
    );
}

/// The plan of `reviewer` on `fake`, recorded as `was` and configured as `now`.
fn replan(was: (Option<&str>, Audience), now: (Option<&str>, Audience)) -> Plan {
    let fs = MemoryFs::new();
    let fake = fake().arc();
    let state = applied(&[owned("reviewer", &fake, was.0, was.1)], &fs);
    let out = compute_plan(
        &[owned("reviewer", &fake, now.0, now.1)],
        &state,
        &resolver([fake.clone()]),
        &ctx_for(&fs),
    );
    assert_eq!(out.diagnostics, vec![]);
    out.plan
}

#[test]
fn updates_an_agent_whose_owner_or_audience_alone_changes() {
    use Audience::{Private, Shared};
    use OwnershipKey::{Audience as Aud, Owner};
    let cases = [
        (
            (None, Shared),
            (Some("@bob"), Shared),
            vec![line('+', Owner, "@bob", None)],
            "      + owner  @bob",
        ),
        (
            (Some("@alice"), Shared),
            (None, Shared),
            vec![line('-', Owner, "@alice", None)],
            "      - owner  @alice",
        ),
        (
            (Some("@alice"), Shared),
            (Some("@Alice"), Shared),
            vec![line('~', Owner, "@Alice", Some("@alice"))],
            "      ~ owner  @Alice  (was @alice)",
        ),
        (
            (Some("@alice"), Private),
            (Some("@alice"), Shared),
            vec![line('~', Aud, "shared", Some("private"))],
            "      ~ audience  shared  (was private)",
        ),
        (
            (Some("@alice"), Shared),
            (Some("@bob"), Private),
            vec![
                line('~', Owner, "@bob", Some("@alice")),
                line('~', Aud, "private", Some("shared")),
            ],
            "      ~ owner  @bob  (was @alice)\n      ~ audience  private  (was shared)",
        ),
    ];
    for (was, now, ownership, lines) in cases {
        let plan = replan(was, now);
        assert_eq!(plan.changes.len(), 1, "{was:?} to {now:?}");
        let change = &plan.changes[0];
        assert_eq!(
            (change.action, &change.ownership, change.resources.len()),
            (AgentAction::Update, &ownership, 0),
            "{was:?} to {now:?}"
        );
        let suffix = match now {
            (Some(owner), Private) => format!("  owned by {owner}  (private)"),
            (Some(owner), Shared) => format!("  owned by {owner}"),
            (None, _) => String::new(),
        };
        assert_eq!(
            render_plan(&plan, false, "escadre.yaml"),
            format!("\n  ~ reviewer  fake  update{suffix}\n{lines}\n\n  1 to update\n")
        );
    }
    assert_eq!(
        replan((Some("@alice"), Private), (Some("@alice"), Private)),
        Plan::default()
    );
}

#[test]
fn diffs_a_switchs_owner_and_audience_against_the_old_record() {
    let fs = MemoryFs::new();
    let (fake, fake2) = fakes();
    let providers = resolver([fake.clone(), fake2.clone()]);
    let state = applied(
        &[owned("reviewer", &fake, Some("@alice"), Audience::Private)],
        &fs,
    );
    let plan = |owner: Option<&str>, audience: Audience| {
        let out = compute_plan(
            &[owned("reviewer", &fake2, owner, audience)],
            &state,
            &providers,
            &ctx_for(&fs),
        );
        assert_eq!(out.diagnostics, vec![]);
        out.plan
    };

    let moved = plan(Some("@bob"), Audience::Shared);
    assert_eq!(
        owners(&moved),
        [
            owned_change(
                "reviewer",
                "fake2",
                AgentAction::Create,
                false,
                Some("@bob"),
                Audience::Shared,
                vec![
                    line('~', OwnershipKey::Owner, "@bob", Some("@alice")),
                    line('~', OwnershipKey::Audience, "shared", Some("private")),
                ]
            ),
            owned_change(
                "reviewer",
                "fake",
                AgentAction::Destroy,
                true,
                Some("@alice"),
                Audience::Private,
                vec![]
            ),
        ]
    );
    assert_eq!(
        render_plan(&moved, false, "escadre.yaml"),
        [
            "",
            "  + reviewer  fake2  create  owned by @bob",
            "      ~ owner  @bob  (was @alice)",
            "      ~ audience  shared  (was private)",
            "  - reviewer  fake   destroy (after create)  owned by @alice  (private)",
            "",
            "  1 to create, 1 to destroy",
            "",
        ]
        .join("\n")
    );

    // A switch that keeps its owner and audience has no ownership line, and one to an
    // agent the record had no owner for adds it.
    let kept = plan(Some("@alice"), Audience::Private);
    assert_eq!(kept.changes[0].ownership, vec![]);
    assert_eq!(
        render_plan(&kept, false, "escadre.yaml"),
        "\n  + reviewer  fake2  create  owned by @alice  (private)\n  - reviewer  fake   destroy (after create)  owned by @alice  (private)\n\n  1 to create, 1 to destroy\n"
    );
    let unowned = applied(&[owned("reviewer", &fake, None, Audience::Shared)], &fs);
    let out = compute_plan(
        &[owned("reviewer", &fake2, Some("@bob"), Audience::Shared)],
        &unowned,
        &providers,
        &ctx_for(&fs),
    );
    assert_eq!(
        render_plan(&out.plan, false, "escadre.yaml"),
        "\n  + reviewer  fake2  create  owned by @bob\n      + owner  @bob\n  - reviewer  fake   destroy (after create)\n\n  1 to create, 1 to destroy\n"
    );
}

#[test]
fn records_owner_and_audience_with_the_agent_when_it_applies() {
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let fake = fake().arc();
    let providers = resolver([fake.clone()]);
    let agent = owned("reviewer", &fake, Some("@alice"), Audience::Private);
    let out = compute_plan(
        std::slice::from_ref(&agent),
        &State::empty(),
        &providers,
        &ctx_for(&fs),
    );
    let next = apply_plan(
        &out.plan,
        &State::empty(),
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    let expected = applied(&[agent], &MemoryFs::new());
    assert_eq!(next, expected);
    assert_eq!(read_state(dir.path()), Ok(expected));
    let record = &next.agents["reviewer"];
    assert_eq!(
        (record.owner.as_deref(), record.audience),
        (Some("@alice"), Audience::Private)
    );
}

#[test]
fn writes_owner_after_target_and_audience_only_when_private() {
    let dir = write_fixture(&[]);
    let mut resources = IndexMap::new();
    resources.insert(
        "mem:/reviewer/role".to_string(),
        ResourceState {
            label: "role".into(),
            hash: "sha256-1".into(),
            ..Default::default()
        },
    );
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake".into(),
            target: Some("ops".into()),
            workspace: None,
            owner: Some("@alice".into()),
            audience: Audience::Private,
            rights: RightsState {
                allow: vec!["files.read".into()],
                ask: vec![],
                deny: vec!["shell".into()],
            },
            listens: vec!["support".into()],
            inputs: IndexMap::new(),
            resources,
            retiring: Some(RetiringState {
                provider: "fake2".into(),
                target: None,
                resources: IndexMap::new(),
            }),
        },
    );
    state.agents.insert(
        "triager".into(),
        AgentState {
            provider: "fake".into(),
            owner: Some("bob@acme.com".into()),
            ..Default::default()
        },
    );
    state.agents.insert(
        "legacy".into(),
        AgentState {
            provider: "fake".into(),
            ..Default::default()
        },
    );
    write_state(dir.path(), &state).unwrap();
    let rights = "\"rights\": {\n        \"allow\": [],\n        \"ask\": [],\n        \"deny\": []\n      },";
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap(),
        format!(
            r#"{{
  "version": 1,
  "agents": {{
    "reviewer": {{
      "provider": "fake",
      "target": "ops",
      "owner": "@alice",
      "audience": "private",
      "rights": {{
        "allow": [
          "files.read"
        ],
        "ask": [],
        "deny": [
          "shell"
        ]
      }},
      "listens": [
        "support"
      ],
      "resources": {{
        "mem:/reviewer/role": {{
          "label": "role",
          "hash": "sha256-1"
        }}
      }},
      "retiring": {{
        "provider": "fake2",
        "resources": {{}}
      }}
    }},
    "triager": {{
      "provider": "fake",
      "owner": "bob@acme.com",
      {rights}
      "resources": {{}}
    }},
    "legacy": {{
      "provider": "fake",
      {rights}
      "resources": {{}}
    }}
  }}
}}
"#
        )
    );
    assert_eq!(read_state(dir.path()), Ok(state.clone()));

    // A record that writes the default audience reads as shared, and is written without it.
    let path = dir.path().join(".escadre/state.json");
    let text = std::fs::read_to_string(&path).unwrap().replace(
        "\"owner\": \"bob@acme.com\",",
        "\"owner\": \"bob@acme.com\",\n      \"audience\": \"shared\",",
    );
    std::fs::write(&path, text).unwrap();
    assert_eq!(read_state(dir.path()), Ok(state));
}

#[test]
fn writes_nothing_on_hosts_and_saves_once_when_only_ownership_changes() {
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let fake = fake().arc();
    let providers = resolver([fake.clone()]);
    let state = applied(
        &[owned("reviewer", &fake, Some("@alice"), Audience::Private)],
        &fs,
    );
    write_state(dir.path(), &state).unwrap();
    let files = fs.files();
    let out = compute_plan(
        &[owned("reviewer", &fake, Some("@bob"), Audience::Shared)],
        &state,
        &providers,
        &ctx_for(&fs),
    );
    assert_eq!(out.plan.changes.len(), 1);
    assert_eq!(out.plan.changes[0].ownership.len(), 2);

    // Counting saves: each one writes `state.json.tmp`, then renames it over `state.json`.
    // With the temp name linked to `probe` first, one save makes `state.json` that file,
    // and any later save replaces it with a new one.
    let probe = dir.path().join("probe");
    let saved = dir.path().join(".escadre/state.json");
    std::fs::write(&probe, "").unwrap();
    std::fs::hard_link(&probe, dir.path().join(".escadre/state.json.tmp")).unwrap();
    let mut seen = Vec::new();
    let next = apply_plan(
        &out.plan,
        &state,
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |c| seen.push(format!("{}:{:?}", c.agent, c.action)),
    )
    .unwrap();
    assert_eq!(seen, ["reviewer:Update"]);
    assert_eq!(fs.ops(), Vec::<String>::new());
    assert_eq!(fs.files(), files);
    let inode = |path: &std::path::Path| std::fs::metadata(path).unwrap().ino();
    assert_eq!(inode(&saved), inode(&probe), "saved more than once");
    assert!(!dir.path().join(".escadre/state.json.tmp").exists());

    let mut expected = state.clone();
    let record = expected.agents.get_mut("reviewer").unwrap();
    record.owner = Some("@bob".into());
    record.audience = Audience::Shared;
    assert_eq!(next, expected);
    assert_eq!(read_state(dir.path()), Ok(expected));
}

/// §6.3's `triager` change, without what `--json` leaves out.
fn triager() -> AgentChange {
    AgentChange {
        agent: "triager".into(),
        provider: "codex".into(),
        owner: Some("bob@acme.com".into()),
        action: AgentAction::Update,
        ownership: vec![line('+', OwnershipKey::Owner, "bob@acme.com", None)],
        ..Default::default()
    }
}

#[test]
fn serializes_owner_audience_and_ownership_in_json_order() {
    assert_eq!(
        serde_json::to_string_pretty(&triager()).unwrap(),
        r#"{
  "agent": "triager",
  "provider": "codex",
  "owner": "bob@acme.com",
  "audience": "shared",
  "action": "update",
  "afterCreate": false,
  "ownership": [
    {
      "sign": "+",
      "key": "owner",
      "value": "bob@acme.com"
    }
  ],
  "rights": [],
  "resources": []
}"#
    );
    assert_eq!(
        serde_json::to_string(&line(
            '~',
            OwnershipKey::Audience,
            "shared",
            Some("private")
        ))
        .unwrap(),
        r#"{"sign":"~","key":"audience","value":"shared","was":"private"}"#
    );
    let graduation = AgentChange {
        agent: "reviewer".into(),
        provider: "claude-code".into(),
        target: Some("ops".into()),
        owner: Some("@bob".into()),
        action: AgentAction::Update,
        ownership: vec![
            line('~', OwnershipKey::Owner, "@bob", Some("@alice")),
            line('~', OwnershipKey::Audience, "shared", Some("private")),
        ],
        rights: vec![RightsChange {
            sign: Sign::Plus,
            level: escadre_core::Level::Allow,
            right: "files.read".into(),
        }],
        ..Default::default()
    };
    assert_eq!(
        serde_json::to_string(&graduation).unwrap(),
        concat!(
            r#"{"agent":"reviewer","provider":"claude-code","target":"ops","owner":"@bob","audience":"shared","#,
            r#""action":"update","afterCreate":false,"ownership":[{"sign":"~","key":"owner","value":"@bob","was":"@alice"},"#,
            r#"{"sign":"~","key":"audience","value":"shared","was":"private"}],"#,
            r#""rights":[{"sign":"+","level":"allow","right":"files.read"}],"resources":[]}"#
        )
    );
}

#[test]
fn serializes_a_change_without_an_owner_as_before() {
    let mut change = triager();
    change.owner = None;
    change.ownership.clear();
    assert_eq!(
        serde_json::to_string(&change).unwrap(),
        r#"{"agent":"triager","provider":"codex","action":"update","afterCreate":false,"rights":[],"resources":[]}"#
    );
    // `audience` comes with `owner` only, even for a private record without one.
    change.audience = Audience::Private;
    change.target = Some("ops".into());
    assert_eq!(
        serde_json::to_string(&change).unwrap(),
        r#"{"agent":"triager","provider":"codex","target":"ops","action":"update","afterCreate":false,"rights":[],"resources":[]}"#
    );
}

#[test]
fn never_shows_a_secret_looking_owner_from_a_state_record() {
    // `escadre.yaml` refuses such an owner (DECISIONS 130 (b)), but a state file can be edited
    // by hand: its owner is read as missing, so neither the plan nor `--json` shows it.
    let secret = "@ghp_FAKEfake0123456789FAKEfake0123456789";
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let fake = fake().arc();
    let edited = applied(
        &[
            owned("reviewer", &fake, Some(secret), Audience::Private),
            owned("legacy", &fake, Some(secret), Audience::Shared),
        ],
        &fs,
    );
    write_state(dir.path(), &edited).unwrap();
    let state = read_state(dir.path()).unwrap();
    let plan = |reviewer: Option<&str>| {
        let out = compute_plan(
            &[owned("reviewer", &fake, reviewer, Audience::Private)],
            &state,
            &resolver([fake.clone()]),
            &ctx_for(&fs),
        );
        assert_eq!(out.diagnostics, vec![]);
        out.plan
    };
    let given = plan(Some("@bob"));
    let rendered = render_plan(&given, false, "escadre.yaml");
    assert_eq!(
        rendered,
        "\n  ~ reviewer  fake  update  owned by @bob  (private)\n      + owner  @bob\n  - legacy    fake  destroy\n\n  1 to update, 1 to destroy\n"
    );
    let json = serde_json::to_string(&given.changes).unwrap();
    assert!(!json.to_lowercase().contains("ghp_"), "{json}");
    // Dropped from the config, it leaves no `- owner` line.
    let dropped = render_plan(&plan(None), false, "escadre.yaml");
    assert_eq!(dropped, "\n  - legacy  fake  destroy\n\n  1 to destroy\n");
}

#[test]
fn drops_a_secret_looking_owner_read_from_state_on_the_next_save() {
    // DECISIONS 133: an owner `escadre.yaml` would refuse, written into state by hand, is read
    // as missing, so a save for another agent writes the record without it.
    let secret = "@ghp_FAKEfake0123456789FAKEfake0123456789";
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let fake = fake().arc();
    let providers = resolver([fake.clone()]);
    let agents = || {
        [
            owned("legacy", &fake, None, Audience::Shared),
            owned("reviewer", &fake, Some("@alice"), Audience::Shared),
        ]
    };
    let mut edited = applied(&agents()[..1], &fs);
    edited.agents.get_mut("legacy").unwrap().owner = Some(secret.into());
    write_state(dir.path(), &edited).unwrap();
    let path = dir.path().join(".escadre/state.json");
    assert!(std::fs::read_to_string(&path).unwrap().contains(secret));

    let state = read_state(dir.path()).unwrap();
    assert_eq!(state.agents["legacy"].owner, None);
    let out = compute_plan(&agents(), &state, &providers, &ctx_for(&fs));
    assert_eq!(out.diagnostics, vec![]);
    let changed: Vec<_> = out
        .plan
        .changes
        .iter()
        .map(|c| (c.agent.as_str(), c.action))
        .collect();
    assert_eq!(changed, [("reviewer", AgentAction::Create)]);
    let next = apply_plan(
        &out.plan,
        &state,
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    let again = compute_plan(&agents(), &next, &providers, &ctx_for(&fs));
    assert_eq!(again.plan.changes, vec![]);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        r#"{
  "version": 1,
  "agents": {
    "legacy": {
      "provider": "fake",
      "rights": {
        "allow": [],
        "ask": [],
        "deny": []
      },
      "resources": {
        "mem:/legacy/role": {
          "label": "role",
          "hash": "sha256-46f08c4e7e12d7abd8cb88fbb3f5a8d798844ee79f7092d50ed62984e024a467"
        }
      }
    },
    "reviewer": {
      "provider": "fake",
      "owner": "@alice",
      "rights": {
        "allow": [],
        "ask": [],
        "deny": []
      },
      "resources": {
        "mem:/reviewer/role": {
          "label": "role",
          "hash": "sha256-46f08c4e7e12d7abd8cb88fbb3f5a8d798844ee79f7092d50ed62984e024a467"
        }
      }
    }
  }
}
"#
    );
}

#[test]
fn prints_ownership_lines_before_rights_and_listens() {
    // M9 spec §6.1's order for an update: owner, audience, rights, listens.
    let change = AgentChange {
        agent: "reviewer".into(),
        provider: "fake".into(),
        owner: Some("@bob".into()),
        action: AgentAction::Update,
        ownership: vec![
            line('~', OwnershipKey::Owner, "@bob", Some("@alice")),
            line('~', OwnershipKey::Audience, "shared", Some("private")),
        ],
        rights: vec![RightsChange {
            sign: Sign::Plus,
            level: Level::Allow,
            right: "files.write".into(),
        }],
        listens: vec![ListensChange {
            sign: Sign::Plus,
            channel: "support".into(),
            handover: None,
        }],
        ..Default::default()
    };
    let plan = Plan {
        changes: vec![change],
        ..Plan::default()
    };
    assert_eq!(
        render_plan(&plan, false, "escadre.yaml"),
        [
            "",
            "  ~ reviewer  fake  update  owned by @bob",
            "      ~ owner  @bob  (was @alice)",
            "      ~ audience  shared  (was private)",
            "      + allow  files.write",
            "      + listens  support",
            "",
            "  1 to update",
            "",
        ]
        .join("\n")
    );
    assert_eq!(
        serde_json::to_string(&plan.changes).unwrap(),
        concat!(
            r#"[{"agent":"reviewer","provider":"fake","owner":"@bob","audience":"shared","#,
            r#""action":"update","afterCreate":false,"ownership":[{"sign":"~","key":"owner","value":"@bob","was":"@alice"},"#,
            r#"{"sign":"~","key":"audience","value":"shared","was":"private"}],"#,
            r#""rights":[{"sign":"+","level":"allow","right":"files.write"}],"#,
            r#""listens":[{"sign":"+","channel":"support"}],"resources":[]}]"#
        )
    );
}

#[test]
fn shows_private_only_beside_an_owner() {
    // A private record without an owner it may show (one dropped as secret-looking) is
    // destroyed without `(private)`, as `--json` leaves `audience` out without `owner`.
    let fs = MemoryFs::new();
    let fake = fake().arc();
    let state = applied(&[owned("quiet", &fake, None, Audience::Private)], &fs);
    let out = compute_plan(&[], &state, &resolver([fake.clone()]), &ctx_for(&fs));
    assert_eq!(
        render_plan(&out.plan, false, "escadre.yaml"),
        "\n  - quiet  fake  destroy\n\n  1 to destroy\n"
    );
    assert_eq!(
        serde_json::to_string(&out.plan.changes).unwrap(),
        concat!(
            r#"[{"agent":"quiet","provider":"fake","action":"destroy","afterCreate":false,"rights":[],"#,
            r#""resources":[{"id":"mem:/quiet/role","label":"role","action":"delete"}]}]"#
        )
    );
}
