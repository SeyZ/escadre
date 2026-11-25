//! Plans and applies with secret values (M4 spec §2.3, §2.5, §6.3): placeholder renders are
//! compared and hashed, value renders are written.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use common::{
    MemoryFs, MemoryHosts, config_path, ctx_for, every_channel_feature, fake, listener, resolver,
    test_host, write_config,
};
use escadre_core::{
    AgentAction, DriftKind, Outside, Plan, PlanInputs, ResolvedAgent, ResourceAction, State,
    apply_plan, compute_plan_with, detect_drift_with, hash_content, load_config, read_state,
    render_plan, resolve_config,
};
use escadre_provider::{
    AgentSpec, Capabilities, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource,
    Result,
};
use tempfile::TempDir;

const CONFIG: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  support:\n    provider: fake\n    role: ./role.md\n    listens: [support]\n";
const ID: &str = "mem:/support/channels/support";

fn resolved(config: &str, provider: Arc<dyn Provider>) -> (TempDir, Vec<ResolvedAgent>) {
    resolved_with_role(config, "Answer.\n", provider)
}

fn resolved_with_role(
    config: &str,
    role: &str,
    provider: Arc<dyn Provider>,
) -> (TempDir, Vec<ResolvedAgent>) {
    let dir = write_config(config, &[("role.md", role)]);
    let loaded = load_config(&config_path(&dir), "escadre.yaml")
        .config
        .unwrap();
    let out = resolve_config(&loaded, &resolver([provider]), &test_host());
    assert_eq!(out.all_diagnostics(), vec![]);
    (dir, out.agents)
}

/// A plan for `apply` with `pairs` resolved.
fn values(pairs: &[(&str, &str)]) -> PlanInputs<'static> {
    PlanInputs {
        values: pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        for_apply: true,
        ..PlanInputs::default()
    }
}

const SET: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
];
const PLACEHOLDERS: &str =
    "SLACK_BOT_TOKEN=${SLACK_BOT_TOKEN}\nSLACK_APP_TOKEN=${SLACK_APP_TOKEN}\n";
const WRITTEN: &str = "SLACK_BOT_TOKEN=xoxb-1-example\nSLACK_APP_TOKEN=xapp-1-example\n";

