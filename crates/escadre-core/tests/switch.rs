//! Provider switches that stop halfway: the old record waits under `retiring` until its
//! `destroy (after create)` has run, so no later plan loses it or calls its files unmanaged.

mod common;

use std::path::Path;
use std::sync::Arc;

use common::{
    FakeProvider, MemoryFs, MemoryHosts, ctx_for, fake, fakes, on_target, resolved, resolver, spec,
    spec_in, state_for, write_fixture,
};
use escadre_core::{
    AgentAction, AgentChange, AgentState, Host, Hosts, Plan, ResolvedAgent, ResolvedTarget,
    ResourceAction, ResourceChange, ResourceState, RetiringState, RightsState, State, apply_plan,
    compute_plan, hash_content, parse_host, read_state, write_state,
};
use escadre_provider::{Diagnostic, Error, Provider, ProviderContext, Resource};

type Line = (String, String, AgentAction, bool, Vec<String>);

/// Each change as (agent, provider, action, after create, deleted or written ids).
fn lines(plan: &Plan) -> Vec<Line> {
    plan.changes
        .iter()
        .map(|c| {
            (
                c.agent.clone(),
                c.provider.clone(),
                c.action,
                c.after_create,
                c.resources.iter().map(|r| r.id.clone()).collect(),
            )
        })
        .collect()
}

fn line(agent: &str, provider: &str, action: AgentAction, after: bool, ids: &[&str]) -> Line {
    (
        agent.into(),
        provider.into(),
        action,
        after,
        ids.iter().map(|id| id.to_string()).collect(),
    )
}

/// `reviewer` on `provider`.
fn on(provider: &Arc<dyn Provider>) -> ResolvedAgent {
    let mut agent = spec("reviewer");
    agent.provider = provider.name().into();
    resolved(agent, provider)
}

/// `to`'s agent halfway through its switch from `from`: both files on disk, `from`'s record
/// under `retiring`.
fn halfway(from: ResolvedAgent, to: ResolvedAgent, fs: &MemoryFs) -> State {
    let name = to.spec.name.clone();
    let mut state = state_for(&[to], fs);
    let old = state_for(&[from], fs).agents[&name].clone();
    state.agents[&name].retiring = Some(RetiringState {
        provider: old.provider,
        target: old.target,
        resources: old.resources,
    });
    state
}

/// `reviewer` halfway from `fake` to `fake2`: both files on disk, the `fake` record under `retiring`.
fn mid_switch(fs: &MemoryFs) -> State {
    let (fake, fake2) = fakes();
    halfway(on(&fake), on(&fake2), fs)
}

#[test]
fn records_a_pending_switch_under_retiring() {
    let dir = write_fixture(&[]);
    write_state(dir.path(), &mid_switch(&MemoryFs::new())).unwrap();
    let hash = hash_content("Review.\n");
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap(),
        format!(
            r#"{{
  "version": 1,
  "agents": {{
    "reviewer": {{
      "provider": "fake2",
      "rights": {{
        "allow": [],
        "ask": [],
        "deny": []
      }},
      "resources": {{
        "mem2:/reviewer/role": {{
          "label": "role",
          "hash": "{hash}"
        }}
      }},
      "retiring": {{
        "provider": "fake",
        "resources": {{
          "mem:/reviewer/role": {{
            "label": "role",
            "hash": "{hash}"
          }}
        }}
      }}
    }}
  }}
}}
"#
        )
    );
    assert_eq!(read_state(dir.path()), Ok(mid_switch(&MemoryFs::new())));
}

#[test]
fn resumes_an_interrupted_switch() {
    let (fake, fake2) = fakes();
    let fs = MemoryFs::new();
    let state = mid_switch(&fs);
    let out = compute_plan(
        &[on(&fake2)],
        &state,
        &resolver([fake, fake2]),
        &ctx_for(&fs),
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        lines(&out.plan),
        [line(
            "reviewer",
            "fake",
            AgentAction::Destroy,
            true,
            &["mem:/reviewer/role"]
        )]
    );
}

