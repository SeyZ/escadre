//! A provider switch takes over the files both providers write (M8 spec §3.4): `plan` compares
//! them with what the record it leaves holds, `apply` records them under the new provider and
//! writes only the ones that change, and the old provider's `destroy (after create)` never
//! removes them.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::{
    FakeResolver, MemoryFs, config_path, ctx_for, fake, listener, resolved, resolver, spec,
    test_host, write_fixture,
};
use escadre_core::{
    Plan, PlanInputs, ResolvedAgent, State, apply_plan, compute_plan_with, hash_content,
    load_config, read_state, render_plan, resolve_config,
};
use escadre_provider::{Diagnostic, Error, Provider, Resource, Result, Secret};
use serde_json::{Value, json};
use tempfile::TempDir;

const AGENTS: &str = "mem:/reviewer/AGENTS.md";
const OLD: &str = "mem:/reviewer/.fake/settings";
const NEW: &str = "mem:/reviewer/.fake2/settings";
const ROLE: &str = "Review.\n";
/// What `plan` prints for the switch, whatever it takes over: a `create` has no resource lines.
const SWITCH: &str = "\n  + reviewer  fake2  create\n  - reviewer  fake   destroy (after create)\n\n  1 to create, 1 to destroy\n";

fn file(id: String, label: &str, content: String) -> Resource {
    Resource {
        id,
        label: label.into(),
        content,
        channel: None,
        uploads: Vec::new(),
    }
}

/// The settings only `provider` writes for `agent`: `<provider>\n` at `mem:/<agent>/.<provider>/settings`.
fn settings(agent: &str, provider: &str) -> Resource {
    file(
        format!("mem:/{agent}/.{provider}/settings"),
        &format!(".{provider}/settings"),
        format!("{provider}\n"),
    )
}

/// A provider named `name` that writes the role to `mem:/<agent>/AGENTS.md`, the file both
/// sides of the switch write, and its own `settings`.
fn sharing(name: &str) -> Arc<dyn Provider> {
    let own = name.to_string();
    fake()
        .named(name)
        .with_render(move |a| {
            vec![
                file(
                    format!("mem:/{}/AGENTS.md", a.name),
                    "AGENTS.md",
                    a.role.clone(),
                ),
                settings(&a.name, &own),
            ]
        })
        .arc()
}

/// `sharing(name)`, whose shared file holds `token=<DOCS_TOKEN>\n`, a value it materializes.
fn holding(name: &str) -> Arc<dyn Provider> {
    let own = name.to_string();
    fake()
        .named(name)
        .with_materialized(&["DOCS_TOKEN"])
        .with_render(move |a| {
            let token = a.vars.get("DOCS_TOKEN").map_or("", |v| v.expose());
            vec![
                file(
                    format!("mem:/{}/AGENTS.md", a.name),
                    "AGENTS.md",
                    format!("token={token}\n"),
                ),
                settings(&a.name, &own),
            ]
        })
        .arc()
}

/// `reviewer` on `provider`, with `role`.
fn reviewer(provider: &Arc<dyn Provider>, role: &str) -> ResolvedAgent {
    let mut agent = spec("reviewer");
    agent.provider = provider.name().into();
    agent.role = role.into();
    resolved(agent, provider)
}

/// `reviewer` on `provider`, holding `DOCS_TOKEN`.
fn holder(provider: &Arc<dyn Provider>) -> ResolvedAgent {
    let mut agent = reviewer(provider, ROLE);
    agent
        .spec
        .vars
        .insert("DOCS_TOKEN".into(), Secret::placeholder("DOCS_TOKEN"));
    agent.materialized = vec!["DOCS_TOKEN".into()];
    agent.resources = provider.render(&agent.spec, &test_host()).unwrap();
    agent
}

/// The plan's changes as `--json` prints them.
fn changes(plan: &Plan) -> Value {
    serde_json::to_value(&plan.changes).unwrap()
}

