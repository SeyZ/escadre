mod common;

use std::sync::Arc;

use common::{
    MemoryHosts, in_workspace, on_target, resolved, resolver, spec, target, write_fixture,
};
use escadre_core::{
    AgentAction, AgentChange, AgentState, DriftItem, DriftKind, Plan, ResolvedAgent,
    ResolvedTarget, ResourceAction, ResourceChange, ResourceState, RightsState, State, apply_plan,
    compute_plan, detect_drift, hash_content, parse_host, read_state,
};
use escadre_provider::{Diagnostic, Error, Provider};
use indexmap::IndexMap;

const CI1: &str = "mem:/home/ci-1.internal/agents/reviewer/role";
const CI2: &str = "mem:/home/ci-2.internal/agents/reviewer/role";
const CI3: &str = "mem:/home/ci-3.internal/agents/reviewer/role";

/// Plans `agents` against the state in `dir`, applies it on `hosts`, and returns the changes seen.
fn run(
    agents: &[ResolvedAgent],
    provider: &Arc<dyn Provider>,
    hosts: &MemoryHosts,
    dir: &std::path::Path,
) -> Vec<String> {
    let state = read_state(dir).unwrap();
    let providers = resolver([provider.clone()]);
    let out = compute_plan(agents, &state, &providers, hosts);
    assert_eq!(out.diagnostics, vec![]);
    let mut seen = Vec::new();
    apply_plan(&out.plan, &state, dir, &providers, hosts, &mut |c| {
        seen.push(format!("{}:{:?}", c.agent, c.action).to_lowercase())
    })
    .unwrap();
    seen
}

fn reviewer_on(hosts: &[&str], provider: &Arc<dyn Provider>) -> ResolvedAgent {
    on_target("reviewer", target("ci", hosts), provider)
}

#[test]
fn creates_on_every_host_and_records_hosts_in_state() {
    let (provider, dir) = (in_workspace(), write_fixture(&[]));
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    let seen = run(
        &[reviewer_on(&["ci-1.internal", "ci-2.internal"], &provider)],
        &provider,
        &hosts,
        dir.path(),
    );
    assert_eq!(seen, ["reviewer:create"]);
    assert_eq!(
        hosts.fs.ops(),
        [format!("write {CI1}"), format!("write {CI2}")]
    );
    let state = read_state(dir.path()).unwrap();
    let agent = &state.agents["reviewer"];
    assert_eq!(agent.target.as_deref(), Some("ci"));
    let recorded: Vec<(&str, Option<&str>, &str)> = agent
        .resources
        .iter()
        .map(|(id, r)| (id.as_str(), r.host.as_deref(), r.label.as_str()))
        .collect();
    assert_eq!(
        recorded,
        [
            (
                format!("ssh://ci-1.internal/{CI1}").as_str(),
                Some("ci-1.internal"),
                "role"
            ),
            (
                format!("ssh://ci-2.internal/{CI2}").as_str(),
                Some("ci-2.internal"),
                "role"
            ),
        ]
    );
    assert_eq!(agent.resources[0].hash, hash_content("Review.\n"));
}

#[test]
fn writes_new_hosts_before_removing_old_ones() {
    let (provider, dir) = (in_workspace(), write_fixture(&[]));
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal", "ci-3.internal"]);
    run(
        &[reviewer_on(&["ci-1.internal", "ci-2.internal"], &provider)],
        &provider,
        &hosts,
        dir.path(),
    );
    let before = hosts.fs.ops().len();
    let seen = run(
        &[reviewer_on(&["ci-2.internal", "ci-3.internal"], &provider)],
        &provider,
        &hosts,
        dir.path(),
    );
    assert_eq!(seen, ["reviewer:update"]);
    assert_eq!(
        hosts.fs.ops()[before..],
        [format!("write {CI3}"), format!("remove {CI1}")]
    );
    let state = read_state(dir.path()).unwrap();
    let hosts_in_state: Vec<Option<&str>> = state.agents["reviewer"]
        .resources
        .values()
        .map(|r| r.host.as_deref())
        .collect();
    assert_eq!(
        hosts_in_state,
        [Some("ci-2.internal"), Some("ci-3.internal")]
    );
}