#[test]
fn swaps_the_records_when_you_switch_back_halfway() {
    let (fake, fake2) = fakes();
    let fs = MemoryFs::new();
    let state = mid_switch(&fs);
    let providers = resolver([fake.clone(), fake2]);
    let out = compute_plan(&[on(&fake)], &state, &providers, &ctx_for(&fs));
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        lines(&out.plan),
        [
            line("reviewer", "fake", AgentAction::Update, false, &[]),
            line(
                "reviewer",
                "fake2",
                AgentAction::Destroy,
                true,
                &["mem2:/reviewer/role"]
            ),
        ]
    );
    let dir = write_fixture(&[]);
    let next = apply_plan(
        &out.plan,
        &state,
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    let reviewer = &next.agents["reviewer"];
    assert_eq!(
        (reviewer.provider.as_str(), &reviewer.retiring),
        ("fake", &None)
    );
    assert_eq!(
        reviewer.resources.keys().collect::<Vec<_>>(),
        ["mem:/reviewer/role"]
    );
    assert_eq!(
        fs.files().keys().collect::<Vec<_>>(),
        ["mem:/reviewer/role"]
    );
}

#[test]
fn refuses_a_third_provider_during_a_switch() {
    let (fake, fake2) = fakes();
    let fake3 = common::fake().named("fake3").arc();
    let fs = MemoryFs::new();
    let out = compute_plan(
        &[on(&fake3)],
        &mid_switch(&fs),
        &resolver([fake, fake2, fake3.clone()]),
        &ctx_for(&fs),
    );
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "state/switch-in-progress",
                "reviewer is still switching from fake to fake2"
            )
            .with_fix("set provider: fake2 (or fake) and apply to finish that switch first")
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into(), "provider".into()])
        ]
    );
}