/// One `--json` change of `reviewer`.
fn change(provider: &str, action: &str, after_create: bool, resources: Value) -> Value {
    json!({
        "agent": "reviewer", "provider": provider, "action": action,
        "afterCreate": after_create, "rights": [], "resources": resources
    })
}

/// One `--json` resource of `reviewer`, labeled by its path.
fn item(id: &str, action: &str) -> Value {
    json!({ "id": id, "label": id.trim_start_matches("mem:/reviewer/"), "action": action })
}

/// `reviewer` switching from `fake` to `fake2`, on one `MemoryFs` and one state dir.
struct Fleet {
    fs: MemoryFs,
    dir: TempDir,
    fake: Arc<dyn Provider>,
    fake2: Arc<dyn Provider>,
}

impl Fleet {
    fn new() -> Fleet {
        Fleet::with(sharing("fake"), sharing("fake2"))
    }

    fn with(fake: Arc<dyn Provider>, fake2: Arc<dyn Provider>) -> Fleet {
        Fleet {
            fs: MemoryFs::new(),
            dir: write_fixture(&[("role.md", "Answer.\n")]),
            fake,
            fake2,
        }
    }

    fn providers(&self) -> FakeResolver {
        resolver([self.fake.clone(), self.fake2.clone()])
    }

    /// Plans `agents` against `state` with these values, for `apply`; `inspect` and the reads
    /// must find nothing wrong.
    fn plan_with(&self, agents: &[ResolvedAgent], state: &State, values: &[(&str, &str)]) -> Plan {
        let inputs = PlanInputs {
            values: values
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            for_apply: true,
            ..PlanInputs::default()
        };
        let out = compute_plan_with(
            agents,
            state,
            &self.providers(),
            &ctx_for(&self.fs),
            &inputs,
        );
        assert_eq!(out.diagnostics, vec![]);
        out.plan
    }

    fn plan(&self, agents: &[ResolvedAgent], state: &State) -> Plan {
        self.plan_with(agents, state, &[])
    }

    /// Applies `plan` to `state`: what it returns, and the operations it ran.
    fn apply(&self, plan: &Plan, state: &State) -> (Result<State>, Vec<String>) {
        let before = self.fs.ops().len();
        let next = apply_plan(
            plan,
            state,
            self.dir.path(),
            &self.providers(),
            &ctx_for(&self.fs),
            &mut |_| {},
        );
        (next, self.fs.ops()[before..].to_vec())
    }

    /// `reviewer` applied on `fake` with `ROLE`.
    fn applied(&self) -> State {
        let plan = self.plan(&[reviewer(&self.fake, ROLE)], &State::empty());
        self.apply(&plan, &State::empty()).0.unwrap()
    }

    /// The same files and state dir, on a `MemoryFs` that fails nothing.
    fn healed(self) -> Fleet {
        let fs = MemoryFs::new();
        for (path, content) in self.fs.files() {
            fs.set(&path, &content);
        }
        Fleet { fs, ..self }
    }
}

fn failed(message: String) -> Result<State> {
    Err(Error::from(
        Diagnostic::error("apply/failed", message).with_agent("reviewer"),
    ))
}

#[test]
fn takes_over_a_shared_file_that_matches_without_rewriting_or_removing_it() {
    let fleet = Fleet::new();
    let state = fleet.applied();
    let plan = fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state);
    assert_eq!(
        changes(&plan),
        json!([
            change("fake2", "create", false, json!([item(NEW, "create")])),
            change("fake", "destroy", true, json!([item(OLD, "delete")])),
        ])
    );
    assert_eq!(render_plan(&plan, false, "escadre.yaml"), SWITCH);

    let (next, ops) = fleet.apply(&plan, &state);
    // The new provider's file, then the old one's; AGENTS.md is neither written nor removed.
    assert_eq!(ops, [format!("write {NEW}"), format!("remove {OLD}")]);
    let next = next.unwrap();
    let record = &next.agents["reviewer"];
    assert_eq!(
        (record.provider.as_str(), &record.retiring),
        ("fake2", &None)
    );
    assert_eq!(record.resources.keys().collect::<Vec<_>>(), [AGENTS, NEW]);
    assert_eq!(record.resources[AGENTS].hash, hash_content(ROLE));
    assert_eq!(read_state(fleet.dir.path()).unwrap(), next);
    assert_eq!(
        fleet.fs.files(),
        BTreeMap::from([(AGENTS.into(), ROLE.into()), (NEW.into(), "fake2\n".into())])
    );
    assert_eq!(
        fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &next).changes,
        vec![]
    );
}

