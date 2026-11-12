//! Handovers in a plan (M4 spec §6.1, §6.2, §6.5): bots, holders, tombstones, `listens` lines and
//! the warnings around them, with two fake channel providers.

mod common;

use std::sync::Arc;

use common::{
    FakeProvider, MemoryHosts, config_path, every_channel_feature, fake, resolver, test_host,
    write_config,
};
use escadre_core::{
    AgentAction, LoadedConfig, PlanInputs, PlanOutput, Released, ResourceAction, State, apply_plan,
    compute_plan_with, load_config, render_plan, resolve_config,
};
use escadre_provider::{Diagnostic, Location, Provider, Resource};
use tempfile::TempDir;

/// A channel provider whose channel resources sit in one file per host (`$BOTS_FILE`, else
/// `~/bots`), keyed by channel name, like OpenClaw's accounts: `mem:<file>#/<channel>`.
pub fn bots(name: &str) -> FakeProvider {
    fake()
        .named(name)
        .with_capabilities(every_channel_feature())
        .materializing()
        .reading(&["BOTS_FILE"])
        .with_host_render(|agent, host| {
            let file = host
                .env
                .get("BOTS_FILE")
                .cloned()
                .unwrap_or_else(|| format!("{}/bots", host.home));
            let mut resources = vec![Resource {
                id: format!("mem:{}/{}/role", host.home, agent.name),
                label: "role".into(),
                content: agent.role.clone(),
                channel: None,
            }];
            for channel in &agent.channels {
                let mut content = format!("agent={}\n", agent.name);
                for name in channel.secret_vars() {
                    let value = agent.vars.get(name).map_or("", |v| v.expose());
                    content.push_str(&format!("{name}={value}\n"));
                }
                for user in channel.users() {
                    content.push_str(&format!("user={user}\n"));
                }
                resources.push(Resource {
                    id: format!("mem:{file}#/{}", channel.name()),
                    label: format!("bots ({})", channel.name()),
                    content,
                    channel: Some(channel.name().to_string()),
                });
            }
            resources
        })
}

pub const CHANNELS: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n";

pub fn agent(name: &str, provider: &str, listens: &str) -> String {
    format!("  {name}:\n    provider: {provider}\n    role: ./role.md\n    listens: [{listens}]\n")
}

/// One project: its config and state, `bots` and `relay`, and hosts sharing one `MemoryFs`.
pub struct Fleet {
    pub dir: TempDir,
    pub hosts: MemoryHosts,
    pub state: State,
    pub providers: Vec<Arc<dyn Provider>>,
}

pub const VALUES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
    ("ALERTS_BOT_TOKEN", "123456:example-token"),
    ("PAGER_BOT_TOKEN", "654321:example-token"),
];

impl Fleet {
    pub fn new(hosts: MemoryHosts) -> Fleet {
        Fleet {
            dir: write_config("agents: {}\n", &[("role.md", "Answer.\n")]),
            hosts,
            state: State::empty(),
            providers: vec![bots("bots").arc(), bots("relay").arc(), fake().arc()],
        }
    }

    pub fn configure(&self, yaml: &str) -> LoadedConfig {
        std::fs::write(config_path(&self.dir), yaml).unwrap();
        load_config(&config_path(&self.dir), "escadre.yaml")
            .config
            .unwrap()
    }

    /// Plans `yaml` with every value set; `refuse` is `apply` without `--handover`.
    pub fn plan(&self, yaml: &str, refuse: bool) -> PlanOutput {
        let config = self.configure(yaml);
        let resolution = resolve_config(&config, &resolver(self.providers.clone()), &test_host());
        assert_eq!(resolution.all_diagnostics(), vec![]);
        let inputs = PlanInputs {
            values: VALUES
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            refuse_handovers: refuse,
            config: Some(&config),
        };
        compute_plan_with(
            &resolution.agents,
            &self.state,
            &resolver(self.providers.clone()),
            &self.hosts,
            &inputs,
        )
    }

    /// Plans and applies `yaml`, which must have no errors.
    pub fn apply(&mut self, yaml: &str) -> PlanOutput {
        let out = self.plan(yaml, false);
        let errors: Vec<&Diagnostic> = out
            .diagnostics
            .iter()
            .chain(&out.channel_diagnostics)
            .filter(|d| d.is_error())
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        self.state = apply_plan(
            &out.plan,
            &self.state,
            self.dir.path(),
            &resolver(self.providers.clone()),
            &self.hosts,
            &mut |_| {},
        )
        .unwrap();
        out
    }
}

