//! Handovers in a plan (M4 spec §6.1, §6.2, §6.5): bots, holders, tombstones, `listens` lines and
//! the warnings around them, with two fake channel providers.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::{
    FakeProvider, MemoryHosts, config_path, every_channel_feature, fake, resolver, test_host,
    write_config,
};
use escadre_core::{
    AgentAction, LoadedConfig, PlanInputs, PlanOutput, Released, ResourceAction, State, apply_plan,
    apply_plan_with, compute_plan_with, load_config, read_state, render_plan, resolve_config,
};
use escadre_provider::{Diagnostic, Location, Provider, Resource};
use tempfile::TempDir;

/// A channel provider named `name` whose channel resources sit in one file per host
/// (`$BOTS_FILE`, else `~/<name>`), keyed by channel name, like OpenClaw's accounts:
/// `mem:<file>#/<channel>`. Its other resource is the role, `mem:~/<agent>/<name>.md`.
pub fn bots(name: &str) -> FakeProvider {
    bots_writing(name, name)
}

/// `bots(name)`, writing the files `bots(files)` writes.
pub fn bots_writing(name: &str, files: &str) -> FakeProvider {
    let files = files.to_string();
    fake()
        .named(name)
        .with_capabilities(every_channel_feature())
        .materializing()
        .reading(&["BOTS_FILE"])
        .with_host_render(move |agent, host| {
            let file = host
                .env
                .get("BOTS_FILE")
                .cloned()
                .unwrap_or_else(|| format!("{}/{files}", host.home));
            let mut resources = vec![Resource {
                id: format!("mem:{}/{}/{files}.md", host.home, agent.name),
                label: "role".into(),
                content: agent.role.clone(),
                channel: None,
                uploads: Vec::new(),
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
                    uploads: Vec::new(),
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
    /// The values every plan resolves: `VALUES`, unless a test changes them.
    pub values: BTreeMap<String, String>,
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
            values: VALUES
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        }
    }

    pub fn configure(&self, yaml: &str) -> LoadedConfig {
        std::fs::write(config_path(&self.dir), yaml).unwrap();
        load_config(&config_path(&self.dir), "escadre.yaml")
            .config
            .unwrap()
    }

    /// Plans `yaml` with the fleet's values; `refuse` is `apply` without `--handover`.
    pub fn plan(&self, yaml: &str, refuse: bool) -> PlanOutput {
        let config = self.configure(yaml);
        let resolution = resolve_config(&config, &resolver(self.providers.clone()), &test_host());
        assert_eq!(resolution.all_diagnostics(), vec![]);
        let inputs = PlanInputs {
            values: self.values.clone(),
            refuse_handovers: refuse,
            for_apply: true,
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

    /// Plans `yaml` as `apply --handover` does, and checks it has no errors.
    pub fn applicable(&self, yaml: &str) -> PlanOutput {
        let out = self.plan(yaml, false);
        let errors: Vec<&Diagnostic> = out
            .diagnostics
            .iter()
            .chain(&out.channel_diagnostics)
            .filter(|d| d.is_error())
            .collect();
        assert!(errors.is_empty(), "{errors:?}");
        out
    }

    /// Plans and applies `yaml`, which must have no errors.
    pub fn apply(&mut self, yaml: &str) -> PlanOutput {
        let out = self.applicable(yaml);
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
            "mem:/home/ci-1.internal/support/bots.md".into(),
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
    for gone in [
        "mem:/home/test/bots#/alerts",
        "mem:/home/test/support/bots.md",
    ] {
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
    fleet.hosts.fs.delete("mem:/home/test/support/bots.md");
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

#[test]
fn gives_each_change_the_warnings_its_own_steps_left() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.providers = vec![
        bots("bots").warning_after_writes().arc(),
        bots("relay").arc(),
        fake().arc(),
    ];
    let out = fleet.applicable(&format!(
        "{CHANNELS}agents:\n{}{}",
        agent("helper", "bots", "support"),
        agent("pager", "bots", "alerts")
    ));
    // Both changes have channel work: their roles are written in phase 1, their bots in phase 3,
    // and only then do both report.
    let mut reports = Vec::new();
    apply_plan_with(
        &out.plan,
        &fleet.state,
        fleet.dir.path(),
        &resolver(fleet.providers.clone()),
        &fleet.hosts,
        &mut |change, report| {
            let warned: Vec<String> = report
                .warnings
                .iter()
                .map(|w| {
                    format!(
                        "{} {}: {}",
                        w.agent.as_deref().unwrap_or("-"),
                        w.code,
                        w.message
                    )
                })
                .collect();
            reports.push((change.agent.clone(), warned));
        },
    )
    .unwrap();
    let wrote = |agent: &str, ids: [&str; 2]| {
        let lines = ids.map(|id| format!("{agent} fake/wrote: wrote {id}"));
        (agent.to_string(), lines.to_vec())
    };
    assert_eq!(
        reports,
        [
            wrote(
                "helper",
                [
                    "mem:/home/test/helper/bots.md",
                    "mem:/home/test/bots#/support"
                ]
            ),
            wrote(
                "pager",
                [
                    "mem:/home/test/pager/bots.md",
                    "mem:/home/test/bots#/alerts"
                ]
            ),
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
    fleet
        .hosts
        .fs
        .set("mem:/home/test/oncall/relay.md", "mine\n");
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
            "write mem:/home/test/helper/bots.md",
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
        [
            "mem:/home/test/support/bots.md",
            "mem:/home/test/bots#/alerts"
        ]
    );
    assert_eq!(
        text(&out).lines().nth(2),
        Some("      + listens  alerts  (handover from support on bots)")
    );
    // To another provider writing the same files: the destroy after create releases the bot, and
    // keeps the role relay writes there too (M1's rename rule holds for files without channels).
    fleet.providers[1] = bots_writing("relay", "bots").arc();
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
    // Applied, the binding goes before relay writes it again.
    let before = fleet.hosts.fs.ops().len();
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}{}",
        agent("support", "relay", "alerts"),
        agent("oncall", "bots", "")
    ));
    assert_eq!(
        fleet.hosts.fs.ops()[before..],
        [
            "write mem:/home/test/support/bots.md",
            "remove mem:/home/test/bots#/alerts",
            "write mem:/home/test/bots#/alerts"
        ]
    );
    assert_eq!(fleet.state.released, vec![]);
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

/// The Telegram bot's value, and the value of the bot `SWAPPED` gives `alerts`.
const ALERTS: &str = "123456:example-token";
const PAGER: &str = "654321:example-token";

/// The files on disk that hold `value`: never more than one.
fn bound_to(fleet: &Fleet, value: &str) -> Vec<String> {
    fleet
        .hosts
        .fs
        .files()
        .into_iter()
        .filter(|(_, content)| content.contains(value))
        .map(|(path, _)| path)
        .collect()
}

fn bound_to_alerts(fleet: &Fleet) -> Vec<String> {
    bound_to(fleet, ALERTS)
}

impl Fleet {
    /// The same files on `hosts`, which no longer fail, like the next run after a failed apply.
    fn recover(&mut self, hosts: MemoryHosts) {
        let files = self.hosts.fs.files();
        self.hosts = hosts;
        for (path, content) in files {
            self.hosts.fs.set(&path, &content);
        }
    }

    /// Applies `yaml`, whose plan must have no errors and whose apply must fail, keeps what the
    /// failed run saved, and returns the error.
    fn fail(&mut self, yaml: &str) -> Diagnostic {
        let out = self.applicable(yaml);
        let error = apply_plan(
            &out.plan,
            &self.state,
            self.dir.path(),
            &resolver(self.providers.clone()),
            &self.hosts,
            &mut |_| {},
        )
        .unwrap_err();
        self.state = read_state(self.dir.path()).unwrap();
        error.into_diagnostic("apply/failed")
    }
}

/// The bots `fleet`'s tombstones name, in order.
fn tombstones(fleet: &Fleet) -> Vec<&str> {
    fleet
        .state
        .released
        .iter()
        .map(|r| r.bot.as_str())
        .collect()
}

/// `support` on `bots`, as the first apply of each test records it.
fn released_by_support(bot: &str, channel: &str) -> Released {
    Released {
        bot: bot.into(),
        channel: channel.into(),
        agent: "support".into(),
        provider: "bots".into(),
        target: None,
        host: None,
        files: vec!["mem:/home/test/bots".into()],
    }
}

#[test]
fn releases_the_bot_before_binding_it_whatever_the_config_order() {
    for oncall_first in [false, true] {
        let mut fleet = Fleet::new(MemoryHosts::new(&[]));
        fleet.apply(&format!(
            "{CHANNELS}agents:\n{}{}",
            agent("support", "bots", "support, alerts"),
            agent("oncall", "bots", "")
        ));
        let (support, oncall) = (
            agent("support", "bots", "support"),
            agent("oncall", "bots", "alerts"),
        );
        let agents = if oncall_first {
            format!("{oncall}{support}")
        } else {
            format!("{support}{oncall}")
        };
        let before = fleet.hosts.fs.ops().len();
        fleet.apply(&format!("{CHANNELS}agents:\n{agents}"));
        assert_eq!(
            fleet.hosts.fs.ops()[before..],
            [
                "remove mem:/home/test/bots#/alerts",
                "write mem:/home/test/bots#/alerts"
            ]
        );
        assert_eq!(
            fleet.hosts.fs.files()["mem:/home/test/bots#/alerts"],
            "agent=oncall\nALERTS_BOT_TOKEN=123456:example-token\n"
        );
        assert_eq!(fleet.state.agents["support"].listens, ["support"]);
        assert_eq!(
            fleet.state.agents["oncall"].resources["mem:/home/test/bots#/alerts"]
                .bot
                .as_deref(),
            Some("ALERTS_BOT_TOKEN")
        );
        assert_eq!(
            fleet.state.released,
            vec![],
            "a completed move leaves no tombstone"
        );
    }
}

const SWITCH_FROM: &str =
    "  support:\n    provider: bots\n    role: ./role.md\n    listens: [support, alerts]\n";
const SWITCH_TO: &str =
    "  support:\n    provider: relay\n    role: ./role.md\n    listens: [alerts]\n";

#[test]
fn runs_a_switch_as_new_files_releases_bindings_then_old_files() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!("{CHANNELS}agents:\n{SWITCH_FROM}"));
    let before = fleet.hosts.fs.ops().len();
    let out = fleet.plan(&format!("{CHANNELS}agents:\n{SWITCH_TO}"), false);
    let mut printed = Vec::new();
    fleet.state = apply_plan(
        &out.plan,
        &fleet.state,
        fleet.dir.path(),
        &resolver(fleet.providers.clone()),
        &fleet.hosts,
        &mut |c| printed.push(format!("{} {}", c.agent, c.provider)),
    )
    .unwrap();
    assert_eq!(
        fleet.hosts.fs.ops()[before..],
        [
            "write mem:/home/test/support/relay.md",
            "remove mem:/home/test/bots#/alerts",
            "remove mem:/home/test/bots#/support",
            "write mem:/home/test/relay#/alerts",
            "remove mem:/home/test/support/bots.md",
        ]
    );
    assert_eq!(printed, ["support relay", "support bots"]);
    assert_eq!(fleet.state.agents["support"].retiring, None);
    assert_eq!(
        fleet.state.released,
        vec![released_by_support("SLACK_BOT_TOKEN", "support")]
    );
}

#[test]
fn leaves_a_tombstone_when_a_destroy_releases_a_bot_and_asks_again_to_rebind() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "alerts")
    ));
    let before = fleet.hosts.fs.ops().len();
    let out = compute_plan_with(
        &[],
        &fleet.state,
        &resolver(fleet.providers.clone()),
        &fleet.hosts,
        &PlanInputs::default(),
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/restart | support's gateway keeps answering on alerts until it restarts | restart the bots gateway for support right after apply | -"
        ]
    );
    fleet.state = apply_plan(
        &out.plan,
        &fleet.state,
        fleet.dir.path(),
        &resolver(fleet.providers.clone()),
        &fleet.hosts,
        &mut |_| {},
    )
    .unwrap();
    assert_eq!(
        fleet.hosts.fs.ops()[before..],
        [
            "remove mem:/home/test/bots#/alerts",
            "remove mem:/home/test/support/bots.md"
        ]
    );
    assert_eq!(fleet.state.agents.len(), 0);
    assert_eq!(
        fleet.state.released,
        vec![released_by_support("ALERTS_BOT_TOKEN", "alerts")]
    );
    let rebind = format!("{CHANNELS}agents:\n{}", agent("oncall", "relay", "alerts"));
    let refused = fleet.plan(&rebind, true);
    assert_eq!(
        shown(&refused.channel_diagnostics),
        [
            "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on bots, removed earlier | stop the bots gateway for support, then run escadre apply --handover | 6:3"
        ]
    );
    assert!(refused.channel_diagnostics[0].is_error());
    fleet.apply(&rebind);
    assert_eq!(fleet.state.released, vec![]);
}

