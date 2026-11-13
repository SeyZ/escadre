mod common;

use common::{MemoryHosts, fake, in_workspace, on_target, resolver, spec, target};
use escadre_core::{
    AgentAction, AgentChange, AgentState, Outside, PlanOutput, ResolvedAgent, ResolvedTarget,
    ResourceAction, ResourceChange, ResourceState, RightsState, State, compute_plan, hash_content,
    parse_host,
};
use escadre_provider::{Diagnostic, Resource};
use indexmap::IndexMap;

/// `ssh://<host>/mem:/home/<host>/agents/<agent>/role`, where `in_workspace` puts the role on a host.
fn remote_id(host: &str, agent: &str) -> String {
    format!("ssh://{host}/mem:/home/{host}/agents/{agent}/role")
}

/// State for `agent` applied to `hosts` (target `target`), with the role file on each host.
fn applied(hosts: &MemoryHosts, agent: &str, target: &str, on: &[&str]) -> State {
    let mut resources = IndexMap::new();
    for host in on {
        hosts.fs.set(
            &format!("mem:/home/{host}/agents/{agent}/role"),
            "Review.\n",
        );
        resources.insert(
            remote_id(host, agent),
            ResourceState {
                label: "role".into(),
                host: Some(host.to_string()),
                user: None,
                port: None,
                hash: hash_content("Review.\n"),
                ..Default::default()
            },
        );
    }
    let mut state = State::empty();
    state.agents.insert(
        agent.into(),
        AgentState {
            provider: "fake".into(),
            target: Some(target.into()),
            rights: RightsState::default(),
            resources,
            retiring: None,
            ..Default::default()
        },
    );
    state
}

fn create(host: &str, agent: &str) -> ResourceChange {
    ResourceChange {
        id: remote_id(host, agent),
        host: Some(host.into()),
        label: "role".into(),
        action: ResourceAction::Create,
        outside: None,
        content: Some("Review.\n".into()),
        ..Default::default()
    }
}

#[test]
fn creates_the_agent_on_every_host_with_tilde_expanded_on_each() {
    let provider = common::fake()
        .with_render(|a| {
            vec![escadre_provider::Resource {
                channel: None,
                id: format!("mem:{}/role", a.workspace.clone().unwrap()),
                label: "role".into(),
                content: a.role.clone(),
                uploads: Vec::new(),
            }]
        })
        .with_inspect(|a| {
            vec![Diagnostic::warning(
                "fake/where",
                a.workspace.clone().unwrap(),
            )]
        })
        .arc();
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    let ci = target("ci", &["ci-1.internal", "ci-2.internal"]);
    let out = compute_plan(
        &[on_target("reviewer", ci, &provider)],
        &State::empty(),
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::warning("fake/where", "/home/ci-1.internal/agents/reviewer")
                .with_agent("reviewer")
                .with_host("ci-1.internal"),
            Diagnostic::warning("fake/where", "/home/ci-2.internal/agents/reviewer")
                .with_agent("reviewer")
                .with_host("ci-2.internal"),
        ]
    );
    let change = &out.plan.changes[0];
    assert_eq!(out.plan.changes.len(), 1);
    assert_eq!(
        (change.action, change.target.as_deref()),
        (AgentAction::Create, Some("ci"))
    );
    assert_eq!(
        change.resources,
        [
            create("ci-1.internal", "reviewer"),
            create("ci-2.internal", "reviewer")
        ]
    );
}

#[test]
fn plans_nothing_when_every_host_matches() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    let state = applied(
        &hosts,
        "reviewer",
        "ci",
        &["ci-1.internal", "ci-2.internal"],
    );
    let ci = target("ci", &["ci-1.internal", "ci-2.internal"]);
    let out = compute_plan(
        &[on_target("reviewer", ci, &provider)],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!((out.plan.changes, out.diagnostics), (vec![], vec![]));
}