/// Applies `CONFIG` with `SET` into a fresh fs and state dir.
fn applied() -> (
    TempDir,
    Vec<ResolvedAgent>,
    Arc<dyn Provider>,
    MemoryFs,
    State,
) {
    let provider = listener().arc();
    let (dir, agents) = resolved(CONFIG, provider.clone());
    let fs = MemoryFs::new();
    let out = compute_plan_with(
        &agents,
        &State::empty(),
        &resolver([provider.clone()]),
        &ctx_for(&fs),
        &values(SET),
    );
    assert_eq!(out.diagnostics, vec![]);
    let state = apply_plan(
        &out.plan,
        &State::empty(),
        dir.path(),
        &resolver([provider.clone()]),
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    (dir, agents, provider, fs, state)
}

fn plan(
    agents: &[ResolvedAgent],
    state: &State,
    provider: &Arc<dyn Provider>,
    fs: &MemoryFs,
    inputs: &PlanInputs,
) -> Plan {
    let out = compute_plan_with(
        agents,
        state,
        &resolver([provider.clone()]),
        &ctx_for(fs),
        inputs,
    );
    assert_eq!(out.diagnostics, vec![]);
    out.plan
}

#[test]
fn writes_the_values_and_records_the_placeholder_render() {
    let (dir, _agents, _provider, fs, state) = applied();
    assert_eq!(fs.files()[ID], WRITTEN);
    let recorded = &state.agents["support"];
    assert_eq!(recorded.listens, ["support"]);
    let resource = &recorded.resources[ID];
    assert_eq!(resource.hash, hash_content(PLACEHOLDERS));
    assert_eq!(resource.channel.as_deref(), Some("support"));
    assert_eq!(resource.bot.as_deref(), Some("SLACK_BOT_TOKEN"));
    assert_eq!(resource.vars, ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"]);
    let role = &recorded.resources["mem:/support/role"];
    assert!(role.channel.is_none() && role.bot.is_none() && role.vars.is_empty());
    let saved = std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap();
    assert!(!saved.contains("xoxb-1-example") && !saved.contains("xapp-1-example"));
    assert_eq!(
        saved,
        format!(
            "{{\n  \"version\": 1,\n  \"agents\": {{\n    \"support\": {{\n      \"provider\": \"fake\",\n      \"rights\": {{\n        \"allow\": [],\n        \"ask\": [],\n        \"deny\": []\n      }},\n      \"listens\": [\n        \"support\"\n      ],\n      \"resources\": {{\n        \"mem:/support/role\": {{\n          \"label\": \"role\",\n          \"hash\": \"{}\"\n        }},\n        \"mem:/support/channels/support\": {{\n          \"label\": \"channels/support\",\n          \"channel\": \"support\",\n          \"bot\": \"SLACK_BOT_TOKEN\",\n          \"vars\": [\n            \"SLACK_BOT_TOKEN\",\n            \"SLACK_APP_TOKEN\"\n          ],\n          \"hash\": \"{}\"\n        }}\n      }}\n    }}\n  }}\n}}\n",
            hash_content("Answer.\n"),
            hash_content(PLACEHOLDERS)
        )
    );
    assert_eq!(read_state(dir.path()).unwrap(), state);
}

#[test]
fn sees_no_change_once_the_values_are_written() {
    let (_dir, agents, provider, fs, state) = applied();
    assert_eq!(
        plan(&agents, &state, &provider, &fs, &values(SET)).changes,
        vec![]
    );
}

#[test]
fn tells_a_rotated_token_from_an_edit() {
    let (_dir, agents, provider, fs, state) = applied();
    let outside = |content: &str| {
        fs.set(ID, content);
        let plan = plan(&agents, &state, &provider, &fs, &values(SET));
        let resource = &plan.changes[0].resources[0];
        assert_eq!(resource.action, ResourceAction::Update);
        assert_eq!(resource.values.as_deref(), Some(WRITTEN));
        resource.outside
    };
    assert_eq!(
        outside("SLACK_BOT_TOKEN=xoxb-2-rotated\nSLACK_APP_TOKEN=xapp-1-example\n"),
        Some(Outside::Secret)
    );
    assert_eq!(
        outside("SLACK_BOT_TOKEN=xoxb 2 rotated\nSLACK_APP_TOKEN=xapp-1-example\n"),
        Some(Outside::Changed)
    );
    assert_eq!(
        outside("SLACK_BOT_TOKEN=\nSLACK_APP_TOKEN=xapp-1-example\n"),
        Some(Outside::Changed)
    );
    assert_eq!(
        outside("SLACK_BOT_TOKEN=xoxb-1-example\nSLACK_APP_TOKEN=xapp-1-example\nMORE=1\n"),
        Some(Outside::Changed)
    );
    assert_eq!(
        outside("SLACK_BOT_TOKEN=xoxb-1-example\n"),
        Some(Outside::Changed)
    );
    fs.delete(ID);
    let plan = plan(&agents, &state, &provider, &fs, &values(SET));
    assert_eq!(plan.changes[0].resources[0].outside, Some(Outside::Deleted));
}

#[test]
fn updates_a_secret_resource_whose_config_changed_with_m1s_note() {
    let (_dir, _agents, provider, fs, state) = applied();
    let changed = CONFIG.replace(
        "app_token: ${SLACK_APP_TOKEN}",
        "app_token: ${SUPPORT_APP_TOKEN}",
    );
    let (_d, agents) = resolved(&changed, provider.clone());
    // The value the host's copy was written with is resolved too, so masking it gives the render
    // state recorded: a change in escadre.yaml, not on the host.
    let inputs = values(&[
        ("SLACK_BOT_TOKEN", "xoxb-1-example"),
        ("SLACK_APP_TOKEN", "xapp-1-example"),
        ("SUPPORT_APP_TOKEN", "xapp-2-example"),
    ]);
    let plan = plan(&agents, &state, &provider, &fs, &inputs);
    let resource = &plan.changes[0].resources[0];
    assert_eq!(
        (resource.action, resource.outside),
        (ResourceAction::Update, None)
    );
    assert_eq!(
        resource.values.as_deref(),
        Some("SLACK_BOT_TOKEN=xoxb-1-example\nSUPPORT_APP_TOKEN=xapp-2-example\n")
    );
}

#[test]
fn plans_without_values_from_state_hashes() {
    let (_dir, agents, provider, fs, state) = applied();
    // The host's copy isn't checked: the hash of the placeholder render matches state.
    fs.set(ID, "edited by hand\n");
    assert_eq!(
        plan(&agents, &state, &provider, &fs, &values(&[])).changes,
        vec![]
    );
    // A config change: an update that can't say what's on the host.
    let changed = CONFIG.replace("${SLACK_APP_TOKEN}", "${SUPPORT_APP_TOKEN}");
    let (_d, changed) = resolved(&changed, provider.clone());
    let plan = plan(
        &changed,
        &state,
        &provider,
        &fs,
        &values(&[("SLACK_BOT_TOKEN", "xoxb-1-example")]),
    );
    let resource = &plan.changes[0].resources[0];
    assert_eq!(resource.outside, Some(Outside::Unchecked));
    assert_eq!(resource.unset, ["SUPPORT_APP_TOKEN"]);
    assert_eq!(resource.values, None);
    assert_eq!(
        render_plan(&plan, false, "escadre.yaml"),
        "\n  ~ support  fake  update\n      ~ channels/support  (not checked: SUPPORT_APP_TOKEN isn't set)\n\n  1 to update\n"
    );
}

#[test]
fn names_every_unset_variable_in_the_note() {
    let (_dir, _agents, provider, fs, state) = applied();
    let changed = CONFIG.replace("${SLACK_APP_TOKEN}", "${SUPPORT_APP_TOKEN}");
    let (_d, changed) = resolved(&changed, provider.clone());
    let plan = plan(&changed, &state, &provider, &fs, &values(&[]));
    assert_eq!(
        plan.changes[0].resources[0].unset,
        ["SLACK_BOT_TOKEN", "SUPPORT_APP_TOKEN"]
    );
    assert!(render_plan(&plan, false, "escadre.yaml").contains(
        "      ~ channels/support  (not checked: SLACK_BOT_TOKEN, SUPPORT_APP_TOKEN aren't set)\n"
    ));
}

#[test]
fn shows_a_rotated_token_in_the_plan_and_the_json() {
    let (_dir, agents, provider, fs, state) = applied();
    fs.set(
        ID,
        "SLACK_BOT_TOKEN=xoxb-2-rotated\nSLACK_APP_TOKEN=xapp-1-example\n",
    );
    let plan = plan(&agents, &state, &provider, &fs, &values(SET));
    assert_eq!(
        render_plan(&plan, false, "escadre.yaml"),
        "\n  ~ support  fake  update\n      ~ channels/support  (secret value differs)\n\n  1 to update\n"
    );
    let json = serde_json::to_string(&plan.changes[0].resources[0]).unwrap();
    assert_eq!(
        json,
        r#"{"id":"mem:/support/channels/support","label":"channels/support","action":"update","outside":"secret","channel":"support"}"#
    );
    let unchecked = escadre_core::ResourceChange {
        outside: Some(Outside::Unchecked),
        unset: vec!["SLACK_BOT_TOKEN".into()],
        ..plan.changes[0].resources[0].clone()
    };
    assert_eq!(
        serde_json::to_value(&unchecked).unwrap()["unset"],
        serde_json::json!(["SLACK_BOT_TOKEN"])
    );
}

#[test]
fn creates_without_values_but_never_writes_placeholders() {
    let provider = listener().arc();
    let (dir, agents) = resolved(CONFIG, provider.clone());
    let fs = MemoryFs::new();
    let plan = plan(&agents, &State::empty(), &provider, &fs, &values(&[]));
    assert_eq!(plan.changes[0].action, AgentAction::Create);
    let error = apply_plan(
        &plan,
        &State::empty(),
        dir.path(),
        &resolver([provider.clone()]),
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(
        error.into_diagnostic("apply/failed").message,
        "can't write channels/support without the values of SLACK_BOT_TOKEN, SLACK_APP_TOKEN"
    );
    // Refused before anything changes: no file written, not even the role, and no state saved.
    assert_eq!(fs.files(), BTreeMap::new());
    assert!(!dir.path().join(".escadre").exists());
}

#[test]
fn refuses_an_update_without_its_values_before_changing_anything() {
    let (dir, _agents, provider, fs, state) = applied();
    let saved = std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap();
    let files = fs.files();
    // A new role, written first, and a renamed variable that isn't set.
    let changed = CONFIG.replace("${SLACK_APP_TOKEN}", "${SUPPORT_APP_TOKEN}");
    let (_d, agents) = resolved_with_role(&changed, "Answer briefly.\n", provider.clone());
    let without = values(&SET[..1]);
    let update = plan(&agents, &state, &provider, &fs, &without);
    assert_eq!(update.changes[0].resources.len(), 2);
    let error = apply_plan(
        &update,
        &state,
        dir.path(),
        &resolver([provider.clone()]),
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(
        error.into_diagnostic("apply/failed"),
        Diagnostic::error(
            "apply/failed",
            "can't write channels/support without the values of SLACK_BOT_TOKEN, SUPPORT_APP_TOKEN"
        )
        .with_agent("support")
    );
    // State keeps the old hash and names, the host its files, so the change still shows.
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap(),
        saved
    );
    assert_eq!(fs.files(), files);
    assert_eq!(plan(&agents, &state, &provider, &fs, &without), update);
}

/// `listener()`, except that each channel renders two files: its values alone, one per line (the
/// way an account entry holds its tokens without their names), and a route holding no value.
fn values_only() -> Arc<dyn Provider> {
    fake()
        .with_capabilities(every_channel_feature())
        .materializing()
        .with_render(|a| {
            let mut resources = Vec::new();
            for c in &a.channels {
                resources.push(Resource {
                    id: format!("mem:/{}/channels/{}", a.name, c.name()),
                    label: format!("channels/{}", c.name()),
                    content: c
                        .secret_vars()
                        .iter()
                        .map(|n| format!("{}\n", a.vars[*n].expose()))
                        .collect(),
                    channel: Some(c.name().to_string()),
                    uploads: Vec::new(),
                });
                resources.push(Resource {
                    id: format!("mem:/{}/routes/{}", a.name, c.name()),
                    label: format!("routes/{}", c.name()),
                    content: format!("{} answers {}\n", a.name, c.name()),
                    channel: Some(c.name().to_string()),
                    uploads: Vec::new(),
                });
            }
            resources
        })
        .arc()
}

#[test]
fn refreshes_the_names_state_records_after_a_rename() {
    // The new name sorts before the old one, then after it: with both set, masking the host's
    // copy with the resource's own variables finds the new one either way.
    for new in ["HELP_BOT_TOKEN", "TEAM_BOT_TOKEN"] {
        let provider = values_only();
        let (dir, agents) = resolved(CONFIG, provider.clone());
        let fs = MemoryFs::new();
        let first = plan(&agents, &State::empty(), &provider, &fs, &values(SET));
        let resolver = resolver([provider.clone()]);
        let state = apply_plan(
            &first,
            &State::empty(),
            dir.path(),
            &resolver,
            &ctx_for(&fs),
            &mut |_| {},
        )
        .unwrap();
        let written = fs.files();
        // The bot's variable renamed, its value kept: the host already holds what the new config
        // renders, so nothing is written, but state names the new variable.
        let changed = CONFIG.replace("${SLACK_BOT_TOKEN}", &format!("${{{new}}}"));
        let (_d, agents) = resolved(&changed, provider.clone());
        let renamed = values(&[
            (new, "xoxb-1-example"),
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
            ("SLACK_APP_TOKEN", "xapp-1-example"),
        ]);
        let refresh = plan(&agents, &state, &provider, &fs, &renamed);
        assert_eq!(refresh.changes, vec![], "{new}");
        let state = apply_plan(
            &refresh,
            &state,
            dir.path(),
            &resolver,
            &ctx_for(&fs),
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(fs.files(), written, "{new}");
        let bots = &state.agents["support"].resources[ID];
        assert_eq!(
            (
                bots.hash.as_str(),
                bots.bot.as_deref(),
                bots.vars.as_slice()
            ),
            (
                hash_content(&format!("${{{new}}}\n${{SLACK_APP_TOKEN}}\n")).as_str(),
                Some(new),
                [new.to_string(), "SLACK_APP_TOKEN".to_string()].as_slice()
            ),
            "{new}"
        );
        let route = &state.agents["support"].resources["mem:/support/routes/support"];
        assert_eq!(
            (route.channel.as_deref(), route.bot.as_deref()),
            (Some("support"), Some(new))
        );
        assert_eq!(read_state(dir.path()).unwrap(), state);
        assert_eq!(
            plan(&agents, &state, &provider, &fs, &renamed),
            Plan::default(),
            "{new}"
        );
    }
}

#[test]
fn flags_a_placeholder_written_in_place_of_its_value() {
    let (_dir, agents, provider, fs, state) = applied();
    fs.set(
        ID,
        "SLACK_BOT_TOKEN=${SLACK_BOT_TOKEN}\nSLACK_APP_TOKEN=xapp-1-example\n",
    );
    let planned = plan(&agents, &state, &provider, &fs, &values(SET));
    let resources: Vec<(&str, ResourceAction, Option<Outside>)> = planned
        .changes
        .iter()
        .flat_map(|c| &c.resources)
        .map(|r| (r.id.as_str(), r.action, r.outside))
        .collect();
    assert_eq!(
        resources,
        [(ID, ResourceAction::Update, Some(Outside::Changed))]
    );
    let drift = detect_drift_with(
        &state,
        &resolver([provider.clone()]),
        &ctx_for(&fs),
        &values(SET).values,
    );
    let found: Vec<(&str, DriftKind)> = drift
        .items
        .iter()
        .map(|i| (i.label.as_str(), i.kind))
        .collect();
    assert_eq!(found, [("channels/support", DriftKind::Changed)]);
}

#[test]
fn still_matches_a_placeholder_it_writes_as_it_is() {
    // A reference to a variable the resource doesn't hold, written as `${NAME}` on purpose.
    let provider = fake()
        .with_capabilities(every_channel_feature())
        .materializing()
        .with_render(|a| {
            vec![Resource {
                id: ID.into(),
                label: "channels/support".into(),
                content: format!(
                    "{}\nref=${{GITHUB_TOKEN}}\n",
                    a.vars["SLACK_BOT_TOKEN"].expose()
                ),
                channel: Some("support".into()),
                uploads: Vec::new(),
            }]
        })
        .arc();
    let (dir, agents) = resolved(CONFIG, provider.clone());
    let fs = MemoryFs::new();
    let first = plan(&agents, &State::empty(), &provider, &fs, &values(SET));
    let state = apply_plan(
        &first,
        &State::empty(),
        dir.path(),
        &resolver([provider.clone()]),
        &ctx_for(&fs),
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        plan(&agents, &state, &provider, &fs, &values(SET)),
        Plan::default()
    );
    let drift = detect_drift_with(
        &state,
        &resolver([provider.clone()]),
        &ctx_for(&fs),
        &values(SET).values,
    );
    assert_eq!(drift.items, vec![]);
}

/// Reports what `inspect` sees: `vars` and `env_present`.
struct Looking(Mutex<Vec<String>>);

impl Provider for Looking {
    fn name(&self) -> &str {
        "fake"
    }
    fn capabilities(&self) -> Capabilities {
        every_channel_feature()
    }
    fn env_presence(&self) -> Vec<String> {
        vec!["SLACK_BOT_TOKEN".into(), "SLACK_SOCKET".into()]
    }
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        agent
            .channels
            .iter()
            .flat_map(|c| c.secret_vars())
            .map(String::from)
            .collect()
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(vec![Resource {
            id: format!("mem:/{}/c", agent.name),
            label: "c".into(),
            content: agent.vars.values().map(|v| v.expose()).collect(),
            channel: Some("support".into()),
            uploads: Vec::new(),
        }])
    }
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        let vars: Vec<String> = agent
            .vars
            .iter()
            .map(|(k, v)| format!("{k}={}", v.expose()))
            .collect();
        self.0
            .lock()
            .unwrap()
            .push(format!("{} | {:?}", vars.join(" "), ctx.env_present));
        Ok(Vec::new())
    }
    fn read(&self, _id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
}

#[test]
fn shows_inspect_the_values_it_has_and_hides_escadres_own_inputs() {
    let looking = Arc::new(Looking(Mutex::new(Vec::new())));
    let provider: Arc<dyn Provider> = looking.clone();
    let (_dir, agents) = resolved(CONFIG, provider.clone());
    let fs = MemoryFs::new();
    let local = ProviderContext {
        fs: &fs,
        home: "/home/test".into(),
        env: BTreeMap::from([("SLACK_BOT_TOKEN".to_string(), "xoxb-1-example".to_string())]),
        env_present: BTreeSet::from(["SLACK_SOCKET".to_string()]),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    let inputs = values(&SET[..1]);
    let out = compute_plan_with(
        &agents,
        &State::empty(),
        &resolver([provider.clone()]),
        &local,
        &inputs,
    );
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        *looking.0.lock().unwrap(),
        [r#"SLACK_APP_TOKEN=${SLACK_APP_TOKEN} SLACK_BOT_TOKEN=xoxb-1-example | {"SLACK_SOCKET"}"#]
    );
    // Not every value is set: nothing to write yet.
    assert_eq!(out.plan.changes[0].resources[0].values, None);
}

/// `listener()`, reporting the `env_present` of each call that reaches a host.
struct Sensing {
    inner: Arc<dyn Provider>,
    seen: Mutex<Vec<String>>,
}

impl Sensing {
    fn note(&self, method: &str, ctx: &ProviderContext) {
        self.seen
            .lock()
            .unwrap()
            .push(format!("{method} {:?}", ctx.env_present));
    }
}

impl Provider for Sensing {
    fn name(&self) -> &str {
        "fake"
    }
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn env_presence(&self) -> Vec<String> {
        vec!["SLACK_BOT_TOKEN".into(), "SLACK_SOCKET".into()]
    }
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        self.inner.materializes(agent)
    }
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        self.inner.check(agent)
    }
    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        self.inner.render(agent, host)
    }
    fn inspect(&self, _agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        self.note("inspect", ctx);
        Ok(Vec::new())
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        self.note("read", ctx);
        self.inner.read(id, ctx)
    }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        self.note("write", ctx);
        self.inner.write(resource, ctx)
    }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        self.note("remove", ctx);
        self.inner.remove(id, ctx)
    }
}