#[test]
fn leaves_a_tombstone_for_every_release_and_asks_again_to_rebind() {
    // What support does with the Telegram bot, the config that gives it to oncall afterwards,
    // and where that config defines its channel.
    let cases = [
        (
            "stops listening",
            format!("{CHANNELS}agents:\n{}", agent("support", "bots", "")),
            format!(
                "{CHANNELS}agents:\n{}{}",
                agent("support", "bots", ""),
                agent("oncall", "relay", "alerts")
            ),
            ("alerts", "6:3"),
        ),
        (
            "is destroyed",
            format!("{CHANNELS}agents:\n{OTHER}"),
            format!(
                "{CHANNELS}agents:\n{OTHER}{}",
                agent("oncall", "relay", "alerts")
            ),
            ("alerts", "6:3"),
        ),
        (
            "changes bot",
            format!("{SWAPPED}agents:\n{}", agent("support", "bots", "alerts")),
            format!(
                "{SWAPPED}agents:\n{}{}",
                agent("support", "bots", "alerts"),
                agent("oncall", "relay", "pager")
            ),
            ("pager", "9:3"),
        ),
    ];
    for (case, release, rebind, (channel, at)) in cases {
        let mut fleet = Fleet::new(MemoryHosts::new(&[]));
        fleet.apply(&format!(
            "{CHANNELS}agents:\n{}",
            agent("support", "bots", "alerts")
        ));
        fleet.apply(&release);
        assert_eq!(
            fleet.state.released,
            vec![released_by_support("ALERTS_BOT_TOKEN", "alerts")],
            "support {case}"
        );
        assert_eq!(bound_to_alerts(&fleet), Vec::<String>::new(), "{case}");
        let refused = fleet.plan(&rebind, true);
        assert_eq!(
            shown(&refused.channel_diagnostics),
            [format!(
                "channel/handover | the bot behind {channel} (ALERTS_BOT_TOKEN) is held by support on bots, removed earlier | stop the bots gateway for support, then run escadre apply --handover | {at}"
            )],
            "support {case}"
        );
        assert!(refused.channel_diagnostics[0].is_error(), "{case}");
        fleet.apply(&rebind);
        assert_eq!(fleet.state.released, vec![], "{case}");
        assert_eq!(
            bound_to_alerts(&fleet),
            [format!("mem:/home/test/relay#/{channel}")],
            "{case}"
        );
    }
}

