mod common;

use std::sync::Arc;

use common::{
    MemoryFs, by_workspace, ctx_for, fake, fakes, resolved, resolver, spec, spec_in, write_fixture,
};
use escadre_core::{
    AgentAction, AgentState, Outside, ResolvedAgent, ResourceAction, ResourceState, RightsState,
    State, apply_plan, compute_plan, detect_drift, hash_content, read_state,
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
            host: None,
            user: None,
            port: None,
            hash: hash_content("Review.\n"),
            ..Default::default()
        },
    );
    let mut agents = IndexMap::new();
    agents.insert(
        "reviewer".to_string(),
        AgentState {
            provider: "fake".into(),
            target: None,
            rights: RightsState::default(),
            resources,
            retiring: None,
            ..Default::default()
        },
    );
    let expected = State {
        released: Vec::new(),
        version: 1,
        agents,
        imported: indexmap::IndexMap::new(),
    };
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
    assert_eq!(next.agents["reviewer"].retiring, None);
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

/// Each agent's recorded ids in `dir`, in state order.
fn recorded(dir: &std::path::Path) -> Vec<(String, Vec<String>)> {
    read_state(dir)
        .unwrap()
        .agents
        .into_iter()
        .map(|(name, a)| (name, a.resources.into_keys().collect()))
        .collect()
}

#[test]
fn renames_an_agent_without_removing_its_files() {
    let provider = by_workspace();
    let providers = [provider.clone()];
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let at = |name: &str| resolved(spec_in(name, "/ws", "Review.\n"), &provider);
    run(&[at("reviewer")], &providers, &fs, dir.path());
    let (_, seen) = run(&[at("code-reviewer")], &providers, &fs, dir.path());
    assert_eq!(seen, ["code-reviewer:create", "reviewer:destroy"]);
    assert_eq!(
        fs.files().get("mem:/ws/role").map(String::as_str),
        Some("Review.\n")
    );
    assert_eq!(
        recorded(dir.path()),
        [(
            "code-reviewer".to_string(),
            vec!["mem:/ws/role".to_string()]
        )]
    );
}

#[test]
fn hands_a_workspace_to_another_agent() {
    let provider = by_workspace();
    let providers = [provider.clone()];
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let at = |name: &str, ws: &str, role: &str| resolved(spec_in(name, ws, role), &provider);
    run(&[at("a", "/one", "A.\n")], &providers, &fs, dir.path());
    let (_, seen) = run(
        &[at("b", "/one", "B.\n"), at("a", "/two", "A.\n")],
        &providers,
        &fs,
        dir.path(),
    );
    assert_eq!(seen, ["b:create", "a:update"]);
    let files = fs.files();
    assert_eq!(
        (
            files.get("mem:/one/role").map(String::as_str),
            files.get("mem:/two/role").map(String::as_str)
        ),
        (Some("B.\n"), Some("A.\n"))
    );
    assert_eq!(
        recorded(dir.path()),
        [
            ("a".to_string(), vec!["mem:/two/role".to_string()]),
            ("b".to_string(), vec!["mem:/one/role".to_string()]),
        ]
    );
}

#[test]
fn records_a_stale_hash_when_the_content_already_matches() {
    let (fake, fake2) = fakes();
    let providers = [fake.clone(), fake2];
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    run(
        &[resolved(spec("reviewer"), &fake)],
        &providers,
        &fs,
        dir.path(),
    );
    // Edited by hand, then the same edit made in the config.
    fs.set("mem:/reviewer/role", "Edited.\n");
    let mut edited = spec("reviewer");
    edited.role = "Edited.\n".into();
    let before = fs.ops().len();
    let (next, seen) = run(&[resolved(edited, &fake)], &providers, &fs, dir.path());
    assert_eq!(seen, Vec::<String>::new());
    assert_eq!(fs.ops()[before..], [] as [String; 0]);
    let state = read_state(dir.path()).unwrap();
    assert_eq!(
        state.agents["reviewer"].resources["mem:/reviewer/role"].hash,
        hash_content("Edited.\n")
    );
    assert_eq!(next, state);
    let drift = detect_drift(&state, &resolver(providers), &ctx_for(&fs));
    assert_eq!((drift.items, drift.diagnostics), (vec![], vec![]));
}

#[test]
fn records_a_stale_hash_alongside_other_changes() {
    let (fake, fake2) = fakes();
    let providers = [fake.clone(), fake2];
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    run(
        &[resolved(spec("a"), &fake), resolved(spec("b"), &fake)],
        &providers,
        &fs,
        dir.path(),
    );
    fs.set("mem:/a/role", "Edited.\n");
    let mut edited = spec("a");
    edited.role = "Edited.\n".into();
    let mut changed = spec("b");
    changed.role = "New.\n".into();
    let (_, seen) = run(
        &[resolved(edited, &fake), resolved(changed, &fake)],
        &providers,
        &fs,
        dir.path(),
    );
    assert_eq!(seen, ["b:update"]);
    let state = read_state(dir.path()).unwrap();
    let hash = |agent: &str| {
        state.agents[agent].resources[&format!("mem:/{agent}/role")]
            .hash
            .clone()
    };
    assert_eq!(
        (hash("a"), hash("b")),
        (hash_content("Edited.\n"), hash_content("New.\n"))
    );
}
