//! The core's channel checks (M4 spec §1, §3, §4.2 to §4.4): what `validate` reports.

mod common;

use std::sync::Arc;

use common::{
    FakeProvider, config_path, every_channel_feature, fake, listener, resolver, test_host,
    write_config,
};
use escadre_core::{Resolution, by_location, core_order, load_config, resolve_config};
use escadre_provider::{
    Capabilities, ChannelKind, ChannelSpec, ChannelSupport, ChannelTypeSupport, Diagnostic,
    Provider, Resource, Secret, Support,
};

const ROLE: (&str, &str) = ("roles/support.md", "Answer questions.\n");
const SUPPORT: &str = "  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n";
const ALERTS: &str = "  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n";

fn agent(name: &str, provider: &str, listens: &str) -> String {
    format!(
        "  {name}:\n    provider: {provider}\n    role: ./roles/support.md\n    listens: [{listens}]\n"
    )
}

fn resolve(yaml: &str, providers: Vec<Arc<dyn Provider>>) -> Resolution {
    let dir = write_config(yaml, &[ROLE]);
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![]);
    resolve_config(&loaded.config.unwrap(), &resolver(providers), &test_host())
}

/// `code | agent | message | fix | line:col`, one line per diagnostic, in output order.
fn shown(diagnostics: &[Diagnostic]) -> Vec<String> {
    diagnostics
        .iter()
        .map(|d| {
            let at = d
                .location
                .as_ref()
                .map_or("-".to_string(), |l| format!("{}:{}", l.line, l.col));
            format!(
                "{} | {} | {} | {} | {at}",
                d.code,
                d.agent.as_deref().unwrap_or("-"),
                d.message,
                d.fix.as_deref().unwrap_or("-")
            )
        })
        .collect()
}

fn channels_only(channels: &str) -> Vec<String> {
    let out = resolve(
        &format!(
            "channels:\n{channels}agents:\n{}",
            agent("support", "fake", "")
        ),
        vec![listener().arc()],
    );
    assert_eq!(out.diagnostics, vec![]);
    shown(&out.channel_diagnostics)
}

#[test]
fn checks_channel_names_and_that_secrets_are_variables() {
    assert_eq!(
        channels_only(
            "  My Channel:\n    type: telegram\n    token: ${X_TOKEN}\n  support:\n    type: slack\n    token: xoxb-123\n    app_token: ${slack token}\n  alerts:\n    type: telegram\n    token: abc${ALERTS_BOT_TOKEN}\n  help:\n    type: slack\n    token: ${HELP_BOT_TOKEN\n    app_token: plain\n  ops:\n    type: telegram\n    token: plain\n"
        ),
        [
            "name/channel | - | channel name \"My Channel\" should use lowercase letters, digits and dashes | - | 2:3",
            "channel/literal-secret | - | channels.support.token should be a variable, so the token stays out of your repo | use token: ${SLACK_BOT_TOKEN} and set its value in your environment or .env | 7:5",
            "channel/bad-variable | - | malformed variable in channels.support.app_token | use ${NAME} with uppercase letters, digits and underscores | 8:5",
            "channel/bad-variable | - | channels.alerts.token should hold ${ALERTS_BOT_TOKEN} and nothing else | remove the text around it, and keep the token in your environment or .env | 11:5",
            "channel/bad-variable | - | channels.help.token should hold ${SLACK_BOT_TOKEN} and nothing else | remove the text around it, and keep the token in your environment or .env | 14:5",
            "channel/literal-secret | - | channels.help.app_token should be a variable, so the token stays out of your repo | use app_token: ${SLACK_APP_TOKEN} and set its value in your environment or .env | 15:5",
            "channel/literal-secret | - | channels.ops.token should be a variable, so the token stays out of your repo | use token: ${TELEGRAM_BOT_TOKEN} and set its value in your environment or .env | 18:5",
        ]
    );
}

#[test]
fn never_echoes_malformed_variable_content() {
    let secret = "xoxb-123-456-secret";
    let diagnostics = channels_only(&format!(
        "  support:\n    type: slack\n    token: ${{{secret}}}\n    app_token: ${{SLACK_APP_TOKEN}}\n"
    ));
    assert_eq!(diagnostics.len(), 1);
    assert!(diagnostics[0].contains("malformed variable in channels.support.token"));
    // The secret must not appear anywhere in the diagnostic
    assert!(!diagnostics[0].contains(secret));
}