/// A channel provider laid out like OpenClaw: per channel, an account that holds its secret
/// values (`mem:~/links#/accounts/<channel>`), then bindings that hold none: one per user it
/// lists (`mem:~/links#/bindings/<channel>/<user>`), else one (`mem:~/links#/bindings/<channel>`).
fn links() -> FakeProvider {
    fake()
        .named("links")
        .with_capabilities(every_channel_feature())
        .materializing()
        .with_host_render(|agent, host| {
            let file = format!("mem:{}/links", host.home);
            let mut resources = vec![Resource {
                id: format!("mem:{}/{}/links.md", host.home, agent.name),
                label: "role".into(),
                content: agent.role.clone(),
                channel: None,
                uploads: Vec::new(),
            }];
            for channel in &agent.channels {
                let name = channel.name();
                let mut account = String::new();
                for var in channel.secret_vars() {
                    let value = agent.vars.get(var).map_or("", |v| v.expose());
                    account.push_str(&format!("secret={value}\n"));
                }
                resources.push(Resource {
                    id: format!("{file}#/accounts/{name}"),
                    label: format!("links (accounts.{name})"),
                    content: account,
                    channel: Some(name.to_string()),
                    uploads: Vec::new(),
                });
                let users = channel.users();
                let bindings = if users.is_empty() {
                    vec![name.to_string()]
                } else {
                    users.iter().map(|user| format!("{name}/{user}")).collect()
                };
                for binding in bindings {
                    resources.push(Resource {
                        id: format!("{file}#/bindings/{binding}"),
                        label: format!("links (bindings: {binding})"),
                        content: format!("agent={}\n", agent.name),
                        channel: Some(name.to_string()),
                        uploads: Vec::new(),
                    });
                }
            }
            resources
        })
}