#[test]
fn marks_a_resource_edited_on_one_host() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    let state = applied(
        &hosts,
        "reviewer",
        "ci",
        &["ci-1.internal", "ci-2.internal"],
    );
    hosts
        .fs
        .set("mem:/home/ci-2.internal/agents/reviewer/role", "edited\n");
    let ci = target("ci", &["ci-1.internal", "ci-2.internal"]);
    let out = compute_plan(
        &[on_target("reviewer", ci, &provider)],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    let change = &out.plan.changes[0];
    assert_eq!(change.action, AgentAction::Update);
    assert_eq!(
        change.resources,
        [ResourceChange {
            action: ResourceAction::Update,
            outside: Some(Outside::Changed),
            ..create("ci-2.internal", "reviewer")
        }]
    );
}

#[test]
fn moves_the_agent_to_other_hosts() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal", "ci-3.internal"]);
    let state = applied(
        &hosts,
        "reviewer",
        "ci",
        &["ci-1.internal", "ci-2.internal"],
    );
    let ci = target("ci", &["ci-2.internal", "ci-3.internal"]);
    let out = compute_plan(
        &[on_target("reviewer", ci, &provider)],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    let change = &out.plan.changes[0];
    assert_eq!(change.action, AgentAction::Update);
    assert_eq!(
        change.resources,
        [
            create("ci-3.internal", "reviewer"),
            ResourceChange {
                action: ResourceAction::Delete,
                content: None,
                ..create("ci-1.internal", "reviewer")
            },
        ]
    );
}

#[test]
fn moves_a_local_agent_onto_a_target() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let mut local = spec("reviewer");
    local.workspace = Some("/w".into());
    let applied_locally = common::resolved(local, &provider);
    let state = common::state_for(std::slice::from_ref(&applied_locally), &hosts.fs);
    let ci = target("ci", &["ci-1.internal"]);
    let out = compute_plan(
        &[on_target("reviewer", ci, &provider)],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    let change = &out.plan.changes[0];
    assert_eq!(
        (change.action, change.target.as_deref()),
        (AgentAction::Update, Some("ci"))
    );
    assert_eq!(
        change.resources,
        [
            create("ci-1.internal", "reviewer"),
            ResourceChange {
                id: "mem:/w/role".into(),
                host: None,
                label: "role".into(),
                action: ResourceAction::Delete,
                outside: None,
                content: None,
                ..Default::default()
            },
        ]
    );
}

#[test]
fn updates_an_agent_whose_target_was_renamed() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let state = applied(&hosts, "reviewer", "old", &["ci-1.internal"]);
    let out = compute_plan(
        &[on_target(
            "reviewer",
            target("ci", &["ci-1.internal"]),
            &provider,
        )],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    let change = &out.plan.changes[0];
    assert_eq!(
        (change.action, change.target.as_deref()),
        (AgentAction::Update, Some("ci"))
    );
    assert!(change.resources.is_empty() && change.rights.is_empty());
}

#[test]
fn refuses_two_agents_writing_the_same_file_on_a_host() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    let ci = target("ci", &["ci-1.internal", "ci-2.internal"]);
    let shared = |name: &str| {
        let mut agent = on_target(name, ci.clone(), &provider);
        agent.spec.workspace = Some("~/agents/shared".into());
        agent
    };
    let out = compute_plan(
        &[shared("reviewer"), shared("triager")],
        &State::empty(),
        &resolver([provider.clone()]),
        &hosts,
    );
    let duplicate = |host: &str| {
        Diagnostic::error(
            "resource/duplicate",
            format!("reviewer and triager both write {host}:role"),
        )
        .with_fix("give each agent its own workspace")
    };
    assert_eq!(
        out.diagnostics,
        [duplicate("ci-1.internal"), duplicate("ci-2.internal")]
    );
    let planned: Vec<&str> = out.plan.changes.iter().map(|c| c.agent.as_str()).collect();
    assert_eq!(planned, ["reviewer"]);
}