#[test]
fn lists_a_shared_file_whose_content_changes_as_an_update_under_the_create() {
    let fleet = Fleet::new();
    let state = fleet.applied();
    let role = "Review carefully.\n";
    let plan = fleet.plan(&[reviewer(&fleet.fake2, role)], &state);
    assert_eq!(
        changes(&plan),
        json!([
            change(
                "fake2",
                "create",
                false,
                json!([item(AGENTS, "update"), item(NEW, "create")])
            ),
            change("fake", "destroy", true, json!([item(OLD, "delete")])),
        ])
    );
    assert_eq!(render_plan(&plan, false, "escadre.yaml"), SWITCH);

    let (next, ops) = fleet.apply(&plan, &state);
    assert_eq!(
        ops,
        [
            format!("write {AGENTS}"),
            format!("write {NEW}"),
            format!("remove {OLD}")
        ]
    );
    assert_eq!(
        next.unwrap().agents["reviewer"].resources[AGENTS].hash,
        hash_content(role)
    );
    assert_eq!(fleet.fs.files()[AGENTS], role);
}

#[test]
fn notes_a_shared_file_changed_outside_escadre_since_the_old_record() {
    let fleet = Fleet::new();
    let state = fleet.applied();
    fleet.fs.set(AGENTS, "Edited by hand.\n");
    let plan = fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state);
    assert_eq!(
        changes(&plan),
        json!([
            change(
                "fake2",
                "create",
                false,
                json!([
                    { "id": AGENTS, "label": "AGENTS.md", "action": "update", "outside": "changed" },
                    item(NEW, "create"),
                ])
            ),
            change("fake", "destroy", true, json!([item(OLD, "delete")])),
        ])
    );
    // An edit that already matches what the new provider writes is no change.
    let matching = fleet.plan(&[reviewer(&fleet.fake2, "Edited by hand.\n")], &state);
    assert_eq!(
        changes(&matching)[0]["resources"],
        json!([item(NEW, "create")])
    );
    // The change records it: no stale hash refreshes the record it leaves.
    assert_eq!(matching.stale_hashes, vec![]);

    let (_, ops) = fleet.apply(&plan, &state);
    assert_eq!(
        ops,
        [
            format!("write {AGENTS}"),
            format!("write {NEW}"),
            format!("remove {OLD}")
        ]
    );
    assert_eq!(fleet.fs.files()[AGENTS], ROLE);
}

#[test]
fn writes_back_a_shared_file_deleted_outside_escadre() {
    let fleet = Fleet::new();
    let state = fleet.applied();
    fleet.fs.delete(AGENTS);
    let plan = fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state);
    assert_eq!(
        changes(&plan)[0]["resources"],
        json!([
            { "id": AGENTS, "label": "AGENTS.md", "action": "update", "outside": "deleted" },
            item(NEW, "create"),
        ])
    );
    let (next, ops) = fleet.apply(&plan, &state);
    assert_eq!(
        ops,
        [
            format!("write {AGENTS}"),
            format!("write {NEW}"),
            format!("remove {OLD}")
        ]
    );
    assert_eq!(
        next.unwrap().agents["reviewer"].resources[AGENTS].hash,
        hash_content(ROLE)
    );
    assert_eq!(fleet.fs.files()[AGENTS], ROLE);
}