/// The bindings on disk whose account is missing.
fn orphaned_bindings(fleet: &Fleet) -> Vec<String> {
    let files = fleet.hosts.fs.files();
    files
        .keys()
        .filter(|path| {
            path.split_once("#/bindings/")
                .is_some_and(|(file, binding)| {
                    let channel = binding.split('/').next().unwrap_or(binding);
                    !files.contains_key(&format!("{file}#/accounts/{channel}"))
                })
        })
        .cloned()
        .collect()
}

/// The bindings on disk whose agent's file (`links.md`, the role, next to the bindings file) is
/// missing: a binding routing to an agent that isn't there.
fn agentless_bindings(fleet: &Fleet) -> Vec<String> {
    let files = fleet.hosts.fs.files();
    files
        .iter()
        .filter(|(path, _)| path.contains("#/bindings/"))
        .filter(|(path, content)| {
            let home = file_of(path).trim_end_matches("/links");
            let agent = content.trim().trim_start_matches("agent=");
            !files.contains_key(&format!("{home}/{agent}/links.md"))
        })
        .map(|(path, _)| path.clone())
        .collect()
}

/// `file:/a#/b` without its fragment.
fn file_of(id: &str) -> &str {
    id.rsplit_once('#').map_or(id, |(file, _)| file)
}

#[test]
fn removes_an_agents_other_files_only_after_its_bindings() {
    let on = |host: &str| {
        format!(
            "targets:\n  ci:\n    hosts: [{host}]\n{CHANNELS}agents:\n  support:\n    provider: links\n    on: ci\n    role: ./role.md\n    listens: [alerts]\n"
        )
    };
    let hosts = || MemoryHosts::new(&["ci-1.internal", "ci-2.internal"]);
    let fresh = || {
        let mut fleet = Fleet::new(hosts());
        fleet.providers.push(links().arc());
        fleet.apply(&on("ci-1.internal"));
        fleet
    };
    let moved = on("ci-2.internal");
    let mut fleet = fresh();
    let before = fleet.hosts.fs.ops().len();
    fleet.apply(&moved);
    let ops = fleet.hosts.fs.ops()[before..].to_vec();
    // The old host's role goes after its binding and account, not in phase 1.
    assert_eq!(
        ops,
        [
            "write mem:/home/ci-2.internal/support/links.md",
            "remove mem:/home/ci-1.internal/links#/bindings/alerts",
            "remove mem:/home/ci-1.internal/links#/accounts/alerts",
            "remove mem:/home/ci-1.internal/support/links.md",
            "write mem:/home/ci-2.internal/links#/accounts/alerts",
            "write mem:/home/ci-2.internal/links#/bindings/alerts",
        ]
    );
    // Stopped right before each step, no binding routes to a missing agent or account, and the
    // next apply finishes the job.
    for op in &ops {
        let mut fleet = fresh();
        let (kind, path) = op.split_once(' ').unwrap();
        fleet.hosts.fs.fail_on(path, kind);
        assert_eq!(fleet.fail(&moved).message, format!("can't {op}"));
        assert_eq!(
            agentless_bindings(&fleet),
            Vec::<String>::new(),
            "failed at {op}"
        );
        assert_eq!(
            orphaned_bindings(&fleet),
            Vec::<String>::new(),
            "failed at {op}"
        );
        fleet.recover(hosts());
        fleet.apply(&moved);
        let left: Vec<String> = fleet.hosts.fs.files().into_keys().collect();
        assert_eq!(
            left,
            [
                "mem:/home/ci-2.internal/links#/accounts/alerts",
                "mem:/home/ci-2.internal/links#/bindings/alerts",
                "mem:/home/ci-2.internal/support/links.md",
            ],
            "failed at {op}"
        );
        assert_eq!(
            text(&fleet.plan(&moved, true)),
            "\n  No changes. Your agents match escadre.yaml.\n",
            "failed at {op}"
        );
    }
}

/// `support` on `links`, listening to `alerts`, then the same with `alerts` moved to another bot.
fn links_fleet() -> Fleet {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.providers.push(links().arc());
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "links", "alerts")
    ));
    fleet
}

const LINKS_SWAPPED: &str =
    "  support:\n    provider: links\n    role: ./role.md\n    listens: [alerts]\n";