#[test]
fn refuses_to_take_over_a_file_on_a_host() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    hosts
        .fs
        .set("mem:/home/ci-1.internal/agents/reviewer/role", "mine\n");
    let out = compute_plan(
        &[on_target(
            "reviewer",
            target("ci", &["ci-1.internal"]),
            &provider,
        )],
        &State::empty(),
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!(
        out.diagnostics,
        [Diagnostic::error(
            "resource/unmanaged",
            "ci-1.internal:role already exists and isn't managed by Escadre"
        )
        .with_fix("remove it, or point reviewer at an empty workspace")
        .with_agent("reviewer")
        .with_path(vec!["agents".into(), "reviewer".into()])]
    );
    assert!(out.plan.changes.is_empty());
}

#[test]
fn reports_an_unreachable_host_once() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let ci = target("ci", &["ci-1.internal", "down.internal"]);
    let agents: Vec<ResolvedAgent> = ["reviewer", "triager"]
        .into_iter()
        .map(|name| on_target(name, ci.clone(), &provider))
        .collect();
    let out = compute_plan(
        &agents,
        &State::empty(),
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!(
        out.diagnostics,
        [Diagnostic::error(
            "ssh/unreachable",
            "can't reach down.internal: ssh: connect to host down.internal port 22: Connection refused"
        )
        .with_fix("check that ssh down.internal works without a password prompt")
        .with_agent("reviewer")
        .with_host("down.internal")]
    );
    assert!(out.plan.changes.is_empty());
}

#[test]
fn destroys_what_state_recorded_on_each_host() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    let state = applied(
        &hosts,
        "reviewer",
        "ci",
        &["ci-1.internal", "ci-2.internal"],
    );
    let out = compute_plan(&[], &state, &resolver([provider.clone()]), &hosts);
    let change = &out.plan.changes[0];
    assert_eq!(
        (change.action, change.target.as_deref()),
        (AgentAction::Destroy, Some("ci"))
    );
    let deleted: Vec<(&str, Option<&str>)> = change
        .resources
        .iter()
        .map(|r| (r.id.as_str(), r.host.as_deref()))
        .collect();
    assert_eq!(
        deleted,
        [
            (
                remote_id("ci-1.internal", "reviewer").as_str(),
                Some("ci-1.internal")
            ),
            (
                remote_id("ci-2.internal", "reviewer").as_str(),
                Some("ci-2.internal")
            ),
        ]
    );
}

#[test]
fn renames_a_remote_agent_in_place() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let state = applied(&hosts, "reviewer", "ci", &["ci-1.internal"]);
    let ci = target("ci", &["ci-1.internal"]);
    let mut critic_agent = on_target("critic", ci, &provider);
    critic_agent.spec.workspace = Some("~/agents/reviewer".into());
    let out = compute_plan(
        &[critic_agent],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(out.plan.changes.len(), 2);
    let create = &out.plan.changes[0];
    assert_eq!(
        (create.agent.as_str(), create.action),
        ("critic", AgentAction::Create)
    );
    assert_eq!(create.resources.len(), 1);
    assert_eq!(create.resources[0].action, ResourceAction::Create);
    let destroy = &out.plan.changes[1];
    assert_eq!(
        (destroy.agent.as_str(), destroy.action),
        ("reviewer", AgentAction::Destroy)
    );
    assert!(destroy.resources.is_empty());
}

#[test]
fn never_deletes_what_another_remote_agent_takes_over() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    let state = applied(&hosts, "a", "ci1", &["ci-1.internal"]);
    let ci1 = target("ci1", &["ci-1.internal"]);
    let ci2 = target("ci2", &["ci-2.internal"]);
    let mut b_agent = on_target("b", ci1.clone(), &provider);
    b_agent.spec.workspace = Some("~/agents/a".into());
    let out = compute_plan(
        &[on_target("a", ci2, &provider), b_agent],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!(out.diagnostics, vec![]);
    let a_change = &out.plan.changes[0];
    assert_eq!(a_change.agent, "a");
    let creates: Vec<&str> = a_change
        .resources
        .iter()
        .filter(|r| r.action == ResourceAction::Create)
        .map(|r| r.host.as_deref().unwrap())
        .collect();
    let deletes: Vec<&str> = a_change
        .resources
        .iter()
        .filter(|r| r.action == ResourceAction::Delete)
        .map(|r| r.host.as_deref().unwrap())
        .collect();
    assert_eq!(creates, ["ci-2.internal"]);
    assert!(deletes.is_empty());
    let b_change = &out.plan.changes[1];
    assert_eq!(b_change.agent, "b");
    assert_eq!(b_change.resources[0].action, ResourceAction::Create);
}

