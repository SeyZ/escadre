mod common;

use std::sync::Arc;

use common::{MemoryFs, ctx_for, fake, fakes, resolved, resolver, spec, write_fixture};
use escadre_core::{
    AgentAction, AgentState, Outside, ResolvedAgent, ResourceAction, ResourceState, RightsState,
    State, apply_plan, compute_plan, hash_content, read_state,
};
use escadre_provider::{Diagnostic, Error, Provider};
use indexmap::IndexMap;

/// Plans `agents` against the state in `dir`, applies it, and returns the final state and the
/// changes seen, as `agent:action`.
fn run(
    agents: &[ResolvedAgent],
    providers: &[Arc<dyn Provider>],
    fs: &MemoryFs,
    dir: &std::path::Path,
) -> (State, Vec<String>) {
    let state = read_state(dir).unwrap();
    let providers = resolver(providers.iter().cloned());
    let out = compute_plan(agents, &state, &providers, &ctx_for(fs));
    assert_eq!(out.diagnostics, vec![]);
    let mut seen = Vec::new();
    let next = apply_plan(&out.plan, &state, dir, &providers, &ctx_for(fs), &mut |c| {
        seen.push(format!("{}:{:?}", c.agent, c.action).to_lowercase())
    })
    .unwrap();
    (next, seen)
}

#[test]
fn creates_resources_and_records_them_in_state() {
    let (fake, fake2) = fakes();
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let (next, seen) = run(
        &[resolved(spec("reviewer"), &fake)],
        &[fake, fake2],
        &fs,
        dir.path(),
    );
    assert_eq!(
        fs.files().get("mem:/reviewer/role").map(String::as_str),
        Some("Review.\n")
    );
    assert_eq!(seen, ["reviewer:create"]);
    let mut resources = IndexMap::new();
    resources.insert(
        "mem:/reviewer/role".to_string(),
        ResourceState {
            label: "role".into(),
            hash: hash_content("Review.\n"),
        },
    );
    let mut agents = IndexMap::new();
    agents.insert(
        "reviewer".to_string(),
        AgentState {
            provider: "fake".into(),
            rights: RightsState::default(),
            resources,
        },
    );
    let expected = State { version: 1, agents };
    assert_eq!(read_state(dir.path()), Ok(expected.clone()));
    assert_eq!(next, expected);
}

#[test]
fn updates_then_destroys() {
    let (fake, fake2) = fakes();
    let providers = [fake.clone(), fake2];
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    run(
        &[resolved(spec("reviewer"), &fake)],
        &providers,
        &fs,
        dir.path(),
    );
    let mut changed = spec("reviewer");
    changed.role = "New.\n".into();
    let (_, seen) = run(&[resolved(changed, &fake)], &providers, &fs, dir.path());
    assert_eq!(seen, ["reviewer:update"]);
    assert_eq!(
        fs.files().get("mem:/reviewer/role").map(String::as_str),
        Some("New.\n")
    );
    let (_, seen) = run(&[], &providers, &fs, dir.path());
    assert_eq!(seen, ["reviewer:destroy"]);
    assert!(fs.files().is_empty());
    assert!(read_state(dir.path()).unwrap().agents.is_empty());
}

#[test]
fn removes_deleted_resources_and_forgets_them() {
    let (fake, fake2) = fakes();
    let providers = [fake.clone(), fake2];
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let mut with_skill = spec("reviewer");
    with_skill.skills = vec![escadre_provider::SkillSpec {
        name: "x".into(),
        files: vec![],
    }];
    run(&[resolved(with_skill, &fake)], &providers, &fs, dir.path());
    run(
        &[resolved(spec("reviewer"), &fake)],
        &providers,
        &fs,
        dir.path(),
    );
    assert_eq!(
        fs.files().keys().collect::<Vec<_>>(),
        ["mem:/reviewer/role"]
    );
    let state = read_state(dir.path()).unwrap();
    assert_eq!(
        state.agents["reviewer"]
            .resources
            .keys()
            .collect::<Vec<_>>(),
        ["mem:/reviewer/role"]
    );
}

#[test]
fn writes_the_new_provider_before_removing_the_old_one() {
    let (fake, fake2) = fakes();
    let providers = [fake.clone(), fake2.clone()];
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    run(
        &[resolved(spec("reviewer"), &fake)],
        &providers,
        &fs,
        dir.path(),
    );
    let before = fs.ops().len();
    let mut switched = spec("reviewer");
    switched.provider = "fake2".into();
    let (next, seen) = run(&[resolved(switched, &fake2)], &providers, &fs, dir.path());
    assert_eq!(
        fs.ops()[before..],
        ["write mem2:/reviewer/role", "remove mem:/reviewer/role"]
    );
    assert_eq!(seen, ["reviewer:create", "reviewer:destroy"]);
    assert_eq!(next.agents["reviewer"].provider, "fake2");
    assert_eq!(
        read_state(dir.path()).unwrap().agents["reviewer"]
            .resources
            .keys()
            .collect::<Vec<_>>(),
        ["mem2:/reviewer/role"]
    );
}

#[test]
fn recovers_after_a_failed_write() {
    let failing = fake().failing_writes_for("b").arc();
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let agents = [resolved(spec("a"), &failing), resolved(spec("b"), &failing)];
    let providers = resolver([failing.clone()]);
    let out = compute_plan(&agents, &State::empty(), &providers, &ctx_for(&fs));
    let result = apply_plan(
        &out.plan,
        &State::empty(),
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    );
    assert_eq!(
        result,
        Err(Error::from(
            Diagnostic::error("apply/failed", "disk full").with_agent("b")
        ))
    );

    let after = read_state(dir.path()).unwrap();
    assert_eq!(after.agents.keys().collect::<Vec<_>>(), ["a", "b"]);
    let healthy = fake().arc();
    let retry = compute_plan(
        &[resolved(spec("a"), &healthy), resolved(spec("b"), &healthy)],
        &after,
        &resolver([healthy.clone()]),
        &ctx_for(&fs),
    );
    assert_eq!(retry.diagnostics, vec![]);
    assert_eq!(retry.plan.changes.len(), 1);
    let change = &retry.plan.changes[0];
    assert_eq!(
        (change.agent.as_str(), change.action),
        ("b", AgentAction::Update)
    );
    assert_eq!(
        (change.resources[0].action, change.resources[0].outside),
        (ResourceAction::Update, Some(Outside::Deleted))
    );
}