#[test]
fn rebinds_a_whole_channel_when_its_bot_changes() {
    let swapped = format!("{SWAPPED}agents:\n{LINKS_SWAPPED}");
    // Stopped right after phase 2, the file holds neither the account nor its binding.
    let mut fleet = links_fleet();
    fleet
        .hosts
        .fs
        .fail_on("mem:/home/test/links#/accounts/alerts", "write");
    fleet.fail(&swapped);
    assert_eq!(orphaned_bindings(&fleet), Vec::<String>::new());
    // The binding holds no token, but it goes with its account: released, then bound again.
    let mut fleet = links_fleet();
    let out = fleet.plan(&swapped, false);
    assert_eq!(
        bots_of(&out, "support"),
        [
            "+ mem:/home/test/links#/accounts/alerts PAGER_BOT_TOKEN",
            "+ mem:/home/test/links#/bindings/alerts PAGER_BOT_TOKEN",
            "- mem:/home/test/links#/accounts/alerts ALERTS_BOT_TOKEN",
            "- mem:/home/test/links#/bindings/alerts ALERTS_BOT_TOKEN"
        ]
    );
    assert_eq!(out.plan.stale_hashes, vec![]);
    // Phase 2 removes the binding before its account; phase 3 writes the account first.
    let before = fleet.hosts.fs.ops().len();
    fleet.apply(&swapped);
    let ops = fleet.hosts.fs.ops()[before..].to_vec();
    assert_eq!(
        ops,
        [
            "remove mem:/home/test/links#/bindings/alerts",
            "remove mem:/home/test/links#/accounts/alerts",
            "write mem:/home/test/links#/accounts/alerts",
            "write mem:/home/test/links#/bindings/alerts"
        ]
    );
    let old_bot = Released {
        provider: "links".into(),
        files: vec!["mem:/home/test/links".into()],
        ..released_by_support("ALERTS_BOT_TOKEN", "alerts")
    };
    assert_eq!(fleet.state.released, vec![old_bot.clone()]);
    // So giving the old bot to another agent is a handover.
    let rebind = format!(
        "{SWAPPED}agents:\n{LINKS_SWAPPED}{}",
        agent("oncall", "links", "pager")
    );
    let refused = fleet.plan(&rebind, true);
    assert_eq!(
        shown(&refused.channel_diagnostics),
        [
            "channel/handover | the bot behind pager (ALERTS_BOT_TOKEN) is held by support on links, removed earlier | stop the links gateway for support, then run escadre apply --handover | 9:3"
        ]
    );
    // Stopped right before each step, no binding is left without its account, and the next
    // apply finishes the job.
    for op in &ops {
        let mut fleet = links_fleet();
        let (kind, path) = op.split_once(' ').unwrap();
        fleet.hosts.fs.fail_on(path, kind);
        assert_eq!(fleet.fail(&swapped).message, format!("can't {op}"));
        assert_eq!(
            orphaned_bindings(&fleet),
            Vec::<String>::new(),
            "failed at {op}"
        );
        fleet.recover(MemoryHosts::new(&[]));
        fleet.apply(&swapped);
        assert_eq!(
            bound_to(&fleet, PAGER),
            ["mem:/home/test/links#/accounts/alerts"],
            "failed at {op}"
        );
        assert!(
            fleet
                .hosts
                .fs
                .files()
                .contains_key("mem:/home/test/links#/bindings/alerts"),
            "failed at {op}"
        );
        assert_eq!(
            fleet.state.released,
            vec![old_bot.clone()],
            "failed at {op}"
        );
        assert_eq!(
            text(&fleet.plan(&swapped, true)),
            "\n  No changes. Your agents match escadre.yaml.\n",
            "failed at {op}"
        );
    }
}

#[test]
fn records_a_renamed_bot_before_releasing_what_its_channel_dropped() {
    // alerts lists two users, so support has one binding per user.
    let alerts = |token: &str, users: &str| {
        let channels = CHANNELS.replace(
            "    token: ${ALERTS_BOT_TOKEN}\n",
            &format!("    token: ${{{token}}}\n    users: [{users}]\n"),
        );
        format!("{channels}agents:\n{LINKS_SWAPPED}")
    };
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.providers.push(links().arc());
    fleet.apply(&alerts("ALERTS_BOT_TOKEN", "111111111, 222222222"));
    // The bot's variable renamed with its value kept, and one user dropped.
    fleet.values.remove("ALERTS_BOT_TOKEN");
    fleet
        .values
        .insert("RENAMED_BOT_TOKEN".into(), ALERTS.into());
    let renamed = alerts("RENAMED_BOT_TOKEN", "111111111");
    let out = fleet.plan(&renamed, false);
    // What stays already holds what the config wants: its records only learn the new name.
    assert_eq!(
        bots_of(&out, "support"),
        ["- mem:/home/test/links#/bindings/alerts/222222222 ALERTS_BOT_TOKEN"]
    );
    let refreshed: Vec<(&str, Option<&str>)> = out
        .plan
        .stale_hashes
        .iter()
        .map(|s| (s.id.as_str(), s.bot.as_deref()))
        .collect();
    assert_eq!(
        refreshed,
        [
            (
                "mem:/home/test/links#/accounts/alerts",
                Some("RENAMED_BOT_TOKEN")
            ),
            (
                "mem:/home/test/links#/bindings/alerts/111111111",
                Some("RENAMED_BOT_TOKEN")
            )
        ]
    );
    // Refreshed before phase 2, the record no longer holds the old name once the dropped binding
    // goes, so that name gets its tombstone.
    fleet.apply(&renamed);
    assert_eq!(
        fleet.state.released,
        vec![Released {
            provider: "links".into(),
            files: vec!["mem:/home/test/links".into()],
            ..released_by_support("ALERTS_BOT_TOKEN", "alerts")
        }]
    );
    let held: Vec<Option<&str>> = fleet.state.agents["support"]
        .resources
        .values()
        .map(|r| r.bot.as_deref())
        .collect();
    assert_eq!(
        held,
        [None, Some("RENAMED_BOT_TOKEN"), Some("RENAMED_BOT_TOKEN")]
    );
    assert_eq!(
        bound_to_alerts(&fleet),
        ["mem:/home/test/links#/accounts/alerts"]
    );
}

