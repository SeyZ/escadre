//! `plan --offline` (M9 spec §6.2, §6.3): `escadre.yaml` against the recorded state only, with
//! providers that may only be checked and hosts that can't be reached. Records are written by
//! hand, their `inputs` computed by `inputs` from the config they were applied with.

mod common;

use std::panic::AssertUnwindSafe;
use std::sync::Arc;

use common::{CLOUD, FakeResolver, every_channel_feature, resolver, test_host, write_fixture};
use escadre_core::{
    AgentAction, AgentState, Audience, Hosts, LoadedConfig, PlanInputs, PlanMode, PlanOutput,
    Released, Render, ResolvedAgent, ResourceState, RetiringState, RightsState, State,
    compute_plan_with, hash_content, inputs, load_config, located_id, render_plan, resolve_config,
    resolve_config_with,
};
use escadre_provider::{
    AgentSpec, Capabilities, Diagnostic, Error, HostInfo, Probe, Provider, ProviderContext,
    Resource, Result,
};
use indexmap::IndexMap;
use tempfile::TempDir;

/// A provider that may only be checked: `inspect`, `render`, `read`, `write` and `remove` panic.
/// Its channel agents materialize their channels' secrets, as a channel provider's do. It can't
/// name `jammed`'s gateway.
struct Sealed {
    name: &'static str,
    capabilities: Capabilities,
}

impl Provider for Sealed {
    fn name(&self) -> &str {
        self.name
    }
    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        let vars = agent.channels.iter().flat_map(|c| c.secret_vars());
        vars.map(str::to_string).collect()
    }
    fn gateway_name(&self, agent: &str) -> Result<Option<String>> {
        if agent == "jammed" {
            return Err(Error::Message(format!(
                "{} can't name {agent}'s gateway",
                self.name
            )));
        }
        Ok(None)
    }
    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        panic!("{} rendered {}", self.name, agent.name)
    }
    fn inspect(&self, agent: &AgentSpec, _ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        panic!("{} inspected {}", self.name, agent.name)
    }
    fn read(&self, id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        panic!("{} read {id}", self.name)
    }
    fn write(&self, resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        panic!("{} wrote {}", self.name, resource.id)
    }
    fn remove(&self, id: &str, _ctx: &ProviderContext) -> Result<()> {
        panic!("{} removed {id}", self.name)
    }
}

/// Hosts that panic when asked for anything: this machine, a host, an account or a probe.
struct Unreachable;

impl Hosts for Unreachable {
    fn context(
        &self,
        host: Option<&str>,
        _env_keys: &[String],
        _presence_keys: &[String],
    ) -> Result<ProviderContext<'_>> {
        panic!("reached {}", host.unwrap_or("this machine"))
    }
    fn account(&self, provider: &str, key_var: &str) -> Result<ProviderContext<'_>> {
        panic!("reached the {provider} account in {key_var}")
    }
    fn probe(&self, host: Option<&str>) -> Result<Box<dyn Probe + '_>> {
        panic!("probed {}", host.unwrap_or("this machine"))
    }
}

/// `sealed` and `other`, with every channel feature, and `cloud`, an API provider (`CLOUD`).
fn sealed() -> FakeResolver {
    let provider =
        |name, capabilities| Arc::new(Sealed { name, capabilities }) as Arc<dyn Provider>;
    resolver([
        provider("sealed", every_channel_feature()),
        provider("other", every_channel_feature()),
        provider("cloud", Capabilities::default()),
    ])
    .with_api(CLOUD)
}

const ROLE: &str = "Review pull requests.\n";
const SKILL: &str = "---\nname: review\n---\n\nRead the diff.\n";

/// `reviewer` on `sealed` with every input key set, on `ops`, listening to `support`.
const CONFIG: &str = r#"targets:
  ops:
    hosts: [ops-1.internal]
  edge:
    hosts: [edge-1.internal]

tools:
  github:
    command: npx
    env:
      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}