/// `code | message | fix | line:col`.
fn shown(diagnostics: &[Diagnostic]) -> Vec<String> {
    diagnostics
        .iter()
        .map(|d| {
            let at = d
                .location
                .as_ref()
                .map_or("-".into(), |l: &Location| format!("{}:{}", l.line, l.col));
            format!(
                "{} | {} | {} | {at}",
                d.code,
                d.message,
                d.fix.as_deref().unwrap_or("-")
            )
        })
        .collect()
}

fn text(out: &PlanOutput) -> String {
    render_plan(&out.plan, false, "escadre.yaml")
}

#[test]
fn binds_a_bot_nobody_held_without_a_handover() {
    let fleet = Fleet::new(MemoryHosts::new(&[]));
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}",
            agent("support", "bots", "support, alerts")
        ),
        true,
    );
    assert_eq!(out.channel_diagnostics, vec![]);
    assert_eq!(
        text(&out),
        "\n  + support  bots  create\n      + listens  support\n      + listens  alerts\n\n  1 to create\n"
    );
    assert_eq!(out.plan.changes[0].next_listens, ["support", "alerts"]);
}

#[test]
fn hands_a_bot_to_another_agent_in_either_config_order() {
    for oncall_first in [false, true] {
        let mut fleet = Fleet::new(MemoryHosts::new(&[]));
        let (support, oncall) = (
            agent("support", "bots", "support, alerts"),
            agent("oncall", "bots", ""),
        );
        fleet.apply(&format!("{CHANNELS}agents:\n{support}{oncall}"));
        let (support, oncall) = (
            agent("support", "bots", "support"),
            agent("oncall", "bots", "alerts"),
        );
        let agents = if oncall_first {
            format!("{oncall}{support}")
        } else {
            format!("{support}{oncall}")
        };
        let out = fleet.plan(&format!("{CHANNELS}agents:\n{agents}"), false);
        assert_eq!(
            out.diagnostics,
            vec![],
            "no resource/unmanaged for the bot's own file"
        );
        assert_eq!(
            shown(&out.channel_diagnostics),
            [
                "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on bots | stop the bots gateway for support, then run escadre apply --handover | 6:3"
            ]
        );
        assert_eq!(out.channel_diagnostics[0].agent, None);
        let support_lines =
            "  ~ support  bots  update\n      - listens  alerts\n      - bots (alerts)\n";
        let oncall_lines = "  ~ oncall   bots  update\n      + listens  alerts  (handover from support on bots)\n      + bots (alerts)\n";
        let expected = if oncall_first {
            format!("\n{oncall_lines}{support_lines}\n  2 to update\n")
        } else {
            format!("\n{support_lines}{oncall_lines}\n  2 to update\n")
        };
        assert_eq!(text(&out), expected);
        let refused = fleet.plan(&format!("{CHANNELS}agents:\n{agents}"), true);
        assert!(refused.channel_diagnostics[0].is_error());
    }
}

#[test]
fn hands_a_bot_over_when_the_agent_switches_provider() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "support, alerts")
    ));
    let out = fleet.plan(
        &format!("{CHANNELS}agents:\n{}", agent("support", "relay", "alerts")),
        false,
    );
    assert_eq!(
        text(&out),
        "\n  + support  relay  create\n      - listens  support\n      ~ listens  alerts  (handover from support on bots)\n  - support  bots   destroy (after create)\n\n  1 to create, 1 to destroy\n"
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/restart | support's gateway keeps answering on support until it restarts | restart the bots gateway for support right after apply | 2:3",
            "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on bots | stop the bots gateway for support, then run escadre apply --handover | 6:3",
        ]
    );
    let json = serde_json::to_value(&out.plan.changes[0]).unwrap();
    assert_eq!(
        json["listens"],
        serde_json::json!([
            { "sign": "-", "channel": "support" },
            { "sign": "~", "channel": "alerts", "handover": { "agent": "support", "provider": "bots", "released": false } }
        ])
    );
}