#[test]
fn never_binds_a_bot_to_two_agents_whichever_step_fails() {
    // alerts moves to another bot while its old bot goes to oncall, behind pager.
    let start = format!(
        "{CHANNELS}agents:\n{}{}",
        agent("support", "bots", "alerts"),
        agent("oncall", "bots", "")
    );
    let fresh = || {
        let mut fleet = Fleet::new(MemoryHosts::new(&[]));
        fleet.apply(&start);
        fleet
    };
    for oncall_first in [false, true] {
        let (support, oncall) = (
            agent("support", "bots", "alerts"),
            agent("oncall", "bots", "pager"),
        );
        let yaml = if oncall_first {
            format!("{SWAPPED}agents:\n{oncall}{support}")
        } else {
            format!("{SWAPPED}agents:\n{support}{oncall}")
        };
        let mut fleet = fresh();
        let before = fleet.hosts.fs.ops().len();
        fleet.apply(&yaml);
        let ops = fleet.hosts.fs.ops()[before..].to_vec();
        let mut bindings = [
            "write mem:/home/test/bots#/alerts",
            "write mem:/home/test/bots#/pager",
        ];
        if oncall_first {
            bindings.reverse();
        }
        // support's old binding goes before either binding is written.
        assert_eq!(ops[0], "remove mem:/home/test/bots#/alerts");
        assert_eq!(ops[1..], bindings);
        // Stopped right before each step, the bots are bound to one agent or none, and the next
        // apply finishes the job.
        for op in &ops {
            let mut fleet = fresh();
            let (kind, path) = op.split_once(' ').unwrap();
            fleet.hosts.fs.fail_on(path, kind);
            assert_eq!(fleet.fail(&yaml).message, format!("can't {op}"));
            for value in [ALERTS, PAGER] {
                assert!(bound_to(&fleet, value).len() <= 1, "failed at {op}");
            }
            fleet.recover(MemoryHosts::new(&[]));
            fleet.apply(&yaml);
            assert_eq!(
                (bound_to(&fleet, ALERTS), bound_to(&fleet, PAGER)),
                (
                    vec!["mem:/home/test/bots#/pager".to_string()],
                    vec!["mem:/home/test/bots#/alerts".to_string()]
                ),
                "failed at {op}"
            );
            assert_eq!(fleet.state.released, vec![], "failed at {op}");
            let again = fleet.plan(&yaml, true);
            assert_eq!(again.channel_diagnostics, vec![], "failed at {op}");
            assert_eq!(
                text(&again),
                "\n  No changes. Your agents match escadre.yaml.\n",
                "failed at {op}"
            );
        }
    }
}

#[test]
fn prints_each_change_once_its_channel_work_is_done() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}{}",
        agent("support", "bots", "alerts"),
        agent("gone", "bots", "")
    ));
    let out = fleet.plan(
        &format!(
            "{CHANNELS}agents:\n{}{}",
            agent("support", "bots", "alerts, support"),
            agent("plain", "bots", "")
        ),
        false,
    );
    let mut printed = Vec::new();
    apply_plan(
        &out.plan,
        &fleet.state,
        fleet.dir.path(),
        &resolver(fleet.providers.clone()),
        &fleet.hosts,
        &mut |c| printed.push(c.agent.clone()),
    )
    .unwrap();
    assert_eq!(printed, ["plain", "support", "gone"]);
}

#[test]
fn recovers_from_a_failure_while_writing_the_new_agents_files() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!("{CHANNELS}agents:\n{SWITCH_FROM}"));
    fleet
        .hosts
        .fs
        .fail_on("mem:/home/test/support/relay.md", "write");
    let error = fleet.fail(&format!("{CHANNELS}agents:\n{SWITCH_TO}"));
    assert_eq!(
        (
            error.code.as_str(),
            error.message.as_str(),
            error.agent.as_deref()
        ),
        (
            "apply/failed",
            "can't write mem:/home/test/support/relay.md",
            Some("support")
        )
    );
    let recorded = &fleet.state.agents["support"];
    assert_eq!(
        (
            recorded.provider.as_str(),
            recorded.retiring.as_ref().unwrap().provider.as_str()
        ),
        ("relay", "bots")
    );
    assert_eq!(bound_to_alerts(&fleet), ["mem:/home/test/bots#/alerts"]);
    fleet.recover(MemoryHosts::new(&[]));
    let out = fleet.plan(&format!("{CHANNELS}agents:\n{SWITCH_TO}"), false);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        text(&out),
        "\n  ~ support  relay  update\n      ~ listens  alerts  (handover from support on bots)\n      ~ role  (deleted outside Escadre)\n      + bots (alerts)\n  - support  bots   destroy (after create)\n\n  1 to update, 1 to destroy\n"
    );
    fleet.apply(&format!("{CHANNELS}agents:\n{SWITCH_TO}"));
    assert_eq!(fleet.state.agents["support"].retiring, None);
    assert_eq!(bound_to_alerts(&fleet), ["mem:/home/test/relay#/alerts"]);
}

#[test]
fn recovers_from_a_failure_while_releasing_the_old_binding() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!("{CHANNELS}agents:\n{SWITCH_FROM}"));
    fleet
        .hosts
        .fs
        .fail_on("mem:/home/test/bots#/support", "remove");
    let error = fleet.fail(&format!("{CHANNELS}agents:\n{SWITCH_TO}"));
    assert_eq!(error.message, "can't remove mem:/home/test/bots#/support");
    // The first release went through and left its tombstone; the bot that failed is still held.
    let retiring = fleet.state.agents["support"].retiring.as_ref().unwrap();
    assert!(
        !retiring
            .resources
            .contains_key("mem:/home/test/bots#/alerts")
    );
    assert!(
        retiring
            .resources
            .contains_key("mem:/home/test/bots#/support")
    );
    assert_eq!(tombstones(&fleet), ["ALERTS_BOT_TOKEN"]);
    assert_eq!(bound_to_alerts(&fleet), Vec::<String>::new());
    fleet.recover(MemoryHosts::new(&[]));
    let out = fleet.plan(&format!("{CHANNELS}agents:\n{SWITCH_TO}"), false);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/restart | support's gateway keeps answering on support until it restarts | restart the bots gateway for support right after apply | 2:3",
            "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on bots, removed earlier | stop the bots gateway for support, then run escadre apply --handover | 6:3",
        ]
    );
    fleet.apply(&format!("{CHANNELS}agents:\n{SWITCH_TO}"));
    assert!(
        !fleet
            .hosts
            .fs
            .files()
            .contains_key("mem:/home/test/bots#/support")
    );
    assert_eq!(bound_to_alerts(&fleet), ["mem:/home/test/relay#/alerts"]);
}