#[test]
fn destroys_both_records_of_a_pending_switch() {
    let (fake, fake2) = fakes();
    let fs = MemoryFs::new();
    let state = mid_switch(&fs);
    let providers = resolver([fake, fake2]);
    let out = compute_plan(&[], &state, &providers, &ctx_for(&fs));
    assert_eq!(
        lines(&out.plan),
        [
            line(
                "reviewer",
                "fake",
                AgentAction::Destroy,
                false,
                &["mem:/reviewer/role"]
            ),
            line(
                "reviewer",
                "fake2",
                AgentAction::Destroy,
                false,
                &["mem2:/reviewer/role"]
            ),
        ]
    );
    let dir = write_fixture(&[]);
    let next = apply_plan(
        &out.plan,
        &state,
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(next, State::empty());
    assert!(fs.files().is_empty());
}

#[test]
fn tells_you_to_drop_only_the_retiring_record_when_its_provider_is_gone() {
    let (fake, fake2) = fakes();
    let fs = MemoryFs::new();
    let state = mid_switch(&fs);
    let without_fake = resolver([fake2.clone()]);
    let gone = |fix: &str| {
        vec![
            Diagnostic::error(
                "provider/unavailable",
                "provider \"fake\" isn't available for reviewer",
            )
            .with_fix(fix)
            .with_agent("reviewer"),
        ]
    };
    let retiring = gone(
        "install escadre-provider-fake, or remove the retiring entry of reviewer from .escadre/state.json",
    );
    // Resuming the switch, then destroying the agent.
    for agents in [vec![on(&fake2)], vec![]] {
        let out = compute_plan(&agents, &state, &without_fake, &ctx_for(&fs));
        assert_eq!(out.diagnostics, retiring);
    }

    // A switch that hasn't started has no retiring record yet: M1's fix.
    let fs = MemoryFs::new();
    let state = state_for(&[on(&fake)], &fs);
    let out = compute_plan(&[on(&fake2)], &state, &without_fake, &ctx_for(&fs));
    assert_eq!(
        out.diagnostics,
        gone("install escadre-provider-fake, or remove reviewer from .escadre/state.json")
    );
}

#[test]
fn keeps_the_old_record_when_a_later_agent_fails() {
    let failing = fake().failing_writes_for("triager").arc();
    let (_, fake2) = fakes();
    let providers = resolver([failing.clone(), fake2.clone()]);
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let first = compute_plan(&[on(&failing)], &State::empty(), &providers, &ctx_for(&fs));
    let state = apply_plan(
        &first.plan,
        &State::empty(),
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();

    let agents = [on(&fake2), resolved(spec("triager"), &failing)];
    let out = compute_plan(&agents, &state, &providers, &ctx_for(&fs));
    let failed = apply_plan(
        &out.plan,
        &state,
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    );
    assert_eq!(
        failed,
        Err(Error::from(
            Diagnostic::error("apply/failed", "disk full").with_agent("triager")
        ))
    );
    let after = read_state(dir.path()).unwrap();
    let retiring = after.agents["reviewer"].retiring.as_ref().unwrap();
    assert_eq!(retiring.provider, "fake");
    assert_eq!(
        retiring.resources.keys().collect::<Vec<_>>(),
        ["mem:/reviewer/role"]
    );

    let healthy = fake().arc();
    let providers = resolver([healthy.clone(), fake2.clone()]);
    let agents = [on(&fake2), resolved(spec("triager"), &healthy)];
    let retry = compute_plan(&agents, &after, &providers, &ctx_for(&fs));
    assert_eq!(retry.diagnostics, vec![]);
    assert_eq!(
        lines(&retry.plan),
        [
            line(
                "triager",
                "fake",
                AgentAction::Update,
                false,
                &["mem:/triager/role"]
            ),
            line(
                "reviewer",
                "fake",
                AgentAction::Destroy,
                true,
                &["mem:/reviewer/role"]
            ),
        ]
    );
    let done = apply_plan(
        &retry.plan,
        &after,
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(done.agents["reviewer"].retiring, None);
    assert_eq!(
        fs.files().keys().collect::<Vec<_>>(),
        ["mem2:/reviewer/role", "mem:/triager/role"]
    );
}

#[test]
fn resumes_or_swaps_after_the_old_files_fail_to_go() {
    let stuck = fake().failing_removes_for("reviewer").arc();
    let (_, fake2) = fakes();
    let providers = resolver([stuck.clone(), fake2.clone()]);
    let (dir, fs) = (write_fixture(&[]), MemoryFs::new());
    let first = compute_plan(&[on(&stuck)], &State::empty(), &providers, &ctx_for(&fs));
    let state = apply_plan(
        &first.plan,
        &State::empty(),
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    let out = compute_plan(&[on(&fake2)], &state, &providers, &ctx_for(&fs));
    let failed = apply_plan(
        &out.plan,
        &state,
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    );
    assert_eq!(
        failed,
        Err(Error::from(
            Diagnostic::error("apply/failed", "can't remove").with_agent("reviewer")
        ))
    );
    let after = read_state(dir.path()).unwrap();
    assert_eq!(after.agents["reviewer"].provider, "fake2");

    let (healthy, _) = fakes();
    let providers = resolver([healthy.clone(), fake2.clone()]);
    let resume = compute_plan(&[on(&fake2)], &after, &providers, &ctx_for(&fs));
    assert_eq!(resume.diagnostics, vec![]);
    assert_eq!(
        lines(&resume.plan),
        [line(
            "reviewer",
            "fake",
            AgentAction::Destroy,
            true,
            &["mem:/reviewer/role"]
        )]
    );
    let back = compute_plan(&[on(&healthy)], &after, &providers, &ctx_for(&fs));
    assert_eq!(back.diagnostics, vec![]);
    assert_eq!(
        lines(&back.plan),
        [
            line("reviewer", "fake", AgentAction::Update, false, &[]),
            line(
                "reviewer",
                "fake2",
                AgentAction::Destroy,
                true,
                &["mem2:/reviewer/role"]
            ),
        ]
    );
}

#[test]
fn records_a_stale_hash_when_you_switch_back_halfway() {
    let (fake, fake2) = fakes();
    let fs = MemoryFs::new();
    let state = mid_switch(&fs);
    // Edited by hand, then the same edit made in the config.
    fs.set("mem:/reviewer/role", "Edited.\n");
    let mut edited = spec("reviewer");
    edited.role = "Edited.\n".into();
    let providers = resolver([fake.clone(), fake2]);
    let out = compute_plan(
        &[resolved(edited, &fake)],
        &state,
        &providers,
        &ctx_for(&fs),
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        lines(&out.plan),
        [
            line("reviewer", "fake", AgentAction::Update, false, &[]),
            line(
                "reviewer",
                "fake2",
                AgentAction::Destroy,
                true,
                &["mem2:/reviewer/role"]
            ),
        ]
    );
    let dir = write_fixture(&[]);
    let next = apply_plan(
        &out.plan,
        &state,
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        next.agents["reviewer"].resources["mem:/reviewer/role"].hash,
        hash_content("Edited.\n")
    );
}

#[test]
fn refuses_ids_the_retiring_provider_doesnt_manage() {
    let (fake, _) = fakes();
    let claude_code: Arc<dyn Provider> = Arc::new(escadre_claude_code::ClaudeCode);
    let fs = MemoryFs::new();
    let mut state = state_for(&[on(&fake)], &fs);
    let recorded = |label: &str| ResourceState {
        label: label.into(),
        host: None,
        user: None,
        port: None,
        hash: hash_content("x\n"),
        ..Default::default()
    };
    // A hand-edited state file: the old record names a file claude-code never writes.
    state.agents["reviewer"].retiring = Some(RetiringState {
        provider: "claude-code".into(),
        target: None,
        resources: indexmap::indexmap! {
            "file:/w/CLAUDE.md".to_string() => recorded("CLAUDE.md"),
            "file:/w/notes.txt".to_string() => recorded("notes.txt"),
        },
    });
    let out = compute_plan(
        &[on(&fake)],
        &state,
        &resolver([fake.clone(), claude_code]),
        &ctx_for(&fs),
    );
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "provider/failed",
                "claude-code doesn't manage file:/w/notes.txt"
            )
            .with_agent("reviewer")
        ]
    );
    assert_eq!(fs.ops(), Vec::<String>::new());
}

/// `provider`, rendering only the role, at `<scheme><workspace>/role`.
fn in_workspace_as(provider: FakeProvider, scheme: &'static str) -> Arc<dyn Provider> {
    provider
        .with_render(move |a| {
            vec![Resource {
                channel: None,
                id: format!("{scheme}{}/role", a.workspace.clone().unwrap_or_default()),
                label: "role".into(),
                content: a.role.clone(),
                uploads: Vec::new(),
            }]
        })
        .arc()
}

/// `fake` and `fake2`, rendering the role at `mem:<workspace>/role` and `mem2:<workspace>/role`.
fn workspace_fakes() -> (Arc<dyn Provider>, Arc<dyn Provider>) {
    (
        in_workspace_as(fake(), "mem:"),
        in_workspace_as(fake().named("fake2"), "mem2:"),
    )
}

#[test]
fn renames_an_agent_halfway_through_a_switch() {
    let (fake, fake2) = workspace_fakes();
    let at = |name: &str, provider: &Arc<dyn Provider>| {
        let mut agent = spec_in(name, "/ws", "Review.\n");
        agent.provider = provider.name().into();
        resolved(agent, provider)
    };
    let fs = MemoryFs::new();
    let state = halfway(at("reviewer", &fake), at("reviewer", &fake2), &fs);
    let providers = resolver([fake.clone(), fake2]);
    let out = compute_plan(
        &[at("code-reviewer", &fake)],
        &state,
        &providers,
        &ctx_for(&fs),
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        lines(&out.plan),
        [
            line(
                "code-reviewer",
                "fake",
                AgentAction::Create,
                false,
                &["mem:/ws/role"]
            ),
            line("reviewer", "fake", AgentAction::Destroy, false, &[]),
            line(
                "reviewer",
                "fake2",
                AgentAction::Destroy,
                false,
                &["mem2:/ws/role"]
            ),
        ]
    );
    let dir = write_fixture(&[]);
    let mut taken_over = None;
    let next = apply_plan(
        &out.plan,
        &state,
        dir.path(),
        &providers,
        &ctx_for(&fs),
        &mut |c| {
            if c.agent == "code-reviewer" {
                taken_over = Some(read_state(dir.path()).unwrap());
            }
        },
    )
    .unwrap();
    // Taken over in the same save: no two agents record the file, even halfway.
    let taken_over = taken_over.unwrap();
    let retiring = taken_over.agents["reviewer"].retiring.as_ref().unwrap();
    assert!(retiring.resources.is_empty());
    assert_eq!(next.agents.keys().collect::<Vec<_>>(), ["code-reviewer"]);
    assert_eq!(fs.files().keys().collect::<Vec<_>>(), ["mem:/ws/role"]);
}

const OLD: &str = "ssh://ci-1.internal/mem:/reviewer/role";
const NEW: &str = "ssh://ci-1.internal/mem2:/reviewer/role";

/// `reviewer` in `/reviewer` for `provider`, on target `ci`, whose one host is `host`.
fn on_ci(provider: &Arc<dyn Provider>, host: &Host) -> ResolvedAgent {
    let ci = ResolvedTarget {
        name: "ci".into(),
        hosts: vec![host.clone()],
        api_key: None,
    };
    let mut agent = on_target("reviewer", ci, provider);
    agent.spec.provider = provider.name().into();
    agent.spec.workspace = Some("/reviewer".into());
    agent
}

/// `MemoryHosts`, reaching each host in the list the way it says, as `HostPool` does.
struct Reaching<'a>(&'a MemoryHosts, Vec<Host>);