#[test]
fn moves_a_local_agent_onto_a_target_writing_first() {
    let (provider, dir) = (in_workspace(), write_fixture(&[]));
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let mut local = spec("reviewer");
    local.workspace = Some("/w".into());
    run(&[resolved(local, &provider)], &provider, &hosts, dir.path());
    let seen = run(
        &[reviewer_on(&["ci-1.internal"], &provider)],
        &provider,
        &hosts,
        dir.path(),
    );
    assert_eq!(seen, ["reviewer:update"]);
    assert_eq!(
        hosts.fs.ops(),
        [
            "write mem:/w/role".to_string(),
            format!("write {CI1}"),
            "remove mem:/w/role".to_string()
        ]
    );
    let state = read_state(dir.path()).unwrap();
    assert_eq!(state.agents["reviewer"].target.as_deref(), Some("ci"));
}

#[test]
fn destroys_through_the_hosts_in_state() {
    let (provider, dir) = (in_workspace(), write_fixture(&[]));
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    run(
        &[reviewer_on(&["ci-1.internal", "ci-2.internal"], &provider)],
        &provider,
        &hosts,
        dir.path(),
    );
    let seen = run(&[], &provider, &hosts, dir.path());
    assert_eq!(seen, ["reviewer:destroy"]);
    assert!(hosts.fs.files().is_empty());
    assert!(read_state(dir.path()).unwrap().agents.is_empty());
}

#[test]
fn keeps_a_host_failure_as_is_and_names_the_agent() {
    let (provider, dir) = (in_workspace(), write_fixture(&[]));
    let hosts = MemoryHosts::new(&["ci-1.internal"]);
    let create = |host: &str, id: &str| ResourceChange {
        id: format!("ssh://{host}/{id}"),
        host: Some(host.into()),
        label: "role".into(),
        action: ResourceAction::Create,
        outside: None,
        content: Some("Review.\n".into()),
        ..Default::default()
    };
    let plan = Plan {
        changes: vec![AgentChange {
            agent: "reviewer".into(),
            provider: "fake".into(),
            target: Some("ci".into()),
            action: AgentAction::Create,
            after_create: false,
            rights: vec![],
            resources: vec![
                create("ci-1.internal", CI1),
                create("down.internal", "mem:/home/down/role"),
            ],
            next_rights: Some(RightsState::default()),
            replaces: vec![],
            ..Default::default()
        }],
        stale_hashes: vec![],
    };
    let result = apply_plan(
        &plan,
        &State::empty(),
        dir.path(),
        &resolver([provider.clone()]),
        &hosts,
        &mut |_| {},
    );
    assert_eq!(
        result,
        Err(Error::from(
            Diagnostic::error(
                "ssh/unreachable",
                "can't reach down.internal: ssh: connect to host down.internal port 22: Connection refused"
            )
            .with_fix("check that ssh down.internal works without a password prompt")
            .with_host("down.internal")
            .with_agent("reviewer")
        ))
    );
    assert_eq!(hosts.fs.ops(), [format!("write {CI1}")]);
    assert_eq!(
        read_state(dir.path()).unwrap().agents["reviewer"]
            .resources
            .len(),
        2
    );
}

#[test]
fn finds_drift_on_each_host() {
    let (provider, dir) = (in_workspace(), write_fixture(&[]));
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    run(
        &[reviewer_on(&["ci-1.internal", "ci-2.internal"], &provider)],
        &provider,
        &hosts,
        dir.path(),
    );
    hosts.fs.delete(CI1);
    hosts.fs.set(CI2, "edited\n");
    let out = detect_drift(
        &read_state(dir.path()).unwrap(),
        &resolver([provider]),
        &hosts,
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.items,
        [
            DriftItem {
                unset: Vec::new(),
                agent: "reviewer".into(),
                host: Some("ci-1.internal".into()),
                label: "role".into(),
                kind: DriftKind::Deleted,
                account: None
            },
            DriftItem {
                unset: Vec::new(),
                agent: "reviewer".into(),
                host: Some("ci-2.internal".into()),
                label: "role".into(),
                kind: DriftKind::Changed,
                account: None
            },
        ]
    );
}

#[test]
fn reports_an_unreachable_host_once_in_drift() {
    let provider = in_workspace();
    let mut resources = IndexMap::new();
    for path in ["a", "b"] {
        resources.insert(
            format!("ssh://down.internal/mem:/{path}"),
            ResourceState {
                label: path.into(),
                host: Some("down.internal".into()),
                user: None,
                port: None,
                hash: "sha256-x".into(),
                ..Default::default()
            },
        );
    }
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake".into(),
            target: Some("ci".into()),
            rights: RightsState::default(),
            resources,
            retiring: None,
            ..Default::default()
        },
    );
    let out = detect_drift(&state, &resolver([provider]), &MemoryHosts::new(&[]));
    assert_eq!(out.items, vec![]);
    let found: Vec<(&str, Option<&str>, Option<&str>)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.agent.as_deref(), d.host.as_deref()))
        .collect();
    assert_eq!(
        found,
        [("ssh/unreachable", Some("reviewer"), Some("down.internal"))]
    );
}