#[test]
fn plans_no_change_for_a_stale_hash_on_a_host_but_records_it() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let state = applied(&hosts, "reviewer", "ci", &["ci-1.internal"]);
    hosts
        .fs
        .set("mem:/home/ci-1.internal/agents/reviewer/role", "Edited.\n");
    let mut edited = spec("reviewer");
    edited.workspace = Some("~/agents/reviewer".into());
    edited.role = "Edited.\n".into();
    let ci = target("ci", &["ci-1.internal"]);
    let mut edited_agent = on_target("reviewer", ci, &provider);
    edited_agent.spec = edited;
    let out = compute_plan(
        &[edited_agent],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(out.plan.stale_hashes.len(), 1);
    assert_eq!(out.plan.stale_hashes[0].agent, "reviewer");
    assert_eq!(
        out.plan.stale_hashes[0].id,
        "ssh://ci-1.internal/mem:/home/ci-1.internal/agents/reviewer/role"
    );
}

#[test]
fn refuses_a_newcomer_taking_over_a_kept_agents_file_on_a_host() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let state = applied(&hosts, "a", "ci", &["ci-1.internal"]);
    let ci = target("ci", &["ci-1.internal"]);
    let mut b_agent = on_target("b", ci.clone(), &provider);
    b_agent.spec.workspace = Some("~/agents/a".into());
    let out = compute_plan(
        &[b_agent, on_target("a", ci, &provider)],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!(
        out.diagnostics,
        [Diagnostic::error(
            "resource/duplicate",
            "b and a both write ci-1.internal:role"
        )
        .with_fix("give each agent its own workspace")]
    );
    assert!(out.plan.changes.is_empty());
}

#[test]
fn refuses_a_second_agent_on_a_deployed_workspace_on_a_host() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let state = applied(&hosts, "a", "ci", &["ci-1.internal"]);
    let ci = target("ci", &["ci-1.internal"]);
    let mut b_agent = on_target("b", ci.clone(), &provider);
    b_agent.spec.workspace = Some("~/agents/a".into());
    let out = compute_plan(
        &[on_target("a", ci, &provider), b_agent],
        &state,
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!(
        out.diagnostics,
        [Diagnostic::error(
            "resource/duplicate",
            "a and b both write ci-1.internal:role"
        )
        .with_fix("give each agent its own workspace")]
    );
}

#[test]
fn takes_over_a_file_another_key_for_the_same_machine_recorded() {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&["ci-1.internal", "deploy@ci-1.internal"]);
    let old = "ssh://ci-1.internal/mem:/srv/reviewer/role";
    hosts.fs.set("mem:/srv/reviewer/role", "Review.\n");
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake".into(),
            target: Some("ci".into()),
            rights: RightsState::default(),
            resources: indexmap::indexmap! {
                old.into() => ResourceState {
                    label: "role".into(),
                    host: Some("ci-1.internal".into()),
                    user: None,
                    port: None,
                    hash: hash_content("Review.\n"),
                    ..Default::default()
                },
            },
            retiring: None,
            ..Default::default()
        },
    );
    let ci = ResolvedTarget {
        name: "ci".into(),
        hosts: vec![parse_host("deploy@ci-1.internal").unwrap()],
        api_key: None,
    };
    let mut reviewer = on_target("reviewer", ci, &provider);
    reviewer.spec.workspace = Some("/srv/reviewer".into());
    let out = compute_plan(&[reviewer], &state, &resolver([provider.clone()]), &hosts);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.plan.changes,
        [AgentChange {
            agent: "reviewer".into(),
            provider: "fake".into(),
            target: Some("ci".into()),
            action: AgentAction::Update,
            after_create: false,
            rights: vec![],
            resources: vec![ResourceChange {
                id: "ssh://deploy@ci-1.internal/mem:/srv/reviewer/role".into(),
                host: Some("deploy@ci-1.internal".into()),
                label: "role".into(),
                action: ResourceAction::Create,
                outside: None,
                content: Some("Review.\n".into()),
                ..Default::default()
            }],
            next_rights: Some(RightsState::default()),
            replaces: vec![old.into()],
            ..Default::default()
        }]
    );
}