impl Hosts for Reaching<'_> {
    fn context(
        &self,
        host: Option<&str>,
        env_keys: &[String],
        presence_keys: &[String],
    ) -> escadre_provider::Result<ProviderContext<'_>> {
        self.0.context(host, env_keys, presence_keys)
    }

    fn host(&self, key: &str) -> Option<&Host> {
        self.1.iter().find(|h| h.key == key)
    }
}

/// Applies `reviewer` on `fake` to `host`, then switches it to `fake2`, which stops because
/// `fake` can't remove its role there. Returns the state that apply left in `dir`.
fn stop_a_switch_on(host: &Host, hosts: &dyn Hosts, dir: &Path) -> State {
    let stuck = in_workspace_as(fake().failing_removes_for("reviewer"), "mem:");
    let (_, fake2) = workspace_fakes();
    let providers = resolver([stuck.clone(), fake2.clone()]);
    let first = compute_plan(&[on_ci(&stuck, host)], &State::empty(), &providers, hosts);
    let state = apply_plan(
        &first.plan,
        &State::empty(),
        dir,
        &providers,
        hosts,
        &mut |_| {},
    )
    .unwrap();
    let switch = compute_plan(&[on_ci(&fake2, host)], &state, &providers, hosts);
    assert_eq!(switch.diagnostics, vec![]);
    assert_eq!(
        apply_plan(&switch.plan, &state, dir, &providers, hosts, &mut |_| {}),
        Err(Error::from(
            Diagnostic::error("apply/failed", "can't remove").with_agent("reviewer")
        ))
    );
    read_state(dir).unwrap()
}