#[test]
fn keeps_a_file_another_key_takes_over_and_forgets_the_old_record() {
    let (provider, dir) = (in_workspace(), write_fixture(&[]));
    let hosts = MemoryHosts::new(&["ci-1.internal", "deploy@ci-1.internal"]);
    let on = |name: &str, target: &str, host: &str| {
        let target = ResolvedTarget {
            name: target.into(),
            hosts: vec![parse_host(host).unwrap()],
            api_key: None,
        };
        let mut agent = on_target(name, target, &provider);
        agent.spec.workspace = Some("/srv/reviewer".into());
        agent
    };
    run(
        &[on("old", "old", "ci-1.internal")],
        &provider,
        &hosts,
        dir.path(),
    );
    let before = hosts.fs.ops().len();
    let seen = run(
        &[on("reviewer", "ci", "deploy@ci-1.internal")],
        &provider,
        &hosts,
        dir.path(),
    );
    assert_eq!(seen, ["reviewer:create", "old:destroy"]);
    assert_eq!(hosts.fs.ops()[before..], ["write mem:/srv/reviewer/role"]);
    assert_eq!(hosts.fs.files().len(), 1);
    let state = read_state(dir.path()).unwrap();
    let recorded: Vec<(&str, Vec<&String>)> = state
        .agents
        .iter()
        .map(|(name, a)| (name.as_str(), a.resources.keys().collect()))
        .collect();
    assert_eq!(
        recorded,
        [(
            "reviewer",
            vec![&"ssh://deploy@ci-1.internal/mem:/srv/reviewer/role".to_string()]
        )]
    );
}

#[test]
fn never_removes_a_file_the_same_apply_wrote_whatever_the_records_say() {
    let (provider, dir) = (in_workspace(), write_fixture(&[]));
    let hosts = MemoryHosts::new(&["ci-1.internal", "deploy@ci-1.internal"]);
    let old = "ssh://ci-1.internal/mem:/srv/reviewer/role";
    let new = "ssh://deploy@ci-1.internal/mem:/srv/reviewer/role";
    hosts.fs.set("mem:/srv/reviewer/role", "Review.\n");
    // The record says port 2222, but both keys now reach ci-1.internal on 22.
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake".into(),
            target: Some("ci".into()),
            rights: RightsState::default(),
            resources: indexmap::indexmap! {
                old.to_string() => ResourceState {
                    label: "role".into(),
                    host: Some("ci-1.internal".into()),
                    user: None,
                    port: Some(2222),
                    hash: hash_content("Review.\n"),
                    ..Default::default()
                },
            },
            retiring: None,
            ..Default::default()
        },
    );
    // What a plan trusting that port would do: write through the new key, remove through the old.
    let change = |id: &str, host: &str, action, content: Option<&str>| ResourceChange {
        id: id.into(),
        host: Some(host.into()),
        label: "role".into(),
        action,
        outside: None,
        content: content.map(Into::into),
        ..Default::default()
    };
    let plan = Plan {
        changes: vec![AgentChange {
            agent: "reviewer".into(),
            provider: "fake".into(),
            target: Some("ci".into()),
            action: AgentAction::Update,
            after_create: false,
            rights: vec![],
            resources: vec![
                change(
                    new,
                    "deploy@ci-1.internal",
                    ResourceAction::Create,
                    Some("Review.\n"),
                ),
                change(old, "ci-1.internal", ResourceAction::Delete, None),
            ],
            next_rights: Some(RightsState::default()),
            replaces: vec![],
            ..Default::default()
        }],
        stale_hashes: vec![],
    };
    let applied = apply_plan(
        &plan,
        &state,
        dir.path(),
        &resolver([provider.clone()]),
        &hosts,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(hosts.fs.ops(), ["write mem:/srv/reviewer/role"]);
    assert_eq!(hosts.fs.files().len(), 1);
    let ids: Vec<&String> = applied.agents["reviewer"].resources.keys().collect();
    assert_eq!(ids, [new]);
    assert_eq!(read_state(dir.path()).unwrap(), applied);
}