#[test]
fn refuses_to_delete_ids_the_provider_doesnt_manage_on_a_host() {
    use std::sync::Arc;
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let home = "/home/ci-1.internal";
    let workspace = format!("{home}/ws");
    let claude_md = format!("ssh://ci-1.internal/file:{workspace}/CLAUDE.md");
    let foreign = format!("ssh://ci-1.internal/file:{home}/unrelated.txt");

    // Set up state with one valid and one foreign id
    let mut state = State::empty();
    state.agents.insert(
        "old".into(),
        AgentState {
            provider: "claude-code".into(),
            target: Some("ci".into()),
            rights: RightsState::default(),
            resources: indexmap::indexmap! {
                claude_md.clone() => ResourceState {
                    label: "CLAUDE.md".into(),
                    host: Some("ci-1.internal".into()),
                    user: None,
                    port: None,
                    hash: hash_content("role\n"),
                    ..Default::default()
                },
                foreign.clone() => ResourceState {
                    label: "unrelated.txt".into(),
                    host: Some("ci-1.internal".into()),
                    user: None,
                    port: None,
                    hash: hash_content("content\n"),
                    ..Default::default()
                },
            },
            retiring: None,
            ..Default::default()
        },
    );

    // Write the managed file
    hosts
        .fs
        .set(&format!("file:{workspace}/CLAUDE.md"), "role\n");
    hosts
        .fs
        .set(&format!("file:{home}/unrelated.txt"), "content\n");

    // Config has no agents (destroy)
    let claude_code: Arc<dyn escadre_provider::Provider> =
        Arc::new(escadre_claude_code::ClaudeCode);
    let out = compute_plan(&[], &state, &resolver([claude_code]), &hosts);

    // Should report error with agent and host
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(out.diagnostics.len(), 1);
    assert_eq!(out.diagnostics[0].code, "provider/failed");
    assert_eq!(out.diagnostics[0].agent, Some("old".into()));
    assert_eq!(out.diagnostics[0].host, Some("ci-1.internal".into()));
    assert!(
        out.diagnostics[0]
            .message
            .contains("claude-code doesn't manage")
    );

    // No fs operations
    assert_eq!(hosts.fs.ops(), Vec::<String>::new());
}

/// Plans `reviewer` in `/srv/reviewer` on the single host `entry` of target `ci`, whose hosts
/// default to `port`, against state that recorded its role there through the key `recorded`,
/// reached on `recorded_port` (`None`, as in state written before ports were recorded). The
/// agent was recorded on another target, `old`, that the config no longer has. With `on_disk`,
/// the role file already exists.
fn replan(
    recorded: &str,
    recorded_port: Option<u16>,
    entry: &str,
    port: Option<u16>,
    on_disk: bool,
) -> PlanOutput {
    let provider = in_workspace();
    let hosts = MemoryHosts::new(&[recorded, entry]);
    if on_disk {
        hosts.fs.set("mem:/srv/reviewer/role", "Review.\n");
    }
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake".into(),
            target: Some("old".into()),
            rights: RightsState::default(),
            resources: indexmap::indexmap! {
                format!("ssh://{recorded}/mem:/srv/reviewer/role") => ResourceState {
                    label: "role".into(),
                    host: Some(recorded.into()),
                    user: None,
                    port: recorded_port,
                    hash: hash_content("Review.\n"),
                    ..Default::default()
                },
            },
            retiring: None,
            ..Default::default()
        },
    );
    let ci = ResolvedTarget {
        name: "ci".into(),
        hosts: vec![parse_host(entry).unwrap().with_defaults(None, port, None)],
        api_key: None,
    };
    let mut reviewer = on_target("reviewer", ci, &provider);
    reviewer.spec.workspace = Some("/srv/reviewer".into());
    compute_plan(&[reviewer], &state, &resolver([provider.clone()]), &hosts)
}