#[test]
fn shows_every_call_on_this_machine_the_same_names_present() {
    let sensing = Arc::new(Sensing {
        inner: listener().arc(),
        seen: Mutex::new(Vec::new()),
    });
    let provider: Arc<dyn Provider> = sensing.clone();
    let providers = resolver([provider.clone()]);
    let (dir, agents) = resolved(CONFIG, provider);
    let fs = MemoryFs::new();
    // SLACK_BOT_TOKEN is set here for Escadre to resolve: not a setting of this machine.
    let local = ProviderContext {
        fs: &fs,
        home: "/home/test".into(),
        env: BTreeMap::from([("SLACK_BOT_TOKEN".to_string(), "xoxb-1-example".to_string())]),
        env_present: BTreeSet::from(["SLACK_SOCKET".to_string()]),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    let out = compute_plan_with(&agents, &State::empty(), &providers, &local, &values(SET));
    let state = apply_plan(
        &out.plan,
        &State::empty(),
        dir.path(),
        &providers,
        &local,
        &mut |_| {},
    )
    .unwrap();
    let drift = detect_drift_with(&state, &providers, &local, &values(SET).values);
    assert_eq!(drift.items, vec![]);
    let gone = compute_plan_with(&[], &state, &providers, &local, &PlanInputs::default());
    apply_plan(
        &gone.plan,
        &state,
        dir.path(),
        &providers,
        &local,
        &mut |_| {},
    )
    .unwrap();
    let seen = sensing.seen.lock().unwrap().clone();
    let methods: BTreeSet<&str> = seen
        .iter()
        .filter_map(|s| s.split_once(' ').map(|(m, _)| m))
        .collect();
    assert_eq!(
        methods,
        BTreeSet::from(["inspect", "read", "write", "remove"])
    );
    let other: Vec<&String> = seen
        .iter()
        .filter(|s| !s.ends_with(r#" {"SLACK_SOCKET"}"#))
        .collect();
    assert_eq!(other, Vec::<&String>::new());
}

#[test]
fn never_shows_a_value_in_debug_output_or_json() {
    let (_dir, agents, provider, fs, state) = applied();
    fs.set(
        ID,
        "SLACK_BOT_TOKEN=xoxb-2-rotated\nSLACK_APP_TOKEN=xapp-1-example\n",
    );
    let inputs = values(SET);
    let plan = plan(&agents, &state, &provider, &fs, &inputs);
    assert_eq!(
        plan.changes[0].resources[0].values.as_deref(),
        Some(WRITTEN)
    );
    let debug = format!("{plan:?}");
    let shown = [
        ("the plan's Debug", debug.clone()),
        ("the inputs' Debug", format!("{inputs:?}")),
        ("the JSON", serde_json::to_string(&plan.changes).unwrap()),
    ];
    for (what, text) in &shown {
        for (name, value) in SET {
            assert!(!text.contains(value), "{what} shows the value of {name}");
        }
    }
    assert!(debug.contains(&format!("values: Some(<{} bytes>)", WRITTEN.len())));
    assert_eq!(
        format!("{inputs:?}"),
        r#"PlanInputs { values: ["SLACK_APP_TOKEN", "SLACK_BOT_TOKEN"], refuse_handovers: false, for_apply: true, config: None }"#
    );
}

/// `listener()`, noting the variables `materializes` and `unmanaged_fix` are given.
struct Noting {
    inner: Arc<dyn Provider>,
    fails: bool,
    seen: Mutex<Vec<String>>,
}

impl Noting {
    fn note(&self, method: &str, agent: &AgentSpec, more: &str) {
        let vars: Vec<String> = agent
            .vars
            .iter()
            .map(|(k, v)| format!("{k}={}", v.expose()))
            .collect();
        self.seen
            .lock()
            .unwrap()
            .push(format!("{method}: {}{more}", vars.join(" ")));
    }
}

impl Provider for Noting {
    fn name(&self) -> &str {
        "fake"
    }
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        self.note("materializes", agent, "");
        self.inner.materializes(agent)
    }
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        self.inner.check(agent)
    }
    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        self.inner.render(agent, host)
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        self.inner.read(id, ctx)
    }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        self.inner.write(resource, ctx)
    }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        self.inner.remove(id, ctx)
    }
    fn unmanaged_fix(&self, agent: &AgentSpec, resource: &Resource) -> Result<Option<String>> {
        self.note("unmanaged_fix", agent, &format!(" | {}", resource.content));
        if self.fails {
            return Err(Error::Message("can't tell who wrote it".into()));
        }
        Ok(Some("free it".into()))
    }
}