channels:
  support:
    type: slack
    token: ${SLACK_BOT_TOKEN}
    app_token: ${SLACK_APP_TOKEN}
    users: [U024BE7LH]

agents:
  reviewer:
    provider: sealed
    owner: "@alice"
    on: ops
    model: opus
    workspace: ~/agents/reviewer
    role: ./roles/reviewer.md
    skills: [./skills/review]
    tools: [github]
    budget: 50usd/month
    listens: [support]
    rights:
      allow: [files.read]
"#;

const OFFLINE: &str = "  Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.\n";

/// A project with `reviewer`'s role and skill.
struct Project {
    dir: TempDir,
}

impl Project {
    fn new() -> Project {
        Project {
            dir: write_fixture(&[
                ("roles/reviewer.md", ROLE),
                ("roles/notes.md", "Take notes.\n"),
                ("skills/review/SKILL.md", SKILL),
            ]),
        }
    }

    fn write(&self, path: &str, content: &str) {
        std::fs::write(self.dir.path().join(path), content).unwrap();
    }

    fn configure(&self, yaml: &str) -> LoadedConfig {
        self.write("escadre.yaml", yaml);
        let loaded = load_config(&self.dir.path().join("escadre.yaml"), "escadre.yaml");
        assert_eq!(loaded.diagnostics, vec![]);
        loaded.config.unwrap()
    }

    /// `yaml` resolved without rendering, with no diagnostic.
    fn resolve(&self, yaml: &str) -> (LoadedConfig, Vec<ResolvedAgent>) {
        let config = self.configure(yaml);
        let resolution = resolve_config_with(&config, &sealed(), &test_host(), Render::No);
        assert_eq!(resolution.all_diagnostics(), vec![]);
        (config, resolution.agents)
    }

    /// The state an apply of `yaml` records: each agent's provider, target, owner, audience,
    /// rights, `listens` and inputs, and with `bots` a channel resource per channel it listens
    /// to, at its host, holding that channel's bot.
    fn recorded(&self, yaml: &str, bots: bool) -> State {
        let (config, agents) = self.resolve(yaml);
        let mut state = State::empty();
        for agent in &agents {
            let host = agent
                .target
                .as_ref()
                .and_then(|t| t.hosts.first())
                .map(|h| h.key.clone());
            let mut resources = IndexMap::new();
            for channel in agent.spec.channels.iter().filter(|_| bots) {
                let id = format!("mem:/{}/channels/{}", agent.spec.name, channel.name());
                resources.insert(
                    located_id(host.as_deref(), &id),
                    ResourceState {
                        label: format!("channels/{}", channel.name()),
                        host: host.clone(),
                        channel: Some(channel.name().to_string()),
                        bot: Some(channel.bot().to_string()),
                        vars: channel
                            .secret_vars()
                            .iter()
                            .map(|v| v.to_string())
                            .collect(),
                        hash: hash_content("bots"),
                        ..ResourceState::default()
                    },
                );
            }
            let record = AgentState {
                provider: agent.spec.provider.clone(),
                target: agent.target.as_ref().map(|t| t.name.clone()),
                workspace: None,
                owner: agent.owner.clone(),
                audience: agent.audience,
                rights: RightsState::from_rights(&agent.spec.rights),
                listens: agent
                    .spec
                    .channels
                    .iter()
                    .map(|c| c.name().into())
                    .collect(),
                inputs: inputs(agent, &config, &sealed()),
                resources,
                retiring: None,
            };
            state.agents.insert(agent.spec.name.clone(), record);
        }
        state
    }

    /// The offline plan of `yaml` against `state`, through hosts that can't be reached.
    fn offline(&self, yaml: &str, state: &State) -> PlanOutput {
        let (config, agents) = self.resolve(yaml);
        let inputs = PlanInputs {
            mode: PlanMode::Offline,
            config: Some(&config),
            ..PlanInputs::default()
        };
        compute_plan_with(&agents, state, &sealed(), &Unreachable, &inputs)
    }
}