/// The (action, located id) of every resource change, and the records the change replaces.
fn moves(out: &PlanOutput) -> (Vec<(ResourceAction, &str)>, Vec<&str>) {
    let change = &out.plan.changes[0];
    let resources = change
        .resources
        .iter()
        .map(|r| (r.action, r.id.as_str()))
        .collect();
    (
        resources,
        change.replaces.iter().map(String::as_str).collect(),
    )
}

#[test]
fn tells_machines_apart_by_bare_host_and_recorded_port() {
    let gateway = |port: u16| format!("ssh://gateway.internal:{port}/mem:/srv/reviewer/role");
    let (g2201, g2202) = ("gateway.internal:2201", "gateway.internal:2202");

    // Another port is another machine: its old copy goes, and the new path must be free.
    let out = replan(g2201, Some(2201), g2202, None, false);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        moves(&out),
        (
            vec![
                (ResourceAction::Create, gateway(2202).as_str()),
                (ResourceAction::Delete, gateway(2201).as_str()),
            ],
            vec![]
        )
    );
    let out = replan(g2201, Some(2201), g2202, None, true);
    assert_eq!(
        out.diagnostics,
        [Diagnostic::error(
            "resource/unmanaged",
            "gateway.internal:2202:role already exists and isn't managed by Escadre"
        )
        .with_fix("remove it, or point reviewer at an empty workspace")
        .with_agent("reviewer")
        .with_path(vec!["agents".into(), "reviewer".into()])]
    );

    // A record's port is the one it was reached on, else its key's, else 22, whatever targets
    // the config has now: the same machine, so the file stays.
    let old = "ssh://ci-1.internal/mem:/srv/reviewer/role";
    for (recorded_port, entry, port) in [
        (None, "ci-1.internal:22", None),
        (Some(2222), "deploy@ci-1.internal", Some(2222)),
    ] {
        let out = replan("ci-1.internal", recorded_port, entry, port, true);
        assert_eq!(out.diagnostics, vec![], "{entry}");
        let new = format!("ssh://{entry}/mem:/srv/reviewer/role");
        assert_eq!(
            moves(&out),
            (vec![(ResourceAction::Create, new.as_str())], vec![old]),
            "{entry}"
        );
    }
    // Without a recorded port, the key's own (none) gives 22: not the target's 2222.
    let out = replan(
        "ci-1.internal",
        None,
        "deploy@ci-1.internal",
        Some(2222),
        false,
    );
    let (actions, replaces) = moves(&out);
    assert_eq!(
        actions.iter().map(|(a, _)| *a).collect::<Vec<_>>(),
        [ResourceAction::Create, ResourceAction::Delete]
    );
    assert!(replaces.is_empty());
}

#[test]
fn renders_each_host_for_its_own_home_and_environment() {
    let provider = fake()
        .reading(&["FAKE_DIR"])
        .with_host_render(|a, host| {
            let dir = host.env.get("FAKE_DIR").unwrap_or(&host.home);
            vec![Resource {
                channel: None,
                id: format!("mem:{dir}/{}", a.name),
                label: "role".into(),
                content: a.role.clone(),
                uploads: Vec::new(),
            }]
        })
        .arc();
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]).with_env(
        "ci-2.internal",
        "FAKE_DIR",
        "/opt/fake",
    );
    let agent = on_target(
        "reviewer",
        target("ci", &["ci-1.internal", "ci-2.internal"]),
        &provider,
    );
    let out = compute_plan(
        &[agent],
        &State::empty(),
        &resolver([provider.clone()]),
        &hosts,
    );
    assert_eq!(out.diagnostics, vec![]);
    let ids: Vec<&str> = out.plan.changes[0]
        .resources
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(
        ids,
        [
            "ssh://ci-1.internal/mem:/home/ci-1.internal/reviewer",
            "ssh://ci-2.internal/mem:/opt/fake/reviewer"
        ]
    );
}