#[test]
fn sends_no_value_to_materializes_or_unmanaged_fix() {
    let unmanaged = |fails: bool| {
        let noting = Arc::new(Noting {
            inner: listener().arc(),
            fails,
            seen: Mutex::new(Vec::new()),
        });
        let provider: Arc<dyn Provider> = noting.clone();
        let (_dir, agents) = resolved(CONFIG, provider.clone());
        // A bot file Escadre didn't write.
        let fs = MemoryFs::new();
        fs.set(ID, WRITTEN);
        let out = compute_plan_with(
            &agents,
            &State::empty(),
            &resolver([provider.clone()]),
            &ctx_for(&fs),
            &values(SET),
        );
        let seen = noting.seen.lock().unwrap().clone();
        // Either way the agent is blocked: not even its role is created.
        assert_eq!(out.plan.changes, vec![]);
        (out.diagnostics, seen)
    };
    let seen = [
        "materializes: ".to_string(),
        format!(
            "unmanaged_fix: SLACK_APP_TOKEN=${{SLACK_APP_TOKEN}} SLACK_BOT_TOKEN=${{SLACK_BOT_TOKEN}} | {PLACEHOLDERS}"
        ),
    ];
    assert_eq!(
        unmanaged(false),
        (
            vec![
                Diagnostic::error(
                    "resource/unmanaged",
                    "channels/support already exists and isn't managed by Escadre"
                )
                .with_fix("free it")
                .with_agent("support")
                .with_path(vec!["agents".into(), "support".into()])
            ],
            seen.to_vec()
        )
    );
    assert_eq!(
        unmanaged(true),
        (
            vec![
                Diagnostic::error("provider/failed", "can't tell who wrote it")
                    .with_agent("support")
            ],
            seen.to_vec()
        )
    );
}