#[test]
fn hands_a_bot_over_when_the_agent_moves_to_another_host() {
    let mut fleet = Fleet::new(MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]));
    let on = |hosts: &str| {
        format!(
            "targets:\n  ci:\n    hosts: [{hosts}]\n{CHANNELS}agents:\n  support:\n    provider: bots\n    on: ci\n    role: ./role.md\n    listens: [alerts]\n"
        )
    };
    let local = format!("{CHANNELS}agents:\n{}", agent("support", "bots", "alerts"));
    fleet.apply(&local);
    let out = fleet.plan(&on("ci-1.internal"), false);
    assert_eq!(
        text(&out).lines().take(3).collect::<Vec<_>>().join("\n"),
        "\n  ~ support  bots  update  on ci\n      ~ listens  alerts  (handover from support on bots)"
    );
    fleet.apply(&on("ci-1.internal"));
    // The target's host replaced: removed from it, another added.
    let out = fleet.plan(&on("ci-2.internal"), false);
    assert_eq!(
        text(&out),
        "\n  ~ support  bots  update  on ci\n      ~ listens  alerts  (handover from support on bots at ci-1.internal)\n      + ci-2.internal:role\n      + ci-2.internal:bots (alerts)\n      - ci-1.internal:role\n      - ci-1.internal:bots (alerts)\n\n  1 to update\n"
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on bots at ci-1.internal | stop the bots gateway for support on ci-1.internal, then run escadre apply --handover | 9:3"
        ]
    );
    let json = serde_json::to_value(&out.plan.changes[0].listens).unwrap();
    assert_eq!(
        json[0]["handover"],
        serde_json::json!({ "agent": "support", "provider": "bots", "target": "ci", "host": "ci-1.internal", "released": false })
    );
}

#[test]
fn hands_a_bot_over_when_its_channel_is_renamed() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "alerts")
    ));
    let renamed = CHANNELS.replace("  alerts:", "  pager:");
    let out = fleet.plan(
        &format!("{renamed}agents:\n{}", agent("support", "bots", "pager")),
        false,
    );
    assert_eq!(
        text(&out),
        "\n  ~ support  bots  update\n      - listens  alerts\n      + listens  pager  (handover from support on bots)\n      + bots (pager)\n      - bots (alerts)\n\n  1 to update\n"
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/handover | the bot behind pager (ALERTS_BOT_TOKEN) is held by support on bots | stop the bots gateway for support, then run escadre apply --handover | 6:3"
        ]
    );
}

#[test]
fn hands_a_bot_over_when_its_file_moves_on_the_same_host() {
    let mut fleet = Fleet::new(MemoryHosts::new(&["ci-1.internal"]));
    let yaml = format!(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\n{CHANNELS}agents:\n  support:\n    provider: bots\n    on: ci\n    role: ./role.md\n    listens: [alerts]\n"
    );
    fleet.apply(&yaml);
    fleet.hosts =
        MemoryHosts::new(&["ci-1.internal"]).with_env("ci-1.internal", "BOTS_FILE", "/srv/bots");
    for (path, content) in applied_files() {
        fleet.hosts.fs.set(&path, &content);
    }
    let out = fleet.plan(&yaml, false);
    assert_eq!(
        text(&out),
        "\n  ~ support  bots  update  on ci\n      ~ listens  alerts  (handover from support on bots at ci-1.internal)\n      + ci-1.internal:bots (alerts)\n      - ci-1.internal:bots (alerts)\n\n  1 to update\n"
    );
}

/// What the first apply left on `ci-1.internal`, to carry over to a new `MemoryHosts`.
fn applied_files() -> Vec<(String, String)> {
    vec![
        (
            "mem:/home/ci-1.internal/bots#/alerts".into(),
            "agent=support\nALERTS_BOT_TOKEN=123456:example-token\n".into(),
        ),
        (
            "mem:/home/ci-1.internal/support/role".into(),
            "Answer.\n".into(),
        ),
    ]
}

#[test]
fn remembers_a_bot_an_earlier_apply_released() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "alerts")
    ));
    // What phase 2 of a destroy leaves behind.
    fleet.state = State {
        released: vec![Released {
            bot: "ALERTS_BOT_TOKEN".into(),
            channel: "alerts".into(),
            agent: "support".into(),
            provider: "bots".into(),
            target: None,
            host: None,
            files: vec!["mem:/home/test/bots".into()],
        }],
        ..State::empty()
    };
    for gone in ["mem:/home/test/bots#/alerts", "mem:/home/test/support/role"] {
        fleet.hosts.fs.delete(gone);
    }
    let out = fleet.plan(
        &format!("{CHANNELS}agents:\n{}", agent("oncall", "relay", "alerts")),
        false,
    );
    assert_eq!(
        text(&out),
        "\n  + oncall  relay  create\n      + listens  alerts  (handover from support on bots, removed earlier)\n\n  1 to create\n"
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on bots, removed earlier | stop the bots gateway for support, then run escadre apply --handover | 6:3"
        ]
    );
    assert_eq!(
        serde_json::to_value(&out.plan.changes[0].listens[0].handover).unwrap()["released"],
        true
    );
    // The same placement taking its bot back isn't a handover.
    let back = fleet.plan(
        &format!("{CHANNELS}agents:\n{}", agent("support", "bots", "alerts")),
        true,
    );
    assert_eq!(back.channel_diagnostics, vec![]);
}