#[test]
fn drops_a_taken_over_file_from_retiring_once_written_and_takes_it_back_on_a_switch_back() {
    let fleet = Fleet::new();
    let state = fleet.applied();
    fleet.fs.fail_on(OLD, "remove");
    let plan = fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state);
    let (result, ops) = fleet.apply(&plan, &state);
    assert_eq!(result, failed(format!("can't remove {OLD}")));
    assert_eq!(ops, [format!("write {NEW}")]);
    let after = read_state(fleet.dir.path()).unwrap();
    let record = &after.agents["reviewer"];
    assert_eq!(record.resources.keys().collect::<Vec<_>>(), [AGENTS, NEW]);
    let retiring = record.retiring.as_ref().unwrap();
    assert_eq!(retiring.resources.keys().collect::<Vec<_>>(), [OLD]);

    // Switching back halfway takes AGENTS.md back from fake2's record.
    let back = fleet.plan(&[reviewer(&fleet.fake, ROLE)], &after);
    assert_eq!(
        changes(&back),
        json!([
            change("fake", "update", false, json!([])),
            change("fake2", "destroy", true, json!([item(NEW, "delete")])),
        ])
    );
    let (done, ops) = fleet.apply(&back, &after);
    assert_eq!(ops, [format!("remove {NEW}")]);
    let done = done.unwrap();
    let record = &done.agents["reviewer"];
    assert_eq!(
        (record.provider.as_str(), &record.retiring),
        ("fake", &None)
    );
    assert_eq!(record.resources.keys().collect::<Vec<_>>(), [OLD, AGENTS]);
    assert_eq!(fleet.fs.files().keys().collect::<Vec<_>>(), [OLD, AGENTS]);
}

/// `reviewer` switched to `fake2` by an apply that failed right after saving the new record:
/// both records hold AGENTS.md. The fleet it returns fails nothing.
fn interrupted() -> (Fleet, State) {
    let fleet = Fleet::new();
    let state = fleet.applied();
    fleet.fs.fail_on(NEW, "write");
    let plan = fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state);
    let (result, ops) = fleet.apply(&plan, &state);
    assert_eq!(result, failed(format!("can't write {NEW}")));
    assert_eq!(ops, Vec::<String>::new());
    let after = read_state(fleet.dir.path()).unwrap();
    let record = &after.agents["reviewer"];
    assert_eq!(record.resources.keys().collect::<Vec<_>>(), [AGENTS, NEW]);
    let retiring = record.retiring.as_ref().unwrap();
    assert_eq!(retiring.resources.keys().collect::<Vec<_>>(), [AGENTS, OLD]);
    (fleet.healed(), after)
}

#[test]
fn recovers_from_a_failure_after_the_new_record_is_saved_keeping_the_shared_file() {
    let (fleet, state) = interrupted();
    // With every file in place, the agent's record takes nothing over: only the old one goes.
    fleet.fs.set(NEW, "fake2\n");
    assert_eq!(
        changes(&fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state)),
        json!([change(
            "fake",
            "destroy",
            true,
            json!([item(OLD, "delete")])
        )])
    );
    fleet.fs.delete(NEW);
    // No `resource/unmanaged`, and the destroy leaves AGENTS.md to the record that holds it too.
    let retry = fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state);
    assert_eq!(
        changes(&retry),
        json!([
            change(
                "fake2",
                "update",
                false,
                json!([{ "id": NEW, "label": ".fake2/settings", "action": "update", "outside": "deleted" }])
            ),
            change("fake", "destroy", true, json!([item(OLD, "delete")])),
        ])
    );
    let (done, ops) = fleet.apply(&retry, &state);
    assert_eq!(ops, [format!("write {NEW}"), format!("remove {OLD}")]);
    let done = done.unwrap();
    let record = &done.agents["reviewer"];
    assert_eq!(record.retiring, None);
    assert_eq!(record.resources.keys().collect::<Vec<_>>(), [AGENTS, NEW]);
    assert_eq!(fleet.fs.files()[AGENTS], ROLE);
}