fn text(out: &PlanOutput) -> String {
    render_plan(&out.plan, false, "escadre.yaml")
}

/// Every diagnostic message of `out`, its channel ones first.
fn messages(out: &PlanOutput) -> Vec<String> {
    let all = out.channel_diagnostics.iter().chain(&out.diagnostics);
    all.map(|d| d.message.clone()).collect()
}

#[test]
fn plans_with_providers_that_can_only_be_checked_and_hosts_that_cant_be_reached() {
    let p = Project::new();
    let notes = "  notes:\n    provider: sealed\n    owner: \"@bob\"\n    workspace: ./notes\n    role: ./roles/notes.md\n";
    let researcher = "  researcher:\n    provider: cloud\n    owner: \"@acme/research\"\n    role: ./roles/notes.md\n    rights:\n      allow: [web.search]\n";
    let before = format!("{CONFIG}{notes}{researcher}");
    let state = p.recorded(&before, true);

    // Resolving renders local agents; resolving with `Render::No` doesn't.
    let config = p.configure(&before);
    let rendered = std::panic::catch_unwind(AssertUnwindSafe(|| {
        resolve_config(&config, &sealed(), &test_host())
    }));
    assert!(rendered.is_err(), "resolve_config didn't render notes");
    let (_, agents) = p.resolve(&before);
    assert_eq!(agents.len(), 3);
    assert!(agents.iter().all(|a| a.resources.is_empty()));

    // A pull request: a new role for reviewer, notes removed, a right for researcher, and
    // triager added.
    p.write("roles/reviewer.md", "Review pull requests, kindly.\n");
    let triager = "  triager:\n    provider: sealed\n    owner: bob@acme.com\n    workspace: ./triager\n    role: ./roles/notes.md\n";
    let after = format!(
        "{CONFIG}{}{triager}",
        researcher.replace("[web.search]", "[web.search, web.fetch]")
    );
    let out = p.offline(&after, &state);
    assert_eq!(messages(&out), Vec::<String>::new());
    assert_eq!(out.plan.mode, PlanMode::Offline);
    assert!(out.plan.refresh.is_empty());
    assert!(out.plan.changes.iter().all(|c| c.resources.is_empty()));
    assert_eq!(
        text(&out),
        format!(
            "
  ~ reviewer    sealed  update  on ops  owned by @alice
      ~ role
  ~ researcher  cloud   update  owned by @acme/research
      + allow  web.fetch
  + triager     sealed  create  owned by bob@acme.com
  - notes       sealed  destroy  owned by @bob

  1 to create, 2 to update, 1 to destroy
{OFFLINE}"
        )
    );
}

#[test]
fn gives_one_input_line_for_each_input_that_alone_changes() {
    type Edit = Box<dyn Fn(&Project) -> String>;
    let replace = |from: &'static str, to: &'static str| -> Edit {
        Box::new(move |_| CONFIG.replace(from, to))
    };
    let rewrite = |path: &'static str, content: &'static str| -> Edit {
        Box::new(move |p| {
            p.write(path, content);
            CONFIG.to_string()
        })
    };
    let cases: Vec<(&str, Edit)> = vec![
        ("model", replace("model: opus", "model: sonnet")),
        ("workspace", replace("~/agents/reviewer", "~/agents/review")),
        ("role", rewrite("roles/reviewer.md", "Review carefully.\n")),
        (
            "skills",
            rewrite("skills/review/SKILL.md", "Read the diff twice.\n"),
        ),
        ("tools", replace("command: npx", "command: uvx")),
        ("channels", replace("[U024BE7LH]", "[U0G9QF9C6]")),
        ("budget", replace("50usd/month", "60usd/month")),
        ("hosts", replace("[ops-1.internal]", "[ops-2.internal]")),
    ];
    assert_eq!(
        cases.iter().map(|(key, _)| *key).collect::<Vec<_>>(),
        escadre_core::INPUT_KEYS
    );
    for (key, edit) in cases {
        let p = Project::new();
        let state = p.recorded(CONFIG, false);
        let out = p.offline(&edit(&p), &state);
        assert_eq!(messages(&out), Vec::<String>::new(), "{key}");
        let change = &out.plan.changes[0];
        assert_eq!(
            (change.inputs.clone(), change.inputs_recorded),
            (vec![key.to_string()], true)
        );
        assert_eq!(
            text(&out),
            format!(
                "\n  ~ reviewer  sealed  update  on ops  owned by @alice\n      ~ {key}\n\n  1 to update\n{OFFLINE}"
            )
        );
    }

    // Two at once, in INPUT_KEYS order whatever the edit order.
    let p = Project::new();
    let state = p.recorded(CONFIG, false);
    p.write("roles/reviewer.md", "Review carefully.\n");
    let out = p.offline(&CONFIG.replace("model: opus", "model: sonnet"), &state);
    assert_eq!(out.plan.changes[0].inputs, ["model", "role"]);
    assert_eq!(
        text(&out),
        format!(
            "\n  ~ reviewer  sealed  update  on ops  owned by @alice\n      ~ model\n      ~ role\n\n  1 to update\n{OFFLINE}"
        )
    );
}