#[test]
fn refuses_a_state_where_two_records_hold_one_bot() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}{}",
        agent("support", "bots", "alerts"),
        agent("oncall", "bots", "support")
    ));
    let stale = fleet.state.agents["support"].resources["mem:/home/test/bots#/alerts"].clone();
    fleet
        .state
        .agents
        .get_mut("oncall")
        .unwrap()
        .resources
        .insert("mem:/stale#/alerts".into(), stale);
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}",
            agent("support", "bots", "alerts"),
            agent("oncall", "bots", "support")
        ),
        false,
    );
    let errors: Vec<&Diagnostic> = out
        .channel_diagnostics
        .iter()
        .filter(|d| d.is_error())
        .collect();
    assert_eq!(
        errors,
        [&Diagnostic::error(
            "state/channel-held-twice",
            ".escadre/state.json says support and oncall both hold ALERTS_BOT_TOKEN"
        )
        .with_fix("remove the stale agent from .escadre/state.json, then plan again")]
    );
}

#[test]
fn warns_that_a_running_gateway_keeps_old_channel_settings() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "support, alerts")
    ));
    let narrowed = CHANNELS.replace(
        "    token: ${ALERTS_BOT_TOKEN}\n",
        "    token: ${ALERTS_BOT_TOKEN}\n    users: [123456789]\n",
    );
    let out = fleet.plan(
        &format!("{narrowed}agents:\n{}", agent("support", "bots", "support")),
        false,
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/restart | support's gateway keeps answering on alerts until it restarts | restart the bots gateway for support right after apply | 6:3"
        ]
    );
    let out = fleet.plan(
        &format!(
            "{narrowed}agents:\n{}",
            agent("support", "bots", "support, alerts")
        ),
        false,
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/restart | support's gateway keeps the old settings of alerts until it restarts | restart the bots gateway for support right after apply | 6:3"
        ]
    );
    // Gone from the config: the warning points at the agent.
    let out = fleet.plan(&format!("channels:\n  support:\n    type: slack\n    token: ${{SLACK_BOT_TOKEN}}\n    app_token: ${{SLACK_APP_TOKEN}}\nagents:\n{}", agent("support", "bots", "support")), false);
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/restart | support's gateway keeps answering on alerts until it restarts | restart the bots gateway for support right after apply | 7:3"
        ]
    );
}

#[test]
fn warns_about_model_ids_on_a_switch_to_or_from_channels() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    let with_model = |provider: &str| {
        format!(
            "agents:\n  support:\n    provider: {provider}\n    role: ./role.md\n    model: anthropic/claude-opus-4-6\n"
        )
    };
    fleet.apply(&with_model("fake"));
    let out = fleet.plan(&with_model("bots"), false);
    assert_eq!(
        out.channel_diagnostics,
        vec![
            Diagnostic::warning("switch/model", "check that anthropic/claude-opus-4-6 is a model bots knows: model ids differ between providers")
                .with_fix("change model if it isn't")
                .with_agent("support")
                .with_path(vec!["agents".into(), "support".into(), "model".into()])
                .with_location(Location { file: "escadre.yaml".into(), line: 5, col: 5 })
        ]
    );
    // Between providers without channels it says nothing, as in M3.
    fleet.providers.push(fake().named("plain").arc());
    assert_eq!(
        fleet.plan(&with_model("plain"), false).channel_diagnostics,
        vec![]
    );
}

#[test]
fn still_refuses_a_bot_file_no_record_holds() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "alerts")
    ));
    // The bot's resource is on disk, but no record holds it.
    fleet.state = State::empty();
    fleet.hosts.fs.delete("mem:/home/test/support/role");
    let out = fleet.plan(
        &format!("{CHANNELS}agents:\n{}", agent("oncall", "bots", "alerts")),
        false,
    );
    assert_eq!(
        shown(&out.diagnostics),
        [
            "resource/unmanaged | bots (alerts) already exists and isn't managed by Escadre | remove it, or point oncall at an empty workspace | -"
        ]
    );
}