#[test]
fn checks_ids_lists_and_direct_messages() {
    assert_eq!(
        channels_only(
            "  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n    channel: \"#support\"\n    users: [bob, U024BE7LH, U024BE7LH]\n    dm_only: true\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n    chats: [team, -1001234567890, \"-01\"]\n    users: [\"@bob\", 123456789, 1234567890123456789]\n  quiet:\n    type: telegram\n    token: ${QUIET_BOT_TOKEN}\n    users: []\n    chats: [-100]\n    dm_only: true\n"
        ),
        [
            "channel/bad-id | - | \"#support\" isn't a Slack channel ID | copy the ID from the channel's details in Slack, for example C0123456789 | 6:5",
            "channel/bad-id | - | \"bob\" isn't a Slack user ID | copy the member ID from the person's Slack profile, for example U024BE7LH | 7:13",
            "channel/duplicate-id | - | U024BE7LH appears twice in channels.support.users | - | 7:29",
            "channel/dm-only-place | - | channels.support can't be dm_only and limited to a channel | remove dm_only or channel | 8:5",
            "channel/bad-id | - | \"team\" isn't a Telegram chat ID | use the numeric ID, for example -1001234567890 | 12:13",
            "channel/bad-id | - | \"-01\" isn't a Telegram chat ID | use the numeric ID, for example -1001234567890 | 12:35",
            "channel/bad-id | - | \"@bob\" isn't a Telegram user ID | use the numeric ID, for example 123456789 | 13:13",
            "channel/empty-list | - | channels.quiet.users is empty | list at least one, or remove users | 17:5",
            "channel/dm-only-place | - | channels.quiet can't be dm_only and limited to a channel | remove dm_only or chats | 19:5",
        ]
    );
}

#[test]
fn gives_each_bot_to_one_channel() {
    assert_eq!(
        channels_only(&format!(
            "{SUPPORT}  help:\n    type: slack\n    token: ${{HELP_BOT_TOKEN}}\n    app_token: ${{SLACK_BOT_TOKEN}}\n  ops:\n    type: telegram\n    token: ${{SLACK_APP_TOKEN}}\n"
        )),
        [
            "channel/shared-token | - | channels support and help both use ${SLACK_BOT_TOKEN} | give each channel its own bot | 9:5",
            "channel/shared-token | - | channels support and ops both use ${SLACK_APP_TOKEN} | give each channel its own bot | 12:5",
        ]
    );
}

#[test]
fn refuses_the_same_variable_for_token_and_app_token() {
    assert_eq!(
        channels_only(
            "  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_BOT_TOKEN}\n"
        ),
        [
            "channel/shared-token | - | channels support and support both use ${SLACK_BOT_TOKEN} | give each channel its own bot | 5:5"
        ]
    );
}

#[test]
fn accepts_a_channel_no_agent_listens_to() {
    assert_eq!(
        channels_only(&format!("{SUPPORT}{ALERTS}")),
        Vec::<String>::new()
    );
}

#[test]
fn checks_what_each_agent_listens_to() {
    let yaml = format!(
        "targets:\n  ci:\n    hosts: [ci-1.internal, ci-2.internal]\nchannels:\n{SUPPORT}{ALERTS}agents:\n{}{}{}  ops:\n    provider: fake\n    on: ci\n    workspace: ~/agents/ops\n    role: ./roles/support.md\n    listens: [help]\n",
        agent("oncall", "fake", "alerts"),
        agent("support", "fake", "support, alerts"),
        agent("helper", "fake", "support, support"),
    );
    let out = resolve(&yaml, vec![listener().arc()]);
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "channel/taken | support | oncall and support both listen to channel alerts | keep it on one agent, so only one answers each message | 20:24",
            "channel/taken | helper | support and helper both listen to channel support | keep it on one agent, so only one answers each message | 24:15",
            "channel/listed-twice | helper | helper lists channel \"support\" twice | - | 24:24",
            "channel/many-hosts | ops | ops listens to channels, so it can run on one host only, but target ci has 2 | give ops a target with a single host | 27:5",
            "channel/undefined | ops | channel \"help\" isn't defined | add it under channels: | 30:15",
        ]
    );
    let names: Vec<&str> = out.agents.iter().map(|a| a.spec.name.as_str()).collect();
    assert_eq!(names, ["oncall"]);
}

