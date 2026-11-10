mod common;

use common::{MemoryHosts, in_workspace, on_target, resolver, spec, target};
use escadre_core::{
    AgentAction, AgentState, Outside, ResolvedAgent, ResourceAction, ResourceChange, ResourceState,
    RightsState, State, compute_plan, hash_content,
};
use escadre_provider::Diagnostic;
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
                hash: hash_content("Review.\n"),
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
    }
}

#[test]
fn creates_the_agent_on_every_host_with_tilde_expanded_on_each() {
    let provider = common::fake()
        .with_render(|a| {
            vec![escadre_provider::Resource {
                id: format!("mem:{}/role", a.workspace.clone().unwrap()),
                label: "role".into(),
                content: a.role.clone(),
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