#[test]
fn uses_the_providers_fix_for_a_resource_it_doesnt_manage() {
    let fixing = fake()
        .with_unmanaged_fix("remove it from the bots file")
        .arc();
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.providers = vec![fixing];
    fleet.hosts.fs.set("mem:/support/role", "mine\n");
    let out = fleet.plan(
        "agents:\n  support:\n    provider: fake\n    role: ./role.md\n",
        false,
    );
    assert_eq!(
        out.diagnostics[0].fix.as_deref(),
        Some("remove it from the bots file")
    );
}

#[test]
fn gives_each_change_of_an_agent_with_channels_its_gateway_hint() {
    let hinting = |name: &str| {
        bots(name)
            .with_gateway_hint("restart the gateway so it loads the changes")
            .arc()
    };
    let mut fleet = Fleet::new(MemoryHosts::new(&["ci-1.internal"]));
    fleet.providers = vec![hinting("bots"), hinting("relay"), fake().arc()];
    let out = fleet.apply(&format!(
        "{CHANNELS}agents:\n{}{}",
        agent("support", "bots", "alerts"),
        agent("plain", "bots", "")
    ));
    let hints: Vec<Option<&str>> = out.plan.changes.iter().map(|c| c.hint.as_deref()).collect();
    assert_eq!(
        hints,
        [Some("restart the gateway so it loads the changes"), None]
    );
    let out = fleet.plan(&format!("targets:\n  ci:\n    hosts: [ci-1.internal]\n{CHANNELS}agents:\n  support:\n    provider: relay\n    on: ci\n    role: ./role.md\n    listens: [alerts]\n"), false);
    let hints: Vec<Option<&str>> = out.plan.changes.iter().map(|c| c.hint.as_deref()).collect();
    assert_eq!(
        hints,
        [
            Some("on ci-1.internal: restart the gateway so it loads the changes"),
            Some("restart the gateway so it loads the changes"),
            None,
        ]
    );
}

/// `support` on `bots` on target `ci` (`ci-1.internal`), listening to `listens`, then `more`.
fn on_ci(listens: &str, more: &str) -> String {
    format!(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\n{CHANNELS}agents:\n  support:\n    provider: bots\n    on: ci\n    role: ./role.md\n    listens: [{listens}]\n{more}"
    )
}

#[test]
fn names_the_gateway_the_way_its_provider_does() {
    let mut fleet = Fleet::new(MemoryHosts::new(&["ci-1.internal"]));
    fleet.providers = vec![
        bots("bots").with_gateway_name("the Bots gateway").arc(),
        bots("relay").arc(),
    ];
    fleet.apply(&on_ci("support, alerts", ""));
    let out = fleet.plan(&on_ci("", &agent("oncall", "relay", "alerts")), false);
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/restart | support's gateway keeps answering on support until it restarts | restart the Bots gateway on ci-1.internal right after apply | 5:3",
            "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on bots at ci-1.internal | stop the Bots gateway on ci-1.internal, then run escadre apply --handover | 9:3",
        ]
    );
}

/// Every agent a plan changes, and how.
fn changed(out: &PlanOutput) -> Vec<(&str, &str, AgentAction)> {
    out.plan
        .changes
        .iter()
        .map(|c| (c.agent.as_str(), c.provider.as_str(), c.action))
        .collect()
}

const OTHER: &str = "  other:\n    provider: fake\n    role: ./role.md\n";

#[test]
fn stops_the_plan_for_the_agents_of_a_gateway_its_provider_cant_name() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.providers = vec![
        bots("bots").failing("gateway_name").arc(),
        bots("relay").arc(),
        fake().arc(),
    ];
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "support, alerts")
    ));
    let failed = Diagnostic::error("provider/failed", "the gateway is gone").with_agent("support");
    // A handover: neither side of it goes ahead.
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}{OTHER}",
            agent("support", "bots", "support"),
            agent("oncall", "relay", "alerts")
        ),
        false,
    );
    assert_eq!(out.diagnostics, vec![failed.clone()]);
    assert_eq!(out.channel_diagnostics, vec![]);
    assert_eq!(changed(&out), [("other", "fake", AgentAction::Create)]);
    // A restart.
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{OTHER}",
            agent("support", "bots", "alerts")
        ),
        false,
    );
    assert_eq!(out.diagnostics, vec![failed]);
    assert_eq!(out.channel_diagnostics, vec![]);
    assert_eq!(changed(&out), [("other", "fake", AgentAction::Create)]);
}