fn caps(
    kind: ChannelKind,
    places: Support,
    users: Support,
    dm_only: Support,
) -> ChannelTypeSupport {
    ChannelTypeSupport {
        kind,
        listen: Support::Yes,
        places,
        users,
        dm_only,
    }
}

#[test]
fn says_what_a_provider_cant_do_with_channels() {
    let picky = fake()
        .named("picky")
        .with_capabilities(Capabilities {
            channels: Some(ChannelSupport {
                types: vec![caps(
                    ChannelKind::Slack,
                    Support::No,
                    Support::No,
                    Support::No,
                )],
            }),
            ..Capabilities::default()
        })
        .arc();
    let strict = fake()
        .named("strict")
        .with_capabilities(Capabilities {
            channels: Some(ChannelSupport {
                types: vec![
                    caps(
                        ChannelKind::Slack,
                        Support::Yes,
                        Support::Required,
                        Support::Yes,
                    ),
                    caps(
                        ChannelKind::Telegram,
                        Support::No,
                        Support::Required,
                        Support::No,
                    ),
                ],
            }),
            ..Capabilities::default()
        })
        .arc();
    let yaml = format!(
        "channels:\n  support:\n    type: slack\n    token: ${{SLACK_BOT_TOKEN}}\n    app_token: ${{SLACK_APP_TOKEN}}\n    channel: C0123456789\n    users: [U024BE7LH]\n    dm_only: false\n{ALERTS}  help:\n    type: slack\n    token: ${{HELP_BOT_TOKEN}}\n    app_token: ${{HELP_APP_TOKEN}}\n  pager:\n    type: telegram\n    token: ${{PAGER_BOT_TOKEN}}\n  ops:\n    type: telegram\n    token: ${{OPS_BOT_TOKEN}}\n    chats: [-1001234567890]\n    users: [123456789]\n  dms:\n    type: slack\n    token: ${{DMS_BOT_TOKEN}}\n    app_token: ${{DMS_APP_TOKEN}}\n    dm_only: true\nagents:\n{}{}{}{}",
        agent("support", "picky", "support, alerts, dms"),
        agent("helper", "strict", "help"),
        agent("ops", "strict", "ops"),
        agent("plain", "fake", "pager"),
    );
    let out = resolve(
        &yaml,
        vec![
            fake().arc(),
            picky,
            strict,
            listener().named("chatty").arc(),
        ],
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "picky/channel-place | support | picky can't keep a Slack bot to one channel | remove channel from channels.support, or move support to a provider that can | 6:5",
            "picky/channel-users | support | picky can't limit who talks to a channel | remove users from channels.support, or move support to a provider that can | 7:5",
            "strict/channel-needs-users | helper | strict answers nobody on help unless you list users | add users to channels.help, for example users: [U024BE7LH] | 12:3",
            "strict/channel-place | ops | strict can't limit a Telegram bot to some chats | remove chats from channels.ops, or move ops to a provider that can | 22:5",
            "picky/channel-dm-only | support | picky can't limit a channel to direct messages | remove dm_only from channels.dms, or move support to a provider that can | 28:5",
            "picky/channel-type | support | picky can't listen to telegram channels | remove alerts from listens, or move support to a provider that can | 33:24",
            "fake/no-channels | plain | fake agents can't listen to channels | remove listens, or move plain to a provider with channels: picky, strict, chatty | 45:5",
        ]
    );
}