#[test]
fn counts_an_input_key_the_record_lacks_as_changed() {
    let p = Project::new();
    let mut state = p.recorded(CONFIG, false);
    let record = state.agents.get_mut("reviewer").unwrap();
    record.inputs.shift_remove("budget");
    // A key a newer Escadre wrote can't be compared, and isn't shown.
    record
        .inputs
        .insert("schedule".into(), hash_content("later"));
    let out = p.offline(CONFIG, &state);
    assert_eq!(out.plan.changes[0].inputs, ["budget"]);
}

#[test]
fn says_inputs_werent_recorded_for_a_record_without_them() {
    let p = Project::new();
    let mut state = p.recorded(CONFIG, false);
    let record = state.agents.get_mut("reviewer").unwrap();
    record.inputs.clear();
    record.rights.allow.clear();
    // Whatever changed in the config, nothing can be compared.
    p.write("roles/reviewer.md", "Review carefully.\n");
    let out = p.offline(CONFIG, &state);
    let change = &out.plan.changes[0];
    assert_eq!(
        (change.inputs.is_empty(), change.inputs_recorded),
        (true, false)
    );
    assert_eq!(
        text(&out),
        format!(
            "
  ~ reviewer  sealed  update  on ops  owned by @alice
      + allow  files.read
      ? inputs  (not recorded by the last apply)

  1 to update
{OFFLINE}"
        )
    );
    // A create and a destroy have no record's inputs to speak of.
    let out = p.offline(&CONFIG.replace("  reviewer:", "  checker:"), &state);
    assert_eq!(
        out.plan
            .changes
            .iter()
            .map(|c| (c.agent.as_str(), c.action, c.inputs_recorded))
            .collect::<Vec<_>>(),
        [
            ("checker", AgentAction::Create, true),
            ("reviewer", AgentAction::Destroy, true)
        ]
    );
}

#[test]
fn updates_when_the_target_rights_listens_owner_or_audience_differ() {
    type Edit = fn(&mut AgentState);
    let cases: [(Edit, &str); 5] = [
        (|r| r.target = Some("edge".into()), ""),
        (|r| r.rights.allow.clear(), "      + allow  files.read\n"),
        (|r| r.listens.clear(), "      + listens  support\n"),
        (
            |r| r.owner = Some("@bob".into()),
            "      ~ owner  @alice  (was @bob)\n",
        ),
        (
            |r| r.audience = Audience::Private,
            "      ~ audience  shared  (was private)\n",
        ),
    ];
    let p = Project::new();
    let state = p.recorded(CONFIG, false);
    assert_eq!(
        text(&p.offline(CONFIG, &state)),
        format!("\n  No changes. escadre.yaml matches the recorded state.\n{OFFLINE}")
    );
    for (edit, lines) in cases {
        let mut state = state.clone();
        edit(state.agents.get_mut("reviewer").unwrap());
        assert_eq!(
            text(&p.offline(CONFIG, &state)),
            format!(
                "\n  ~ reviewer  sealed  update  on ops  owned by @alice\n{lines}\n  1 to update\n{OFFLINE}"
            )
        );
    }
}