#[test]
fn destroys_a_file_both_records_hold_once_through_the_agent_s_own_record() {
    let (fleet, state) = interrupted();
    let plan = fleet.plan(&[], &state);
    assert_eq!(
        changes(&plan),
        json!([
            change("fake", "destroy", false, json!([item(OLD, "delete")])),
            change(
                "fake2",
                "destroy",
                false,
                json!([item(AGENTS, "delete"), item(NEW, "delete")])
            ),
        ])
    );
    let (done, ops) = fleet.apply(&plan, &state);
    assert_eq!(
        ops,
        [
            format!("remove {OLD}"),
            format!("remove {AGENTS}"),
            format!("remove {NEW}")
        ]
    );
    assert_eq!(done.unwrap(), State::empty());

    // Still configured, on a fake2 that no longer writes AGENTS.md: its own record removes it.
    let (fleet, state) = interrupted();
    let alone = fake()
        .named("fake2")
        .with_render(|a| vec![settings(&a.name, "fake2")])
        .arc();
    let fleet = Fleet {
        fake2: alone,
        ..fleet
    };
    let plan = fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state);
    assert_eq!(
        changes(&plan),
        json!([
            change(
                "fake2",
                "update",
                false,
                json!([
                    { "id": NEW, "label": ".fake2/settings", "action": "update", "outside": "deleted" },
                    item(AGENTS, "delete"),
                ])
            ),
            change("fake", "destroy", true, json!([item(OLD, "delete")])),
        ])
    );
    let (done, ops) = fleet.apply(&plan, &state);
    assert_eq!(
        ops,
        [
            format!("write {NEW}"),
            format!("remove {AGENTS}"),
            format!("remove {OLD}")
        ]
    );
    assert_eq!(
        done.unwrap().agents["reviewer"]
            .resources
            .keys()
            .collect::<Vec<_>>(),
        [NEW]
    );
}

#[test]
fn records_what_a_resumed_switch_takes_over_even_with_nothing_else_to_change() {
    let (fleet, mut state) = interrupted();
    // A record that doesn't hold the shared file yet: only the retiring one does.
    let record = state.agents.get_mut("reviewer").unwrap();
    record.resources.shift_remove(AGENTS);
    fleet.fs.set(NEW, "fake2\n");
    let plan = fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state);
    assert_eq!(
        changes(&plan),
        json!([
            change("fake2", "update", false, json!([])),
            change("fake", "destroy", true, json!([item(OLD, "delete")])),
        ])
    );
    assert_eq!(
        render_plan(&plan, false, "escadre.yaml"),
        "\n  ~ reviewer  fake2  update\n  - reviewer  fake   destroy (after create)\n\n  1 to update, 1 to destroy\n"
    );
    let (done, ops) = fleet.apply(&plan, &state);
    assert_eq!(ops, [format!("remove {OLD}")]);
    let done = done.unwrap();
    assert_eq!(
        done.agents["reviewer"].resources.keys().collect::<Vec<_>>(),
        [NEW, AGENTS]
    );
    assert_eq!(
        fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &done).changes,
        vec![]
    );
}

#[test]
fn compares_a_shared_file_holding_values_through_them() {
    let fleet = Fleet::with(holding("fake"), holding("fake2"));
    let first = fleet.plan_with(
        &[holder(&fleet.fake)],
        &State::empty(),
        &[("DOCS_TOKEN", "docs-1")],
    );
    let state = fleet.apply(&first, &State::empty()).0.unwrap();
    assert_eq!(fleet.fs.files()[AGENTS], "token=docs-1\n");

    let rotated = fleet.plan_with(&[holder(&fleet.fake2)], &state, &[("DOCS_TOKEN", "docs-2")]);
    assert_eq!(
        changes(&rotated)[0]["resources"],
        json!([
            { "id": AGENTS, "label": "AGENTS.md", "action": "update", "outside": "secret" },
            item(NEW, "create"),
        ])
    );
    let same = fleet.plan_with(&[holder(&fleet.fake2)], &state, &[("DOCS_TOKEN", "docs-1")]);
    assert_eq!(changes(&same)[0]["resources"], json!([item(NEW, "create")]));
    let (next, ops) = fleet.apply(&same, &state);
    assert_eq!(ops, [format!("write {NEW}"), format!("remove {OLD}")]);
    let next = next.unwrap();
    let recorded = &next.agents["reviewer"].resources[AGENTS];
    assert_eq!(recorded.hash, hash_content("token=${DOCS_TOKEN}\n"));
    assert_eq!(recorded.vars, ["DOCS_TOKEN"]);
    assert_eq!(fleet.fs.files()[AGENTS], "token=docs-1\n");
}