#[test]
fn keeps_the_tombstone_after_a_failure_while_binding() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!("{CHANNELS}agents:\n{SWITCH_FROM}"));
    fleet
        .hosts
        .fs
        .fail_on("mem:/home/test/relay#/alerts", "write");
    let error = fleet.fail(&format!("{CHANNELS}agents:\n{SWITCH_TO}"));
    assert_eq!(error.message, "can't write mem:/home/test/relay#/alerts");
    assert_eq!(tombstones(&fleet), ["ALERTS_BOT_TOKEN", "SLACK_BOT_TOKEN"]);
    // Bound to none, never to two.
    assert_eq!(bound_to_alerts(&fleet), Vec::<String>::new());
    fleet.recover(MemoryHosts::new(&[]));
    let out = fleet.plan(&format!("{CHANNELS}agents:\n{SWITCH_TO}"), true);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on bots, removed earlier | stop the bots gateway for support, then run escadre apply --handover | 6:3"
        ]
    );
    assert_eq!(
        text(&out),
        "\n  ~ support  relay  update\n      ~ listens  alerts  (handover from support on bots, removed earlier)\n      ~ bots (alerts)  (deleted outside Escadre)\n  - support  bots   destroy (after create)\n\n  1 to update, 1 to destroy\n"
    );
}

#[test]
fn resumes_or_swaps_after_a_failure_while_removing_the_old_files() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!("{CHANNELS}agents:\n{SWITCH_FROM}"));
    fleet
        .hosts
        .fs
        .fail_on("mem:/home/test/support/bots.md", "remove");
    let error = fleet.fail(&format!("{CHANNELS}agents:\n{SWITCH_TO}"));
    assert_eq!(error.message, "can't remove mem:/home/test/support/bots.md");
    assert_eq!(bound_to_alerts(&fleet), ["mem:/home/test/relay#/alerts"]);
    fleet.recover(MemoryHosts::new(&[]));
    // Resumed: only the old file is left to remove, and no bot changes hands again (no
    // `state/channel-held-twice` either: the old record holds no bot any more).
    let out = fleet.plan(&format!("{CHANNELS}agents:\n{SWITCH_TO}"), true);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(out.channel_diagnostics, vec![]);
    assert_eq!(
        text(&out),
        "\n  - support  bots  destroy (after create)\n\n  1 to destroy\n"
    );
    // Switching back swaps the two records. The bot relay holds changes hands again; the one the
    // first run released goes back to the placement that held it, which isn't a handover.
    let back = fleet.plan(&format!("{CHANNELS}agents:\n{SWITCH_FROM}"), false);
    assert_eq!(back.diagnostics, vec![]);
    assert_eq!(
        text(&back).lines().take(4).collect::<Vec<_>>().join("\n"),
        "\n  ~ support  bots   update\n      + listens  support\n      ~ listens  alerts  (handover from support on relay)"
    );
    // A third provider waits for that switch to finish.
    fleet.providers.push(bots("third").arc());
    let third = fleet.plan(
        &format!("{CHANNELS}agents:\n{}", SWITCH_TO.replace("relay", "third")),
        false,
    );
    assert_eq!(
        shown(&third.diagnostics),
        [
            "state/switch-in-progress | support is still switching from bots to relay | set provider: relay (or bots) and apply to finish that switch first | -"
        ]
    );
    // Finishing it removes what's left of the old record.
    fleet.apply(&format!("{CHANNELS}agents:\n{SWITCH_TO}"));
    assert_eq!(fleet.state.agents["support"].retiring, None);
    assert!(
        !fleet
            .hosts
            .fs
            .files()
            .contains_key("mem:/home/test/support/bots.md")
    );
}

#[test]
fn drops_the_tombstone_of_a_binding_written_before_a_failure() {
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.apply(&format!("{CHANNELS}agents:\n{SWITCH_FROM}"));
    let both = format!(
        "{CHANNELS}agents:\n{}",
        SWITCH_FROM.replace("bots", "relay")
    );
    // relay binds the Slack bot, then fails to bind the Telegram one.
    fleet
        .hosts
        .fs
        .fail_on("mem:/home/test/relay#/alerts", "write");
    fleet.fail(&both);
    assert!(
        fleet
            .hosts
            .fs
            .files()
            .contains_key("mem:/home/test/relay#/support")
    );
    assert_eq!(tombstones(&fleet), ["ALERTS_BOT_TOKEN", "SLACK_BOT_TOKEN"]);
    fleet.recover(MemoryHosts::new(&[]));
    // Only the Telegram binding is left to write; once it is, neither bot has a tombstone.
    fleet.apply(&both);
    assert_eq!(fleet.state.released, vec![]);
    let again = fleet.plan(&both, true);
    assert_eq!(again.channel_diagnostics, vec![]);
    assert_eq!(
        text(&again),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
}

#[test]
fn keeps_where_the_bot_was_in_its_tombstone_when_a_move_fails_while_binding() {
    let mut fleet = Fleet::new(MemoryHosts::new(&["ci-1.internal"]));
    fleet.apply(&format!(
        "{CHANNELS}agents:\n{}",
        agent("support", "bots", "alerts")
    ));
    let moved = on_ci("alerts", "");
    fleet
        .hosts
        .fs
        .fail_on("mem:/home/ci-1.internal/bots#/alerts", "write");
    fleet.fail(&moved);
    assert_eq!(
        fleet.state.released,
        vec![released_by_support("ALERTS_BOT_TOKEN", "alerts")],
        "this machine held it, not ci"
    );
    assert_eq!(bound_to_alerts(&fleet), Vec::<String>::new());
    fleet.recover(MemoryHosts::new(&["ci-1.internal"]));
    let out = fleet.plan(&moved, true);
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on bots, removed earlier | stop the bots gateway for support, then run escadre apply --handover | 9:3"
        ]
    );
    fleet.apply(&moved);
    assert_eq!(
        bound_to_alerts(&fleet),
        ["mem:/home/ci-1.internal/bots#/alerts"]
    );
    assert_eq!(fleet.state.released, vec![]);
}