#[test]
fn stops_the_plan_for_an_agent_whose_provider_cant_give_its_hint() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    let failed = Diagnostic::error("provider/failed", "the gateway is gone").with_agent("support");
    let failing = bots("bots").failing("gateway_hint").arc();
    fleet.providers = vec![failing.clone(), fake().arc()];
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{OTHER}",
            agent("support", "bots", "alerts")
        ),
        false,
    );
    assert_eq!(out.diagnostics, vec![failed.clone()]);
    assert_eq!(changed(&out), [("other", "fake", AgentAction::Create)]);
    // The side of a handover whose hint is fine waits for the other side too.
    fleet.providers = vec![bots("bots").arc(), bots("relay").arc(), fake().arc()];
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "support, alerts")
    ));
    fleet.providers[0] = failing;
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}{OTHER}",
            agent("support", "bots", "support"),
            agent("oncall", "relay", "alerts")
        ),
        false,
    );
    assert_eq!(out.diagnostics, vec![failed]);
    assert_eq!(
        out.channel_diagnostics,
        vec![],
        "no warning about a handover the plan left out"
    );
    assert_eq!(changed(&out), [("other", "fake", AgentAction::Create)]);
}

#[test]
fn drops_the_warnings_of_a_handover_that_left_the_plan() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "support, alerts")
    ));
    // support releases one bot and hands the other over; oncall's provider can't give its hint.
    fleet.providers = vec![
        bots("bots").arc(),
        bots("relay").failing("gateway_hint").arc(),
        fake().arc(),
    ];
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}{OTHER}",
            agent("support", "bots", ""),
            agent("oncall", "relay", "alerts")
        ),
        false,
    );
    assert_eq!(
        out.diagnostics,
        vec![Diagnostic::error("provider/failed", "the gateway is gone").with_agent("oncall")]
    );
    assert_eq!(
        out.channel_diagnostics,
        vec![],
        "no restart or handover warning for changes the plan left out"
    );
    assert_eq!(changed(&out), [("other", "fake", AgentAction::Create)]);
}

#[test]
fn leaves_out_the_new_holder_of_a_bot_its_holder_cant_release() {
    // The holder's provider is gone, so its destroy can't release the bot.
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "support, alerts")
    ));
    fleet.providers = vec![bots("relay").arc(), fake().arc()];
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{OTHER}",
            agent("oncall", "relay", "alerts")
        ),
        false,
    );
    assert_eq!(changed(&out), [("other", "fake", AgentAction::Create)]);
    assert_eq!(
        shown(&out.diagnostics),
        [
            "provider/unavailable | provider \"bots\" isn't available for support | install escadre-provider-bots, or remove support from .escadre/state.json | -"
        ]
    );
    assert_eq!(out.channel_diagnostics, vec![]);
}

#[test]
fn leaves_out_the_release_of_a_bot_its_new_holder_cant_bind() {
    // The new holder's file isn't Escadre's, so it can't bind the bot support releases.
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "support, alerts")
    ));
    fleet.hosts.fs.set("mem:/home/test/oncall/role", "mine\n");
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}{OTHER}",
            agent("support", "bots", "support"),
            agent("oncall", "relay", "alerts")
        ),
        false,
    );
    assert_eq!(changed(&out), [("other", "fake", AgentAction::Create)]);
    assert_eq!(
        shown(&out.diagnostics),
        [
            "resource/unmanaged | role already exists and isn't managed by Escadre | remove it, or point oncall at an empty workspace | -"
        ]
    );
    assert_eq!(out.channel_diagnostics, vec![]);
}

#[test]
fn refuses_an_account_you_named_like_a_channel_and_never_overwrites_it() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.providers = vec![
        bots("bots")
            .with_unmanaged_fix(
                "remove it from ~/bots, or rename the agent or channel in escadre.yaml",
            )
            .arc(),
    ];
    fleet
        .hosts
        .fs
        .set("mem:/home/test/bots#/alerts", "agent=mine\n");
    // Another agent writes its own account into the same file, so applying the plan writes there.
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}",
            agent("support", "bots", "alerts"),
            agent("helper", "bots", "support")
        ),
        false,
    );
    assert_eq!(
        shown(&out.diagnostics),
        [
            "resource/unmanaged | bots (alerts) already exists and isn't managed by Escadre | remove it from ~/bots, or rename the agent or channel in escadre.yaml | -"
        ]
    );
    assert_eq!(out.channel_diagnostics, vec![]);
    assert_eq!(changed(&out), [("helper", "bots", AgentAction::Create)]);
    apply_plan(
        &out.plan,
        &fleet.state,
        fleet.dir.path(),
        &resolver(fleet.providers.clone()),
        &fleet.hosts,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        fleet.hosts.fs.ops(),
        [
            "write mem:/home/test/helper/role",
            "write mem:/home/test/bots#/support"
        ]
    );
    assert_eq!(
        fleet.hosts.fs.files()["mem:/home/test/bots#/alerts"],
        "agent=mine\n"
    );
}