#[test]
fn refuses_a_provider_whose_resources_change_with_the_values() {
    let provider = fake()
        .with_capabilities(every_channel_feature())
        .materializing()
        .with_render(|a| {
            let placeholders = a.vars.values().all(|v| v.is_placeholder());
            vec![Resource {
                id: format!("mem:/{}/{}", a.name, if placeholders { "a" } else { "b" }),
                label: "bot".into(),
                content: String::new(),
                channel: Some("support".into()),
                uploads: Vec::new(),
            }]
        })
        .arc();
    let (_dir, agents) = resolved(CONFIG, provider.clone());
    let fs = MemoryFs::new();
    let plan = |inputs: &PlanInputs| {
        compute_plan_with(
            &agents,
            &State::empty(),
            &resolver([provider.clone()]),
            &ctx_for(&fs),
            inputs,
        )
        .diagnostics
    };
    assert_eq!(plan(&values(&SET[..1])), vec![]);
    assert_eq!(
        plan(&values(SET)),
        vec![
            Diagnostic::error(
                "provider/failed",
                "fake renders different resources once secret values are set"
            )
            .with_agent("support")
        ]
    );
}

const ON_OPS: &str = "targets:\n  ops:\n    hosts: [ops-1.internal]\nchannels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  support:\n    provider: fake\n    on: ops\n    workspace: ~/agents/support\n    role: ./role.md\n    listens: [support]\n";