/// `ci-1.internal`, reached on `port` (the target's default).
fn ci_1(port: u16) -> Host {
    parse_host("ci-1.internal")
        .unwrap()
        .with_defaults(None, Some(port), None)
}

#[test]
fn resumes_a_switch_that_stopped_on_a_host() {
    let memory = MemoryHosts::new(&["ci-1.internal"]);
    let hosts = Reaching(&memory, vec![ci_1(2201)]);
    let dir = write_fixture(&[]);
    let after = stop_a_switch_on(&ci_1(2201), &hosts, dir.path());
    let retiring = after.agents["reviewer"].retiring.as_ref().unwrap();
    assert_eq!(
        (retiring.provider.as_str(), retiring.target.as_deref()),
        ("fake", Some("ci"))
    );
    let old = &retiring.resources[OLD];
    assert_eq!(
        (old.host.as_deref(), old.port),
        (Some("ci-1.internal"), Some(2201))
    );

    let (healthy, fake2) = workspace_fakes();
    let providers = resolver([healthy.clone(), fake2.clone()]);
    let resume = compute_plan(&[on_ci(&fake2, &ci_1(2201))], &after, &providers, &hosts);
    assert_eq!(resume.diagnostics, vec![]);
    assert_eq!(
        lines(&resume.plan),
        [line("reviewer", "fake", AgentAction::Destroy, true, &[OLD])]
    );
    let back = compute_plan(&[on_ci(&healthy, &ci_1(2201))], &after, &providers, &hosts);
    assert_eq!(back.diagnostics, vec![]);
    assert_eq!(
        lines(&back.plan),
        [
            line("reviewer", "fake", AgentAction::Update, false, &[]),
            line("reviewer", "fake2", AgentAction::Destroy, true, &[NEW]),
        ]
    );
    let done = apply_plan(
        &resume.plan,
        &after,
        dir.path(),
        &providers,
        &hosts,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(done.agents["reviewer"].retiring, None);
    assert_eq!(
        memory.fs.files().keys().collect::<Vec<_>>(),
        ["mem2:/reviewer/role"]
    );
}

#[test]
fn remembers_how_the_host_of_a_pending_switch_is_reached_now() {
    let memory = MemoryHosts::new(&["ci-1.internal"]);
    let dir = write_fixture(&[]);
    let after = stop_a_switch_on(
        &ci_1(2201),
        &Reaching(&memory, vec![ci_1(2201)]),
        dir.path(),
    );
    // The host now listens on 2202, its files still there.
    let next = apply_plan(
        &Plan::default(),
        &after,
        dir.path(),
        &resolver(Vec::new()),
        &Reaching(&memory, vec![ci_1(2202)]),
        &mut |_| {},
    )
    .unwrap();
    let retiring = next.agents["reviewer"].retiring.as_ref().unwrap();
    assert_eq!(retiring.resources[OLD].port, Some(2202));
    assert_eq!(read_state(dir.path()), Ok(next));
}

#[test]
fn switches_back_halfway_through_another_key_for_the_same_machine() {
    let memory = MemoryHosts::new(&["ci-1.internal", "deploy@ci-1.internal"]);
    let dir = write_fixture(&[]);
    let after = stop_a_switch_on(&ci_1(22), &memory, dir.path());
    let (healthy, fake2) = workspace_fakes();
    let providers = resolver([healthy.clone(), fake2]);
    let deploy = parse_host("deploy@ci-1.internal").unwrap();
    let out = compute_plan(&[on_ci(&healthy, &deploy)], &after, &providers, &memory);
    assert_eq!(out.diagnostics, vec![]);
    let moved = "ssh://deploy@ci-1.internal/mem:/reviewer/role";
    assert_eq!(
        lines(&out.plan),
        [
            line("reviewer", "fake", AgentAction::Update, false, &[moved]),
            line("reviewer", "fake2", AgentAction::Destroy, true, &[NEW]),
        ]
    );
    assert_eq!(out.plan.changes[0].replaces, [OLD]);
    let next = apply_plan(
        &out.plan,
        &after,
        dir.path(),
        &providers,
        &memory,
        &mut |_| {},
    )
    .unwrap();
    let reviewer = &next.agents["reviewer"];
    assert_eq!(reviewer.resources.keys().collect::<Vec<_>>(), [moved]);
    assert_eq!(reviewer.retiring, None);
    assert_eq!(
        memory.fs.files().keys().collect::<Vec<_>>(),
        ["mem:/reviewer/role"]
    );
}

#[test]
fn never_removes_a_file_the_new_provider_wrote_whatever_the_old_record_says() {
    let hosts = MemoryHosts::new(&["ci-1.internal", "deploy@ci-1.internal"]);
    let dir = write_fixture(&[]);
    let old = "ssh://ci-1.internal/mem:/srv/reviewer/role";
    let new = "ssh://deploy@ci-1.internal/mem:/srv/reviewer/role";
    hosts.fs.set("mem:/srv/reviewer/role", "Review.\n");
    // The old record says port 2222, but both keys now reach ci-1.internal on 22.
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
    // What a plan trusting that port would do: write with the new provider through the new key,
    // then remove with the old one through the old key.
    let change = |provider: &str, action: AgentAction, after_create, resource| AgentChange {
        agent: "reviewer".into(),
        provider: provider.into(),
        target: Some("ci".into()),
        action,
        after_create,
        rights: vec![],
        resources: vec![resource],
        next_rights: (action != AgentAction::Destroy).then(RightsState::default),
        replaces: vec![],
        ..Default::default()
    };
    let resource =
        |id: &str, host: &str, action: ResourceAction, content: Option<&str>| ResourceChange {
            id: id.into(),
            host: Some(host.into()),
            label: "role".into(),
            action,
            outside: None,
            content: content.map(Into::into),
            ..Default::default()
        };
    let plan = Plan {
        changes: vec![
            change(
                "fake3",
                AgentAction::Create,
                false,
                resource(
                    new,
                    "deploy@ci-1.internal",
                    ResourceAction::Create,
                    Some("Review.\n"),
                ),
            ),
            change(
                "fake",
                AgentAction::Destroy,
                true,
                resource(old, "ci-1.internal", ResourceAction::Delete, None),
            ),
        ],
        stale_hashes: vec![],
    };
    let providers = resolver([
        in_workspace_as(fake(), "mem:"),
        in_workspace_as(fake().named("fake3"), "mem:"),
    ]);
    let applied = apply_plan(&plan, &state, dir.path(), &providers, &hosts, &mut |_| {}).unwrap();
    assert_eq!(hosts.fs.ops(), ["write mem:/srv/reviewer/role"]);
    assert_eq!(hosts.fs.files().len(), 1);
    let reviewer = &applied.agents["reviewer"];
    assert_eq!(
        (reviewer.provider.as_str(), &reviewer.retiring),
        ("fake3", &None)
    );
    assert_eq!(reviewer.resources.keys().collect::<Vec<_>>(), [new]);
}