#[test]
fn needs_users_on_telegram_when_the_provider_needs_them() {
    let strict = fake()
        .named("strict")
        .with_capabilities(Capabilities {
            channels: Some(ChannelSupport {
                types: vec![caps(
                    ChannelKind::Telegram,
                    Support::No,
                    Support::Required,
                    Support::No,
                )],
            }),
            ..Capabilities::default()
        })
        .arc();
    let out = resolve(
        &format!(
            "channels:\n{ALERTS}agents:\n{}",
            agent("oncall", "strict", "alerts")
        ),
        vec![strict],
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "strict/channel-needs-users | oncall | strict answers nobody on alerts unless you list users | add users to channels.alerts, for example users: [123456789] | 2:3"
        ]
    );
    let none = resolve(
        &format!(
            "channels:\n{ALERTS}agents:\n{}",
            agent("oncall", "fake", "alerts")
        ),
        vec![fake().arc()],
    );
    assert_eq!(
        shown(&none.channel_diagnostics),
        ["fake/no-channels | oncall | fake agents can't listen to channels | remove listens | 9:5"]
    );
}

#[test]
fn refuses_a_type_a_provider_says_it_listens_to_with_another_level() {
    // `listen` is `Yes` or `Experimental`; anything else can't listen.
    let odd = fake()
        .named("odd")
        .with_capabilities(Capabilities {
            channels: Some(ChannelSupport {
                types: vec![
                    ChannelTypeSupport {
                        listen: Support::No,
                        ..caps(ChannelKind::Slack, Support::Yes, Support::Yes, Support::Yes)
                    },
                    ChannelTypeSupport {
                        listen: Support::Required,
                        ..caps(
                            ChannelKind::Telegram,
                            Support::Yes,
                            Support::Yes,
                            Support::Yes,
                        )
                    },
                ],
            }),
            ..Capabilities::default()
        })
        .arc();
    // `Required` on places or `dm_only` is `Yes`.
    let lenient = fake()
        .named("lenient")
        .with_capabilities(Capabilities {
            channels: Some(ChannelSupport {
                types: vec![caps(
                    ChannelKind::Telegram,
                    Support::Required,
                    Support::Yes,
                    Support::Required,
                )],
            }),
            ..Capabilities::default()
        })
        .arc();
    let out = resolve(
        &format!(
            "channels:\n{SUPPORT}{ALERTS}  ops:\n    type: telegram\n    token: ${{OPS_BOT_TOKEN}}\n    chats: [-1001234567890]\n  dms:\n    type: telegram\n    token: ${{DMS_BOT_TOKEN}}\n    dm_only: true\nagents:\n{}{}",
            agent("support", "odd", "support, alerts"),
            agent("oncall", "lenient", "ops, dms"),
        ),
        vec![odd, lenient],
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "odd/channel-type | support | odd can't listen to slack channels | remove support from listens, or move support to a provider that can | 21:15",
            "odd/channel-type | support | odd can't listen to telegram channels | remove alerts from listens, or move support to a provider that can | 21:24",
        ]
    );
    let names: Vec<&str> = out.agents.iter().map(|a| a.spec.name.as_str()).collect();
    assert_eq!(names, ["oncall"]);
}

#[test]
fn drops_an_agent_whose_channel_has_errors() {
    // `broken` has a bad user ID; `again` reuses support's bot variable.
    let out = resolve(
        &format!(
            "channels:
{SUPPORT}{ALERTS}  broken:
    type: telegram
    token: ${{BROKEN_BOT_TOKEN}}
    users: [\"@bob\"]
  again:
    type: slack
    token: ${{SLACK_BOT_TOKEN}}
    app_token: ${{AGAIN_APP_TOKEN}}
agents:
{}{}{}",
            agent("support", "chatty", "support"),
            agent("oncall", "chatty", "alerts, broken"),
            agent("helper", "chatty", "again"),
        ),
        vec![listener().named("chatty").arc()],
    );
    let codes: Vec<&str> = out
        .channel_diagnostics
        .iter()
        .map(|d| d.code.as_str())
        .collect();
    assert_eq!(codes, ["channel/bad-id", "channel/shared-token"]);
    let names: Vec<&str> = out.agents.iter().map(|a| a.spec.name.as_str()).collect();
    assert_eq!(names, ["support"]);
}

#[test]
fn warns_once_per_agent_and_key_about_experimental_support() {
    let trying = fake()
        .named("trying")
        .with_capabilities(Capabilities {
            channels: Some(ChannelSupport {
                types: vec![ChannelTypeSupport {
                    kind: ChannelKind::Telegram,
                    listen: Support::Experimental {
                        feature: "channels through one gateway per profile".into(),
                    },
                    places: Support::Experimental {
                        feature: "Telegram chat limits".into(),
                    },
                    users: Support::Yes,
                    dm_only: Support::Yes,
                }],
            }),
            ..Capabilities::default()
        })
        .arc();
    let out = resolve(
        &format!(
            "channels:\n  ops:\n    type: telegram\n    token: ${{OPS_BOT_TOKEN}}\n    chats: [-1001234567890]\n{ALERTS}agents:\n{}",
            agent("oncall", "trying", "ops, alerts")
        ),
        vec![trying],
    );
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "trying/experimental | oncall | Escadre's trying support for Telegram chat limits is experimental | test it after apply, or remove chats from channels.ops | 5:5",
            "trying/experimental | oncall | Escadre's trying support for channels through one gateway per profile is experimental | test it after apply, or remove ops from listens | 13:15",
            "trying/experimental | oncall | Escadre's trying support for channels through one gateway per profile is experimental | test it after apply, or remove alerts from listens | 13:20",
        ]
    );
    assert_eq!(out.agents.len(), 1, "warnings don't stop the agent");
}