const LISTENING: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  reviewer:\n    provider: PROVIDER\n    role: ./role.md\n    listens: [support]\n";
const TOKENS: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
];

#[test]
fn never_takes_over_a_channel_resource() {
    // Both write `mem:/reviewer/role` and the channel's `mem:/reviewer/channels/support`.
    let fleet = Fleet::with(listener().arc(), listener().named("fake2").arc());
    let agents = |provider: &str| {
        std::fs::write(
            config_path(&fleet.dir),
            LISTENING.replace("PROVIDER", provider),
        )
        .unwrap();
        let loaded = load_config(&config_path(&fleet.dir), "escadre.yaml")
            .config
            .unwrap();
        let out = resolve_config(&loaded, &fleet.providers(), &test_host());
        assert_eq!(out.all_diagnostics(), vec![]);
        out.agents
    };
    let first = fleet.plan_with(&agents("fake"), &State::empty(), TOKENS);
    let state = fleet.apply(&first, &State::empty()).0.unwrap();

    let channel = json!({
        "id": "mem:/reviewer/channels/support", "label": "channels/support",
        "action": "create", "channel": "support"
    });
    let mut released = channel.clone();
    released["action"] = json!("delete");
    let plan = fleet.plan_with(&agents("fake2"), &state, TOKENS);
    let mut create = change("fake2", "create", false, json!([channel]));
    create["listens"] = json!([{
        "sign": "~", "channel": "support",
        "handover": { "agent": "reviewer", "provider": "fake", "released": false }
    }]);
    assert_eq!(
        changes(&plan),
        json!([create, change("fake", "destroy", true, json!([released]))])
    );

    // The role is taken over; the channel is released, then bound again (M4 spec §6.4).
    let (next, ops) = fleet.apply(&plan, &state);
    assert_eq!(
        ops,
        [
            "remove mem:/reviewer/channels/support",
            "write mem:/reviewer/channels/support"
        ]
    );
    let next = next.unwrap();
    let record = &next.agents["reviewer"];
    assert_eq!(
        (record.provider.as_str(), &record.retiring),
        ("fake2", &None)
    );
    assert_eq!(
        record.resources.keys().collect::<Vec<_>>(),
        ["mem:/reviewer/role", "mem:/reviewer/channels/support"]
    );
    assert_eq!(next.released, vec![]);
}

/// `inner`, whose `read` first tries to write `mem:/scribbled` and keeps what the file system
/// answered.
struct Scribbling {
    inner: Arc<dyn Provider>,
    answers: std::sync::Mutex<Vec<String>>,
}

impl Provider for Scribbling {
    fn name(&self) -> &str {
        self.inner.name()
    }
    fn check(&self, agent: &escadre_provider::AgentSpec) -> Vec<Diagnostic> {
        self.inner.check(agent)
    }
    fn render(
        &self,
        agent: &escadre_provider::AgentSpec,
        host: &escadre_provider::HostInfo,
    ) -> Result<Vec<Resource>> {
        self.inner.render(agent, host)
    }
    fn read(&self, id: &str, ctx: &escadre_provider::ProviderContext) -> Result<Option<String>> {
        let answer = match ctx.fs.write("mem:/scribbled", "x") {
            Ok(()) => "wrote".to_string(),
            Err(error) => error.to_string(),
        };
        self.answers.lock().unwrap().push(answer);
        self.inner.read(id, ctx)
    }
    fn write(&self, resource: &Resource, ctx: &escadre_provider::ProviderContext) -> Result<()> {
        self.inner.write(resource, ctx)
    }
    fn remove(&self, id: &str, ctx: &escadre_provider::ProviderContext) -> Result<()> {
        self.inner.remove(id, ctx)
    }
}