/// The ids each change of `agent` on `provider` deletes, in order.
fn deletes(out: &PlanOutput, agent: &str, provider: &str) -> Vec<String> {
    out.plan
        .changes
        .iter()
        .filter(|c| c.agent == agent && c.provider == provider)
        .flat_map(|c| &c.resources)
        .filter(|r| r.action == ResourceAction::Delete)
        .map(|r| r.id.clone())
        .collect()
}

#[test]
fn releases_every_bot_it_hands_over_even_into_the_same_file() {
    // To another agent: support's update releases it, though oncall writes the same key.
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}{}",
        agent("support", "bots", "alerts"),
        agent("oncall", "bots", "")
    ));
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}",
            agent("oncall", "bots", "alerts"),
            agent("support", "bots", "")
        ),
        false,
    );
    assert_eq!(
        deletes(&out, "support", "bots"),
        ["mem:/home/test/bots#/alerts"]
    );
    // To a renamed agent: the destroy releases it.
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}",
            agent("helper", "bots", "alerts"),
            agent("oncall", "bots", "")
        ),
        false,
    );
    assert_eq!(
        deletes(&out, "support", "bots"),
        ["mem:/home/test/support/role", "mem:/home/test/bots#/alerts"]
    );
    assert_eq!(
        text(&out).lines().nth(2),
        Some("      + listens  alerts  (handover from support on bots)")
    );
    // To another provider writing the same files: the destroy after create releases the bot, and
    // keeps the role relay writes there too (M1's rename rule holds for files without channels).
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}",
            agent("support", "relay", "alerts"),
            agent("oncall", "bots", "")
        ),
        false,
    );
    assert_eq!(
        changed(&out),
        [
            ("support", "relay", AgentAction::Create),
            ("support", "bots", AgentAction::Destroy)
        ]
    );
    assert_eq!(
        deletes(&out, "support", "bots"),
        ["mem:/home/test/bots#/alerts"]
    );
}

/// `CHANNELS` with `alerts` on another bot, and its old bot behind a new channel, `pager`.
const SWAPPED: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n  alerts:\n    type: telegram\n    token: ${PAGER_BOT_TOKEN}\n  pager:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n";

/// The bot behind each channel resource the changes of `agent` create (`+`), update (`~`) or
/// delete (`-`), in order.
fn bots_of(out: &PlanOutput, agent: &str) -> Vec<String> {
    out.plan
        .changes
        .iter()
        .filter(|c| c.agent == agent)
        .flat_map(|c| &c.resources)
        .filter_map(|r| {
            let sign = match r.action {
                ResourceAction::Create => "+",
                ResourceAction::Update => "~",
                ResourceAction::Delete => "-",
            };
            r.bot.as_ref().map(|bot| format!("{sign} {} {bot}", r.id))
        })
        .collect()
}