#[test]
fn uses_a_channel_listed_twice_once_and_reports_capability_diagnostics_once() {
    let picky = fake()
        .named("picky")
        .with_capabilities(Capabilities {
            channels: Some(ChannelSupport {
                types: vec![caps(
                    ChannelKind::Telegram,
                    Support::Experimental {
                        feature: "chat limits".into(),
                    },
                    Support::Yes,
                    Support::Yes,
                )],
            }),
            ..Capabilities::default()
        })
        .arc();
    let out = resolve(
        &format!(
            "channels:\n  ops:\n    type: telegram\n    token: ${{OPS_BOT_TOKEN}}\n    chats: [-1001234567890]\nagents:\n{}",
            agent("oncall", "picky", "ops, ops, ops")
        ),
        vec![picky],
    );
    // The experimental warning appears once, not three times
    assert_eq!(
        shown(&out.channel_diagnostics),
        [
            "picky/experimental | oncall | Escadre's picky support for chat limits is experimental | test it after apply, or remove chats from channels.ops | 5:5",
            "channel/listed-twice | oncall | oncall lists channel \"ops\" twice | - | 10:20",
            "channel/listed-twice | oncall | oncall lists channel \"ops\" twice | - | 10:25",
        ]
    );
    assert_eq!(out.agents.len(), 1);
    // The channel appears once in the agent's spec
    assert_eq!(out.agents[0].spec.channels.len(), 1);
}

#[test]
fn gives_providers_the_channels_in_listens_order_and_placeholders_for_their_secrets() {
    let out = resolve(
        &format!(
            "channels:\n{SUPPORT}{ALERTS}agents:\n{}",
            agent("support", "fake", "alerts, support")
        ),
        vec![listener().arc()],
    );
    assert_eq!(out.channel_diagnostics, vec![]);
    let agent = &out.agents[0];
    let names: Vec<&str> = agent.spec.channels.iter().map(ChannelSpec::name).collect();
    assert_eq!(names, ["alerts", "support"]);
    assert_eq!(
        agent.materialized,
        ["ALERTS_BOT_TOKEN", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"]
    );
    assert_eq!(
        agent.spec.vars["SLACK_APP_TOKEN"],
        Secret::placeholder("SLACK_APP_TOKEN")
    );
    assert_eq!(
        agent.resources[1..],
        [
            Resource {
                id: "mem:/support/channels/alerts".into(),
                label: "channels/alerts".into(),
                content: "ALERTS_BOT_TOKEN=${ALERTS_BOT_TOKEN}\n".into(),
                channel: Some("alerts".into()),
                uploads: Vec::new(),
            },
            Resource {
                id: "mem:/support/channels/support".into(),
                label: "channels/support".into(),
                content: "SLACK_BOT_TOKEN=${SLACK_BOT_TOKEN}\nSLACK_APP_TOKEN=${SLACK_APP_TOKEN}\n"
                    .into(),
                channel: Some("support".into()),
                uploads: Vec::new(),
            },
        ]
    );
    let values = [("SLACK_BOT_TOKEN".to_string(), "xoxb-1-example".to_string())].into();
    let with = agent.spec_with(&values);
    assert_eq!(with.vars["SLACK_BOT_TOKEN"].expose(), "xoxb-1-example");
    assert!(with.vars["SLACK_APP_TOKEN"].is_placeholder());
}

/// A listener with one flaw in what it asks for or marks.
fn flawed(materializes: &'static [&'static str], mark: Option<&'static str>) -> FakeProvider {
    fake()
        .with_capabilities(every_channel_feature())
        .with_render(move |a| {
            vec![Resource {
                id: format!("mem:/{}/x", a.name),
                label: "x".into(),
                content: String::new(),
                channel: mark.map(str::to_string),
                uploads: Vec::new(),
            }]
        })
        .with_materialized(materializes)
}