/// `support` and `helper` on `sealed`, both on `ops`; `support` listens to `support`.
const HOLDER: &str = r#"targets:
  ops:
    hosts: [ops-1.internal]
  edge:
    hosts: [edge-1.internal]

channels:
  support:
    type: slack
    token: ${SLACK_BOT_TOKEN}
    app_token: ${SLACK_APP_TOKEN}

agents:
  support:
    provider: sealed
    on: ops
    workspace: ~/agents/support
    role: ./roles/notes.md
    listens: [support]
  helper:
    provider: sealed
    on: ops
    workspace: ~/agents/helper
    role: ./roles/notes.md
"#;

#[test]
fn finds_a_handover_by_agent_target_host_and_channel_name() {
    let p = Project::new();
    let state = p.recorded(HOLDER, true);
    let held =
        "the bot behind {c} (SLACK_BOT_TOKEN) is held by support on sealed at ops-1.internal";
    let message = |channel: &str| held.replace("{c}", channel);
    let from = "(handover from support on sealed at ops-1.internal)";

    // The same agent, provider, target, host and channel: no handover, whatever its files.
    let out = p.offline(HOLDER, &state);
    assert_eq!((out.plan.changes.len(), messages(&out)), (0, vec![]));

    // Another agent.
    let moved = HOLDER.replace("    listens: [support]\n", "").replace(
        "~/agents/helper\n    role: ./roles/notes.md\n",
        "~/agents/helper\n    role: ./roles/notes.md\n    listens: [support]\n",
    );
    let out = p.offline(&moved, &state);
    assert_eq!(messages(&out), [message("support")]);
    // Located at the channel, as online.
    let at = out.channel_diagnostics[0]
        .location
        .as_ref()
        .map(|l| (l.line, l.col));
    assert_eq!(at, Some((8, 3)));
    assert!(text(&out).contains(&format!(
        "  ~ support  sealed  update  on ops\n      - listens  support\n      ~ channels\n  ~ helper   sealed  update  on ops\n      + listens  support  {from}\n      ~ channels\n"
    )), "{}", text(&out));

    // Another target, another host of the same target, another provider.
    let edge = HOLDER.replacen("    on: ops\n", "    on: edge\n", 1);
    let host = HOLDER.replace("[ops-1.internal]", "[ops-2.internal]");
    let other = HOLDER.replacen("provider: sealed", "provider: other", 1);
    for (config, line) in [
        (
            edge,
            "  ~ support  sealed  update  on edge\n      ~ listens  support",
        ),
        (
            host,
            "  ~ support  sealed  update  on ops\n      ~ listens  support",
        ),
        (
            other,
            "  + support  other   create  on ops\n      ~ listens  support",
        ),
    ] {
        let out = p.offline(&config, &state);
        assert_eq!(messages(&out), [message("support")], "{config}");
        assert!(
            text(&out).contains(&format!("{line}  {from}\n")),
            "{}",
            text(&out)
        );
    }

    // Another channel name for the same bot.
    let renamed = HOLDER
        .replace("  support:\n    type", "  help:\n    type")
        .replace("[support]", "[help]");
    let out = p.offline(&renamed, &state);
    assert_eq!(messages(&out), [message("help")]);
    assert!(text(&out).contains(&format!(
        "  ~ support  sealed  update  on ops\n      - listens  support\n      + listens  help  {from}\n"
    )), "{}", text(&out));
}

/// `jammed` holds `support`'s bot and `keeper` `alerts`'s; `helper` listens to neither.
const JAMMED: &str = r#"targets:
  ops:
    hosts: [ops-1.internal]