#[test]
fn keeps_the_record_of_a_bot_another_key_takes_over_until_it_binds() {
    // Two keys for one machine, whose bots file is one file.
    let hosts = || {
        MemoryHosts::new(&["ci-1.internal", "deploy@ci-1.internal"])
            .with_env("ci-1.internal", "BOTS_FILE", "/srv/bots")
            .with_env("deploy@ci-1.internal", "BOTS_FILE", "/srv/bots")
    };
    let on = |host: &str| {
        format!(
            "targets:\n  ci:\n    hosts: [{host}]\n{CHANNELS}agents:\n  support:\n    provider: bots\n    on: ci\n    role: ./role.md\n    listens: [alerts]\n"
        )
    };
    let mut fleet = Fleet::new(hosts());
    fleet.apply(&on("ci-1.internal"));
    let moved = on("deploy@ci-1.internal");
    fleet
        .hosts
        .fs
        .fail_on("mem:/home/deploy@ci-1.internal/support/bots.md", "write");
    fleet.fail(&moved);
    // The binding's record under the old key waits for the write that replaces it.
    let old = "ssh://ci-1.internal/mem:/srv/bots#/alerts";
    assert!(fleet.state.agents["support"].resources.contains_key(old));
    fleet.recover(hosts());
    let out = fleet.plan(&moved, false);
    assert_eq!(out.diagnostics, vec![], "the binding isn't unmanaged");
    fleet.apply(&moved);
    let recorded: Vec<&String> = fleet.state.agents["support"].resources.keys().collect();
    assert_eq!(
        recorded,
        [
            "ssh://deploy@ci-1.internal/mem:/home/deploy@ci-1.internal/support/bots.md",
            "ssh://deploy@ci-1.internal/mem:/srv/bots#/alerts"
        ]
    );
    assert_eq!(bound_to_alerts(&fleet), ["mem:/srv/bots#/alerts"]);
}

#[test]
fn asks_for_a_handover_to_revert_a_move_that_failed_while_binding() {
    let (support, oncall) = (
        agent("support", "links", "support, alerts"),
        agent("oncall", "links", ""),
    );
    let start = format!("{CHANNELS}agents:\n{support}{oncall}");
    let (support, oncall) = (
        agent("support", "links", ""),
        agent("oncall", "links", "support, alerts"),
    );
    let moved = format!("{CHANNELS}agents:\n{support}{oncall}");
    let mut fleet = Fleet::new(MemoryHosts::new(&[]));
    fleet.providers.push(links().arc());
    fleet.apply(&start);
    // oncall binds the Slack bot, then fails to bind the Telegram one.
    fleet
        .hosts
        .fs
        .fail_on("mem:/home/test/links#/bindings/alerts", "write");
    fleet.fail(&moved);
    assert_eq!(
        fleet.hosts.fs.files()["mem:/home/test/links#/bindings/support"],
        "agent=oncall\n"
    );
    assert_eq!(tombstones(&fleet), ["ALERTS_BOT_TOKEN", "SLACK_BOT_TOKEN"]);
    fleet.recover(MemoryHosts::new(&[]));
    // When support can't take them back, oncall keeps them too: a handover goes ahead on both
    // sides or on neither.
    fleet
        .hosts
        .fs
        .set("mem:/home/test/support/relay.md", "mine\n");
    let blocked = fleet.plan(
        &start.replacen("provider: links", "provider: relay", 1),
        false,
    );
    assert_eq!(changed(&blocked), []);
    fleet.hosts.fs.delete("mem:/home/test/support/relay.md");
    // Reverted, the bots go back to the agent their tombstones name, but oncall's record holds
    // them, and its gateway may serve the Slack one: a handover from oncall.
    let out = fleet.plan(&start, false);
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/handover | the bot behind support (SLACK_BOT_TOKEN) is held by oncall on links | stop the links gateway for oncall, then run escadre apply --handover | 2:3",
            "channel/handover | the bot behind alerts (ALERTS_BOT_TOKEN) is held by oncall on links | stop the links gateway for oncall, then run escadre apply --handover | 6:3",
        ]
    );
    let shown_plan = text(&out);
    let lines: Vec<&str> = shown_plan
        .lines()
        .filter(|l| l.contains("listens"))
        .collect();
    assert_eq!(
        lines,
        [
            "      + listens  support  (handover from oncall on links)",
            "      + listens  alerts  (handover from oncall on links)",
            "      - listens  support",
            "      - listens  alerts",
        ]
    );
    let refused = fleet.plan(&start, true);
    assert!(
        refused.channel_diagnostics.iter().all(Diagnostic::is_error),
        "apply needs --handover"
    );
    fleet.apply(&start);
    let bound: Vec<(String, String)> = fleet
        .hosts
        .fs
        .files()
        .into_iter()
        .filter(|(path, _)| path.contains("#/bindings/"))
        .collect();
    assert_eq!(
        bound,
        [
            (
                "mem:/home/test/links#/bindings/alerts".to_string(),
                "agent=support\n".to_string()
            ),
            (
                "mem:/home/test/links#/bindings/support".to_string(),
                "agent=support\n".to_string()
            ),
        ]
    );
    assert_eq!(fleet.state.released, vec![]);
    let again = fleet.plan(&start, true);
    assert_eq!(again.channel_diagnostics, vec![]);
    assert_eq!(
        text(&again),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
}