#[test]
fn refuses_providers_that_ask_for_or_mark_the_wrong_things() {
    let yaml = format!(
        "channels:\n{SUPPORT}agents:\n{}",
        agent("support", "fake", "support")
    );
    let errors = |provider: FakeProvider| shown(&resolve(&yaml, vec![provider.arc()]).diagnostics);
    assert_eq!(
        errors(flawed(
            &["SLACK_BOT_TOKEN", "AWS_SECRET_ACCESS_KEY"],
            Some("support")
        )),
        [
            "provider/bad-variable-request | support | fake asked for the value of AWS_SECRET_ACCESS_KEY, which support doesn't use | - | 7:3"
        ]
    );
    assert_eq!(
        errors(flawed(&["SLACK_BOT_TOKEN"], Some("elsewhere"))),
        [
            "provider/bad-channel-resource | support | fake marked x with channel elsewhere, which support doesn't listen to | - | 7:3"
        ]
    );
    assert_eq!(
        errors(flawed(&["SLACK_BOT_TOKEN"], None)),
        [
            "provider/bad-channel-resource | support | fake marked no resource with channel support, which support listens to | - | 7:3"
        ]
    );
}

#[test]
fn shows_channel_checks_first_in_file_order() {
    let yaml = format!(
        "channels:\n  support:\n    type: slack\n    token: plain\n    app_token: ${{SLACK_APP_TOKEN}}\nagents:\n{}",
        agent("support", "fake", "nope")
    );
    let out = resolve(
        &yaml,
        vec![
            fake()
                .with_check(|a| {
                    vec![Diagnostic::warning(
                        "fake/careful",
                        format!("careful with {}", a.name),
                    )]
                })
                .arc(),
        ],
    );
    let all: Vec<String> = out
        .all_diagnostics()
        .iter()
        .map(|d| d.code.clone())
        .collect();
    assert_eq!(
        all,
        [
            "channel/literal-secret",
            "channel/undefined",
            "fake/careful"
        ]
    );
    let mut unordered = out.channel_diagnostics.clone();
    unordered.reverse();
    let codes: Vec<String> = by_location(unordered)
        .iter()
        .map(|d| d.code.clone())
        .collect();
    assert_eq!(codes, ["channel/literal-secret", "channel/undefined"]);
}

#[test]
fn shows_the_config_files_diagnostics_by_place_then_envs_then_unlocated_ones() {
    let at = |code: &str, file: &str, line: usize, col: usize| {
        Diagnostic::warning(code, code).with_location(escadre_provider::Location {
            file: file.into(),
            line,
            col,
        })
    };
    let found = vec![
        Diagnostic::warning("unlocated/first", "x"),
        at("env/late", ".env", 1, 1),
        at("config/later", "escadre.yaml", 9, 5),
        Diagnostic::warning("unlocated/second", "x"),
        at("env/early", ".env", 1, 1),
        at("config/earlier", "escadre.yaml", 4, 5),
        at("config/same-line", "escadre.yaml", 4, 7),
    ];
    let codes: Vec<String> = core_order(found, "escadre.yaml")
        .into_iter()
        .map(|d| d.code)
        .collect();
    assert_eq!(
        codes,
        [
            "config/earlier",
            "config/same-line",
            "config/later",
            "env/late",
            "env/early",
            "unlocated/first",
            "unlocated/second"
        ]
    );
}