channels:
  support:
    type: slack
    token: ${SLACK_BOT_TOKEN}
    app_token: ${SLACK_APP_TOKEN}
  alerts:
    type: slack
    token: ${ALERTS_BOT_TOKEN}
    app_token: ${ALERTS_APP_TOKEN}

agents:
  jammed:
    provider: sealed
    on: ops
    workspace: ~/agents/jammed
    role: ./roles/notes.md
    listens: [support]
  keeper:
    provider: sealed
    on: ops
    workspace: ~/agents/keeper
    role: ./roles/notes.md
    listens: [alerts]
  helper:
    provider: sealed
    on: ops
    workspace: ~/agents/helper
    role: ./roles/notes.md
    listens: []
"#;

#[test]
fn finds_a_handover_from_a_tombstone_and_keeps_both_sides_or_neither() {
    let p = Project::new();
    // An apply that stopped in phase 3 recorded `support` as the holder and kept the tombstone
    // of `helper`, which held the bot before: only the tombstone differs (DECISIONS 54).
    let mut state = p.recorded(HOLDER, true);
    state.released.push(Released {
        bot: "SLACK_BOT_TOKEN".into(),
        channel: "support".into(),
        agent: "helper".into(),
        provider: "sealed".into(),
        target: Some("ops".into()),
        host: Some("ops-1.internal".into()),
        files: vec!["mem:/helper/channels".into()],
    });
    let out = p.offline(HOLDER, &state);
    assert_eq!(
        messages(&out),
        [
            "the bot behind support (SLACK_BOT_TOKEN) is held by helper on sealed at ops-1.internal, removed earlier"
        ]
    );
    // As online, the warning alone: `support`'s record already says what the config does.
    assert_eq!(out.plan.changes, vec![]);

    // A holder whose provider can't name its gateway stops the handover on both sides, and
    // with `helper`, its other handover and that one's warning.
    let state = p.recorded(JAMMED, true);
    let moved = JAMMED
        .replace("    listens: [support]\n", "")
        .replace("    listens: [alerts]\n", "")
        .replace("    listens: []\n", "    listens: [support, alerts]\n");
    let out = p.offline(&moved, &state);
    assert_eq!(
        out.diagnostics,
        [
            Diagnostic::error("provider/failed", "sealed can't name jammed's gateway")
                .with_agent("jammed")
        ]
    );
    assert_eq!(out.channel_diagnostics, vec![]);
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(out.blocked, ["helper", "jammed", "keeper"]);
}

/// `reviewer` mid-switch: recorded on `other` with inputs from `yaml`, still retiring `sealed`.
fn mid_switch(p: &Project, yaml: &str) -> State {
    let mut state = p.recorded(&yaml.replace("provider: sealed", "provider: other"), false);
    let record = state.agents.get_mut("reviewer").unwrap();
    record.retiring = Some(RetiringState {
        provider: "sealed".into(),
        target: Some("ops".into()),
        resources: IndexMap::from([(
            "ssh://ops-1.internal/mem:/reviewer/role".to_string(),
            ResourceState {
                label: "role".into(),
                host: Some("ops-1.internal".into()),
                hash: hash_content(ROLE),
                ..ResourceState::default()
            },
        )]),
    });
    state
}