#[test]
fn releases_the_old_bot_of_a_channel_that_changes_bot_in_either_config_order() {
    for oncall_first in [false, true] {
        let mut fleet = Fleet::new(MemoryHosts::new(&[]));
        fleet.apply(&format!(
            "{CHANNELS}agents:\n{}{}",
            agent("support", "bots", "alerts"),
            agent("oncall", "bots", "")
        ));
        let (support, oncall) = (
            agent("support", "bots", "alerts"),
            agent("oncall", "bots", "pager"),
        );
        let agents = if oncall_first {
            format!("{oncall}{support}")
        } else {
            format!("{support}{oncall}")
        };
        let yaml = format!("{SWAPPED}agents:\n{agents}");
        let out = fleet.plan(&yaml, false);
        assert_eq!(out.diagnostics, vec![]);
        assert_eq!(
            shown(&out.channel_diagnostics),
            [
                "channel/handover | the bot behind pager (ALERTS_BOT_TOKEN) is held by support on bots | stop the bots gateway for support, then run escadre apply --handover | 9:3"
            ]
        );
        // support gives the old bot up, then binds the new one: never an update in place, which
        // would leave the old bot bound to support while oncall binds it.
        assert_eq!(
            bots_of(&out, "support"),
            [
                "+ mem:/home/test/bots#/alerts PAGER_BOT_TOKEN",
                "- mem:/home/test/bots#/alerts ALERTS_BOT_TOKEN"
            ]
        );
        assert_eq!(
            bots_of(&out, "oncall"),
            ["+ mem:/home/test/bots#/pager ALERTS_BOT_TOKEN"]
        );
        let support_lines =
            "  ~ support  bots  update\n      + bots (alerts)\n      - bots (alerts)\n";
        let oncall_lines = "  ~ oncall   bots  update\n      + listens  pager  (handover from support on bots)\n      + bots (pager)\n";
        let expected = if oncall_first {
            format!("\n{oncall_lines}{support_lines}\n  2 to update\n")
        } else {
            format!("\n{support_lines}{oncall_lines}\n  2 to update\n")
        };
        assert_eq!(text(&out), expected);
        // Applied, state records each channel with its new bot, and nothing is left to do.
        fleet.apply(&yaml);
        let recorded = |agent: &str, id: &str| {
            fleet.state.agents[agent].resources[id]
                .bot
                .clone()
                .unwrap_or_default()
        };
        assert_eq!(
            [
                recorded("support", "mem:/home/test/bots#/alerts"),
                recorded("oncall", "mem:/home/test/bots#/pager")
            ],
            ["PAGER_BOT_TOKEN", "ALERTS_BOT_TOKEN"]
        );
        let again = fleet.plan(&yaml, true);
        assert_eq!(again.diagnostics, vec![]);
        assert_eq!(again.channel_diagnostics, vec![]);
        assert_eq!(
            text(&again),
            "\n  No changes. Your agents match escadre.yaml.\n"
        );
    }
}

#[test]
fn releases_the_old_bot_of_a_channel_whose_token_changes() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "alerts")
    ));
    let swapped = CHANNELS.replace("${ALERTS_BOT_TOKEN}", "${PAGER_BOT_TOKEN}");
    let out = fleet.plan(
        &format!("{swapped}agents:\n{}", agent("support", "bots", "alerts")),
        true,
    );
    assert_eq!(
        text(&out),
        "\n  ~ support  bots  update\n      + bots (alerts)\n      - bots (alerts)\n\n  1 to update\n"
    );
    // The release names the bot and channel its tombstone records, so giving that bot out again
    // later is a handover.
    assert_eq!(
        bots_of(&out, "support"),
        [
            "+ mem:/home/test/bots#/alerts PAGER_BOT_TOKEN",
            "- mem:/home/test/bots#/alerts ALERTS_BOT_TOKEN"
        ]
    );
    let released = out.plan.changes[0]
        .resources
        .iter()
        .find(|r| r.action == ResourceAction::Delete)
        .and_then(|r| r.channel.as_deref());
    assert_eq!(released, Some("alerts"));
    // support still answers on alerts once its gateway restarts, with the new bot.
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/restart | support's gateway keeps the old settings of alerts until it restarts | restart the bots gateway for support right after apply | 6:3"
        ]
    );
}

#[test]
fn locates_inspect_diagnostics_only_for_agents_with_channels() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    let looking = bots("bots").with_inspect(|a| {
        vec![Diagnostic::warning("bots/look", "look").with_path(vec![
            "agents".into(),
            a.name.as_str().into(),
            "role".into(),
        ])]
    });
    fleet.providers = vec![looking.arc()];
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}",
            agent("support", "bots", "alerts"),
            agent("plain", "bots", "")
        ),
        false,
    );
    assert_eq!(
        shown(&out.diagnostics),
        ["bots/look | look | - | 12:5", "bots/look | look | - | -"]
    );
    assert_eq!(out.diagnostics[1].agent.as_deref(), Some("plain"));
}

#[test]
fn shows_an_update_that_only_changes_listens_but_not_a_reorder() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "support, alerts")
    ));
    let reordered = format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "alerts, support")
    );
    let out = fleet.plan(&reordered, true);
    assert_eq!(
        text(&out),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    assert_eq!(out.channel_diagnostics, vec![]);
    // A record that lost a channel it serves (edited by hand).
    fleet.state.agents.get_mut("support").unwrap().listens = vec!["support".into()];
    let out = fleet.plan(&reordered, true);
    assert_eq!(
        text(&out),
        "\n  ~ support  bots  update\n      + listens  alerts\n\n  1 to update\n"
    );
    assert_eq!(out.channel_diagnostics, vec![]);
}
