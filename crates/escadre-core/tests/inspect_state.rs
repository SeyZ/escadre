//! What `inspect` knows from state (M8 spec §3.2, §2.5): whether state records the agent on its
//! provider at this placement, and the provider ids of every resource its records hold there.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::{
    CLOUD, MemoryFs, MemoryHosts, ctx_for, fake, on_target, resolved, resolver, spec, state_for,
    target,
};
use escadre_core::{
    AccountUse, Accounts, AgentState, ApiClient, Connector, HostPool, Placement, PlanOutput,
    ResolvedAgent, ResourceState, RetiringState, State, ThreadSleeper, apply_plan, compute_plan,
    detect_starters, hash_content, inspect_on,
};
use escadre_provider::{Diagnostic, Error, Provider, ProviderContext, Resource, Result, Starter};
use indexmap::IndexMap;

/// What the context `inspect` got says about state, as one `fake/seen` warning.
fn seen(ctx: &ProviderContext) -> Vec<Diagnostic> {
    let text = match &ctx.state {
        Some(state) => format!(
            "managed {}, recorded {:?}",
            state.managed,
            state.recorded.iter().collect::<Vec<_>>()
        ),
        None => "no state".into(),
    };
    vec![Diagnostic::warning("fake/seen", text)]
}

/// `fake` (or `name`), saying what it saw in every `inspect`.
fn seeing(name: &str) -> Arc<dyn Provider> {
    fake()
        .named(name)
        .with_context_inspect(|_, ctx| seen(ctx))
        .arc()
}

/// The `fake/seen` warnings of a plan: host and message.
fn seen_in(out: &PlanOutput) -> Vec<(Option<String>, String)> {
    out.diagnostics
        .iter()
        .filter(|d| d.code == "fake/seen")
        .map(|d| (d.host.clone(), d.message.clone()))
        .collect()
}

/// One `fake/seen` warning from this machine.
fn here(message: &str) -> Vec<(Option<String>, String)> {
    vec![(None, message.to_string())]
}

/// The state of the role `fake` renders, at the located id `id` (on `host`).
fn recorded(id: &str, host: Option<&str>) -> (String, ResourceState) {
    (
        id.to_string(),
        ResourceState {
            label: "role".into(),
            host: host.map(str::to_string),
            hash: hash_content("Review.\n"),
            ..Default::default()
        },
    )
}

#[test]
fn tells_inspect_an_agent_isn_t_managed_until_its_first_apply() {
    let provider = seeing("fake");
    let providers = resolver([provider.clone()]);
    let hosts = MemoryHosts::new(&[]);
    let dir = tempfile::TempDir::new().unwrap();
    let agents = [resolved(spec("reviewer"), &provider)];
    let first = compute_plan(&agents, &State::empty(), &providers, &hosts);
    assert_eq!(seen_in(&first), here("managed false, recorded []"));
    let state = apply_plan(
        &first.plan,
        &State::empty(),
        dir.path(),
        &providers,
        &hosts,
        &mut |_| {},
    )
    .unwrap();
    let second = compute_plan(&agents, &state, &providers, &hosts);
    assert_eq!(
        seen_in(&second),
        here(r#"managed true, recorded ["mem:/reviewer/role"]"#)
    );
}

#[test]
fn tells_inspect_both_records_of_a_switch_and_that_the_new_provider_isn_t_managed_yet() {
    let (old, new) = (seeing("fake"), seeing("fake2"));
    let providers = resolver([old.clone(), new.clone()]);
    let hosts = MemoryHosts::new(&[]);
    let before = state_for(&[resolved(spec("reviewer"), &old)], &hosts.fs);
    let mut moved = spec("reviewer");
    moved.provider = "fake2".into();
    let switched = [resolved(moved, &new)];
    // The switch starts: only `fake` has a record, and it's not `fake2`'s.
    let out = compute_plan(&switched, &before, &providers, &hosts);
    assert_eq!(
        seen_in(&out),
        here(r#"managed false, recorded ["mem:/reviewer/role"]"#)
    );
    // Halfway: `fake2`'s record and the one it's retiring.
    let mut halfway = State::empty();
    halfway.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake2".into(),
            resources: IndexMap::from([recorded("mem2:/reviewer/role", None)]),
            retiring: Some(RetiringState {
                provider: "fake".into(),
                target: None,
                resources: IndexMap::from([recorded("mem:/reviewer/role", None)]),
            }),
            ..Default::default()
        },
    );
    let both = r#"managed true, recorded ["mem2:/reviewer/role", "mem:/reviewer/role"]"#;
    let out = compute_plan(&switched, &halfway, &providers, &hosts);
    assert_eq!(seen_in(&out), here(both));
    // Switching back halfway: `fake` is the retiring record's provider.
    let back = [resolved(spec("reviewer"), &old)];
    let out = compute_plan(&back, &halfway, &providers, &hosts);
    assert_eq!(seen_in(&out), here(both));
}