#[test]
fn resumes_a_retiring_record_as_a_switch() {
    let p = Project::new();

    // A switch: the new provider's create, diffed against the old record, then its destroy.
    let state = p.recorded(CONFIG, false);
    let switched = CONFIG
        .replace("provider: sealed", "provider: other")
        .replace("\"@alice\"", "\"@bob\"");
    let out = p.offline(&switched, &state);
    assert_eq!(
        messages(&out),
        ["check that opus is a model other knows: model ids differ between providers"]
    );
    assert_eq!(
        text(&out),
        format!(
            "
  + reviewer  other   create  on ops  owned by @bob
      ~ owner  @bob  (was @alice)
  - reviewer  sealed  destroy (after create)  on ops  owned by @alice

  1 to create, 1 to destroy
{OFFLINE}"
        )
    );

    // Stopped halfway, toward `other`: only the destroy is left.
    let state = mid_switch(&p, CONFIG);
    let toward = CONFIG.replace("provider: sealed", "provider: other");
    let out = p.offline(&toward, &state);
    // Its retiring record's files aren't read, so it lists none.
    assert_eq!(out.plan.changes[0].resources, vec![]);
    assert_eq!(
        text(&out),
        format!(
            "\n  - reviewer  sealed  destroy (after create)  on ops  owned by @alice\n\n  1 to destroy\n{OFFLINE}"
        )
    );

    // Back to `sealed` halfway: an update of the retiring record, and `other` goes.
    assert_eq!(
        text(&p.offline(CONFIG, &state)),
        format!(
            "
  ~ reviewer  sealed  update  on ops  owned by @alice
  - reviewer  other   destroy (after create)  on ops  owned by @alice

  1 to update, 1 to destroy
{OFFLINE}"
        )
    );

    // A third provider waits for that switch to finish.
    let cloud = CONFIG
        .replace("provider: sealed", "provider: cloud")
        .replace("    on: ops\n", "")
        .replace("    listens: [support]\n", "");
    let out = p.offline(&cloud, &state);
    assert_eq!(
        messages(&out),
        ["reviewer is still switching from sealed to other"]
    );
    assert_eq!(out.plan.changes, vec![]);
    assert_eq!(out.blocked, ["reviewer"]);
}

#[test]
fn destroys_what_the_config_drops_and_names_a_provider_that_isnt_available() {
    let p = Project::new();
    let mut state = p.recorded(CONFIG, true);
    let mut gone = state.agents["reviewer"].clone();
    gone.provider = "vanished".into();
    state.agents.insert("legacy".into(), gone);
    let out = p.offline("agents: {}\n", &state);
    assert_eq!(
        out.diagnostics,
        [Diagnostic::error(
            "provider/unavailable",
            "provider \"vanished\" isn't available for legacy"
        )
        .with_fix("install escadre-provider-vanished, or remove legacy from .escadre/state.json")
        .with_agent("legacy")]
    );
    let change = &out.plan.changes[0];
    assert_eq!(
        (change.agent.as_str(), change.action, change.resources.len()),
        ("reviewer", AgentAction::Destroy, 0)
    );
    assert_eq!(
        serde_json::to_value(change).unwrap()["resources"],
        serde_json::json!([])
    );
    // A destroy has no `listens` lines, whatever its record listened to.
    assert_eq!(change.listens, vec![]);

    // A switch whose retiring provider is gone stops there.
    let mut state = mid_switch(&p, CONFIG);
    state
        .agents
        .get_mut("reviewer")
        .unwrap()
        .retiring
        .as_mut()
        .unwrap()
        .provider = "vanished".into();
    let toward = CONFIG
        .replace("provider: sealed", "provider: other")
        .replace("[files.read]", "[files.read, web.search]");
    let out = p.offline(&toward, &state);
    assert_eq!(
        out.diagnostics
            .iter()
            .map(|d| (d.code.as_str(), d.fix.as_deref()))
            .collect::<Vec<_>>(),
        [(
            "provider/unavailable",
            Some(
                "install escadre-provider-vanished, or remove the retiring entry of reviewer from .escadre/state.json"
            )
        )]
    );
    assert_eq!(
        (out.plan.changes.len(), out.blocked.as_slice()),
        (0, &["reviewer".to_string()][..])
    );
}

#[test]
fn says_escadre_yaml_matches_the_recorded_state_when_nothing_differs() {
    let p = Project::new();
    let state = p.recorded(CONFIG, true);
    let out = p.offline(CONFIG, &state);
    assert_eq!((out.plan.changes.len(), messages(&out)), (0, vec![]));
    assert_eq!(
        text(&out),
        format!("\n  No changes. escadre.yaml matches the recorded state.\n{OFFLINE}")
    );
    assert_eq!(
        render_plan(&out.plan, true, "escadre.yaml"),
        "\n  No changes. escadre.yaml matches the recorded state.\n  \x1b[2mOffline: compared escadre.yaml with the recorded state only. No host, account or file was read.\x1b[22m\n"
    );
}