#[test]
fn writes_the_values_on_a_host() {
    let provider = listener().arc();
    let (dir, agents) = resolved(ON_OPS, provider.clone());
    let hosts = MemoryHosts::new(&["ops-1.internal"]);
    let compute = |state: &State| {
        let out = compute_plan_with(
            &agents,
            state,
            &resolver([provider.clone()]),
            &hosts,
            &values(SET),
        );
        assert_eq!(out.diagnostics, vec![]);
        out.plan
    };
    let state = apply_plan(
        &compute(&State::empty()),
        &State::empty(),
        dir.path(),
        &resolver([provider.clone()]),
        &hosts,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(hosts.fs.files()[ID], WRITTEN);
    let resource = &state.agents["support"].resources[&format!("ssh://ops-1.internal/{ID}")];
    assert_eq!(resource.host.as_deref(), Some("ops-1.internal"));
    assert_eq!(resource.hash, hash_content(PLACEHOLDERS));
    assert_eq!(resource.bot.as_deref(), Some("SLACK_BOT_TOKEN"));
    assert_eq!(resource.vars, ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"]);
    assert_eq!(compute(&state).changes, vec![]);
}

#[test]
fn checks_what_a_provider_marks_on_each_host() {
    let provider = fake()
        .with_capabilities(every_channel_feature())
        .materializing()
        .with_host_render(|a, host| {
            vec![Resource {
                id: format!("mem:{}/{}", host.home, a.name),
                label: "bot".into(),
                content: String::new(),
                channel: Some("elsewhere".into()),
                uploads: Vec::new(),
            }]
        })
        .arc();
    let (_dir, agents) = resolved(ON_OPS, provider.clone());
    let out = compute_plan_with(
        &agents,
        &State::empty(),
        &resolver([provider.clone()]),
        &MemoryHosts::new(&["ops-1.internal"]),
        &values(SET),
    );
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "provider/bad-channel-resource",
                "fake marked bot with channel elsewhere, which support doesn't listen to"
            )
            .with_agent("support")
            .with_host("ops-1.internal")
        ]
    );
    assert_eq!(out.plan.changes, vec![]);
}

#[test]
fn never_renders_values_for_a_plan() {
    // Whether each render got only placeholders.
    let renders: Arc<Mutex<Vec<bool>>> = Arc::default();
    let seen = renders.clone();
    let provider = fake()
        .with_capabilities(every_channel_feature())
        .materializing()
        .with_render(move |a| {
            seen.lock()
                .unwrap()
                .push(a.vars.values().all(|v| v.is_placeholder()));
            vec![Resource {
                id: format!("mem:/{}/bot", a.name),
                label: "bot".into(),
                content: a.vars.values().map(|v| v.expose()).collect(),
                channel: Some("support".into()),
                uploads: Vec::new(),
            }]
        })
        .arc();
    let (_dir, agents) = resolved(CONFIG, provider.clone());
    assert_eq!(*renders.lock().unwrap(), [true]);
    let inputs = PlanInputs {
        values: SET
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..PlanInputs::default()
    };
    let fs = MemoryFs::new();
    let plan = plan(&agents, &State::empty(), &provider, &fs, &inputs);
    assert_eq!(*renders.lock().unwrap(), [true], "a plan rendered values");
    assert_eq!(plan.changes[0].resources[0].values, None);
}