#[test]
fn compares_a_shared_file_through_a_read_that_can_t_write() {
    let scribbling = Arc::new(Scribbling {
        inner: sharing("fake2"),
        answers: Default::default(),
    });
    let fleet = Fleet::with(sharing("fake"), scribbling.clone());
    let state = fleet.applied();
    fleet.fs.set(AGENTS, "Edited by hand.\n");
    let plan = fleet.plan(&[reviewer(&fleet.fake2, ROLE)], &state);
    assert_eq!(
        changes(&plan)[0]["resources"],
        json!([
            { "id": AGENTS, "label": "AGENTS.md", "action": "update", "outside": "changed" },
            item(NEW, "create"),
        ])
    );
    // Both reads of the switch, the taken-over file's included, were refused their write.
    let refused = "fake2 tried to write while reading".to_string();
    assert_eq!(
        *scribbling.answers.lock().unwrap(),
        [refused.clone(), refused]
    );
    assert_eq!(fleet.fs.files().get("mem:/scribbled"), None);
}

#[test]
fn never_takes_over_a_channel_entry_of_the_old_record_with_a_plain_file() {
    // The old provider's channel resource is at the id the new one writes as a plain file
    // (a plugin's file, say): the old entry is released, never taken over (final review m7).
    let plain = fake()
        .named("fake2")
        .with_render(|a| {
            vec![
                file(format!("mem:/{}/role", a.name), "role", a.role.clone()),
                file(
                    format!("mem:/{}/channels/support", a.name),
                    "channels/support",
                    "plain\n".into(),
                ),
            ]
        })
        .arc();
    let fleet = Fleet::with(listener().arc(), plain);
    std::fs::write(
        config_path(&fleet.dir),
        LISTENING.replace("PROVIDER", "fake"),
    )
    .unwrap();
    let loaded = load_config(&config_path(&fleet.dir), "escadre.yaml")
        .config
        .unwrap();
    let out = resolve_config(&loaded, &fleet.providers(), &test_host());
    assert_eq!(out.all_diagnostics(), vec![]);
    let first = fleet.plan_with(&out.agents, &State::empty(), TOKENS);
    let state = fleet.apply(&first, &State::empty()).0.unwrap();

    let mut agent = spec("reviewer");
    agent.provider = "fake2".into();
    agent.role = "Answer.\n".into();
    let agent = resolved(agent, &fleet.fake2);
    let plan = fleet.plan(&[agent], &state);
    // A create, not an update of a file "changed outside Escadre" since the old record.
    let mut create = change(
        "fake2",
        "create",
        false,
        json!([{ "id": "mem:/reviewer/channels/support", "label": "channels/support", "action": "create" }]),
    );
    create["listens"] = json!([{ "sign": "-", "channel": "support" }]);
    let released = json!({
        "id": "mem:/reviewer/channels/support", "label": "channels/support",
        "action": "delete", "channel": "support"
    });
    assert_eq!(
        changes(&plan),
        json!([create, change("fake", "destroy", true, json!([released]))])
    );
    let (next, ops) = fleet.apply(&plan, &state);
    assert_eq!(ops, ["write mem:/reviewer/channels/support"]);
    let next = next.unwrap();
    assert_eq!(
        next.agents["reviewer"].resources.keys().collect::<Vec<_>>(),
        ["mem:/reviewer/role", "mem:/reviewer/channels/support"]
    );
    // The bot the old record held gets its tombstone.
    assert_eq!(
        next.released
            .iter()
            .map(|r| (r.bot.as_str(), r.channel.as_str()))
            .collect::<Vec<_>>(),
        [("SLACK_BOT_TOKEN", "support")]
    );
}