#[test]
fn colors_input_lines_yellow_and_the_missing_inputs_and_offline_lines_dim() {
    let p = Project::new();
    let yaml = "agents:\n  reviewer:\n    provider: sealed\n    owner: \"@alice\"\n    role: ./roles/reviewer.md\n  checker:\n    provider: sealed\n    role: ./roles/notes.md\n";
    let mut state = p.recorded(yaml, false);
    let reviewer = state.agents.get_mut("reviewer").unwrap();
    reviewer
        .inputs
        .insert("role".into(), hash_content("before"));
    state.agents.get_mut("checker").unwrap().inputs.clear();
    let out = p.offline(yaml, &state);
    assert_eq!(
        render_plan(&out.plan, true, "escadre.yaml"),
        "
  \x1b[33m~\x1b[39m reviewer  \x1b[2msealed\x1b[22m  update  owned by @alice
      \x1b[33m~\x1b[39m role
  \x1b[33m~\x1b[39m checker   \x1b[2msealed\x1b[22m  update
      \x1b[2m?\x1b[22m inputs  \x1b[2m(not recorded by the last apply)\x1b[22m

  2 to update
  \x1b[2mOffline: compared escadre.yaml with the recorded state only. No host, account or file was read.\x1b[22m
"
    );
}

#[test]
fn serializes_the_differing_inputs_and_inputs_recorded_in_json_order() {
    let p = Project::new();
    let mut state = p.recorded(CONFIG, false);
    let record = state.agents.get_mut("reviewer").unwrap();
    record.inputs.insert("role".into(), hash_content("before"));
    record.owner = None;
    let out = p.offline(CONFIG, &state);
    assert_eq!(
        serde_json::to_string_pretty(&out.plan.changes[0]).unwrap(),
        r#"{
  "agent": "reviewer",
  "provider": "sealed",
  "target": "ops",
  "owner": "@alice",
  "audience": "shared",
  "action": "update",
  "afterCreate": false,
  "ownership": [
    {
      "sign": "+",
      "key": "owner",
      "value": "@alice"
    }
  ],
  "inputs": [
    "role"
  ],
  "rights": [],
  "resources": []
}"#
    );
    state.agents.get_mut("reviewer").unwrap().inputs.clear();
    let out = p.offline(CONFIG, &state);
    let json = serde_json::to_string_pretty(&out.plan.changes[0]).unwrap();
    assert!(
        json.contains("  ],\n  \"inputsRecorded\": false,\n  \"rights\": [],\n"),
        "{json}"
    );
    // Online changes, and offline ones whose record has inputs, have neither field.
    let online = serde_json::to_value(escadre_core::AgentChange::default()).unwrap();
    assert!(online.get("inputs").is_none() && online.get("inputsRecorded").is_none());
}

#[test]
fn moves_an_api_agent_only_when_its_key_variable_changes() {
    let p = Project::new();
    let accounts = "targets:\n  team:\n    api_key: ${CLOUD_API_KEY}\n  lab:\n    api_key: ${CLOUD_API_KEY}\n  other:\n    api_key: ${OTHER_API_KEY}\n\n";
    let on = |target: &str| {
        format!(
            "{accounts}agents:\n  researcher:\n    provider: cloud\n    on: {target}\n    role: ./roles/notes.md\n"
        )
    };
    let state = p.recorded(&on("team"), false);
    // Another target naming the same key variable is the same account.
    let out = p.offline(&on("lab"), &state);
    assert_eq!(out.plan.changes, vec![]);
    let out = p.offline(&on("other"), &state);
    assert_eq!(
        text(&out),
        format!(
            "\n  ~ researcher  cloud  update  on other\n      ~ hosts\n\n  1 to update\n{OFFLINE}"
        )
    );
}