#[test]
fn tells_inspect_about_this_placement_only_with_ids_as_read_gets_them() {
    let provider = fake()
        .with_render(|a| {
            vec![Resource {
                id: format!("mem:{}/role", a.workspace.clone().unwrap_or_default()),
                label: "role".into(),
                content: a.role.clone(),
                channel: None,
                uploads: Vec::new(),
            }]
        })
        .with_context_inspect(|_, ctx| seen(ctx))
        .arc();
    let providers = resolver([provider.clone()]);
    let hosts = MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    let agent = on_target(
        "reviewer",
        target("ci", &["ci-1.internal", "ci-2.internal"]),
        &provider,
    );
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake".into(),
            target: Some("ci".into()),
            resources: IndexMap::from([
                recorded(
                    "ssh://ci-1.internal/mem:/home/ci-1.internal/agents/reviewer/role",
                    Some("ci-1.internal"),
                ),
                recorded("mem:/before/role", None),
            ]),
            ..Default::default()
        },
    );
    let out = compute_plan(&[agent], &state, &providers, &hosts);
    assert_eq!(
        seen_in(&out),
        [
            (
                Some("ci-1.internal".to_string()),
                r#"managed true, recorded ["mem:/home/ci-1.internal/agents/reviewer/role"]"#
                    .to_string()
            ),
            (
                Some("ci-2.internal".to_string()),
                "managed false, recorded []".to_string()
            ),
        ]
    );
}

fn no_ssh() -> Arc<dyn escadre_core::SshRunner> {
    Arc::new(|_: &[String], _: Option<&str>| unreachable!("no ssh"))
}

/// An account no request ever reaches: its key is never known here.
struct NoClient;

impl Connector for NoClient {
    fn connect(&self, _base_url: &str) -> Result<Box<dyn ApiClient>> {
        Err(Error::Message("no client".into()))
    }
}

#[test]
fn inspects_each_placement_with_what_state_knows_there_for_doctor_and_import() {
    let provider = seeing("fake");
    let fs = MemoryFs::new();
    let reviewer = resolved(spec("reviewer"), &provider);
    let state = state_for(std::slice::from_ref(&reviewer), &fs);
    let none = BTreeMap::new();
    let hosts = ctx_for(&fs);
    let inspect = |state: &State| {
        let found = inspect_on(&reviewer, &Placement::Local, &none, &hosts, state, None);
        found.into_iter().map(|d| d.message).collect::<Vec<_>>()
    };
    assert_eq!(inspect(&State::empty()), ["managed false, recorded []"]);
    assert_eq!(
        inspect(&state),
        [r#"managed true, recorded ["mem:/reviewer/role"]"#]
    );

    // An account: its ids lose their `api://<key variable>/` prefix.
    let cloud = seeing("cloud");
    let mut on_cloud = spec("researcher");
    on_cloud.provider = "cloud".into();
    let researcher = ResolvedAgent {
        spec: on_cloud,
        provider: cloud,
        resources: Vec::new(),
        target: None,
        materialized: Vec::new(),
        owner: None,
        audience: Default::default(),
    };
    let accounts = Accounts::new(
        vec![AccountUse {
            service: CLOUD,
            key_var: "CLOUD_API_KEY".into(),
            target: None,
        }],
        &BTreeMap::new(),
        Arc::new(NoClient),
        Arc::new(ThreadSleeper),
    );
    let pool = HostPool::new(ctx_for(&fs), vec![], no_ssh(), None).with_accounts(accounts);
    let in_account = |var: &str| {
        let (id, mut resource) = recorded(&format!("api://{var}/cloud://agents/researcher"), None);
        resource.account = Some(var.to_string());
        (id, resource)
    };
    let mut state = State::empty();
    state.agents.insert(
        "researcher".into(),
        AgentState {
            provider: "cloud".into(),
            resources: IndexMap::from([
                in_account("CLOUD_API_KEY"),
                in_account("PROD_CLOUD_API_KEY"),
            ]),
            ..Default::default()
        },
    );
    let account = Placement::Account("CLOUD_API_KEY".into());
    assert_eq!(
        inspect_on(&researcher, &account, &none, &pool, &state, None)[0].message,
        r#"managed true, recorded ["cloud://agents/researcher"]"#
    );
}

#[test]
fn checks_init_s_starters_as_agents_nothing_has_applied_yet() {
    let provider = fake()
        .with_starter(Starter {
            workspace: true,
            ..Starter::default()
        })
        .with_context_inspect(|_, ctx| {
            seen(ctx)
                .into_iter()
                .map(|d| Diagnostic::error(d.code, d.message))
                .collect()
        })
        .arc();
    let fs = MemoryFs::new();
    let dir = tempfile::TempDir::new().unwrap();
    let hosts = HostPool::new(ctx_for(&fs), vec![], no_ssh(), None);
    let detected = detect_starters(&resolver([provider]), &hosts, dir.path(), "escadre.yaml");
    let not_ready: Vec<&str> = detected
        .diagnostics
        .iter()
        .filter(|d| d.code == "init/not-ready")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(not_ready, ["left fake out: managed false, recorded []"]);
}
