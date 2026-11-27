//! Private agents (M9 spec §3.2, §4.1): one personal owner, and on each channel a provider that
//! enforces `users` and `dm_only`, `dm_only: true` and `users` equal to the owner's ID. These checks
//! replace M4's `users` and `dm_only` checks for a private agent; M4's other channel rules and
//! shared agents are unchanged.

mod common;

use std::sync::Arc;

use common::{FakeProvider, config_path, fake, resolver, test_host, write_config};
use escadre_core::{Audience, load_config, resolve_config};
use escadre_provider::{
    Capabilities, ChannelKind, ChannelSupport, ChannelTypeSupport, Diagnostic, Location,
    PathSegment, Provider, Support,
};

const ROLE: (&str, &str) = ("roles/assistant.md", "Answer Alice.\n");
/// Alice, with an ID for each channel type.
const PEOPLE: &str = "people:\n  \"@alice\":\n    slack: U024BE7LH\n    telegram: 123456789\n";
/// `owner` and `audience` of a private agent owned by Alice.
const PRIVATE: &str = "    owner: \"@alice\"\n    audience: private\n";
/// A Slack channel's keys that keep it to Alice's direct messages.
const SLACK_DM: &str = "    users: [U024BE7LH]\n    dm_only: true\n";
/// A Telegram channel's keys that keep it to Alice's direct messages.
const TELEGRAM_DM: &str = "    users: [123456789]\n    dm_only: true\n";
/// The fix's parentheses when no built-in provider enforces both keys.
const NONE_YET: &str = "no built-in provider does yet";

fn experimental() -> Support {
    Support::Experimental {
        feature: "direct message limits".into(),
    }
}

/// `name`, listening to Slack and Telegram with places limited, declaring `users` and `dm_only`.
fn provider(name: &str, users: Support, dm_only: Support) -> FakeProvider {
    provider_for(
        name,
        &[ChannelKind::Slack, ChannelKind::Telegram],
        users,
        dm_only,
    )
}

/// `name`, listening to the `kinds` only.
fn provider_for(
    name: &str,
    kinds: &[ChannelKind],
    users: Support,
    dm_only: Support,
) -> FakeProvider {
    let types = kinds
        .iter()
        .map(|kind| ChannelTypeSupport {
            kind: *kind,
            listen: Support::Yes,
            places: Support::Yes,
            users: users.clone(),
            dm_only: dm_only.clone(),
        })
        .collect();
    fake().named(name).with_capabilities(Capabilities {
        channels: Some(ChannelSupport { types }),
        ..Capabilities::default()
    })
}

/// `name`, enforcing both keys on both types, with `slack` as its Slack `listen` level and
/// listening to Telegram experimentally.
fn listening(name: &str, slack: Support) -> FakeProvider {
    let mut capabilities = provider(name, Support::Yes, Support::Yes).capabilities();
    for types in &mut capabilities.channels.as_mut().unwrap().types {
        types.listen = match types.kind {
            ChannelKind::Slack => slack.clone(),
            ChannelKind::Telegram => experimental(),
        };
    }
    fake().named(name).with_capabilities(capabilities)
}

/// The channel `name` of type `kind`, with its own token variables, then `keys`.
fn channel(name: &str, kind: &str, keys: &str) -> String {
    let var = name.to_uppercase().replace('-', "_");
    let app = match kind {
        "slack" => format!("    app_token: ${{{var}_APP_TOKEN}}\n"),
        _ => String::new(),
    };
    format!("  {name}:\n    type: {kind}\n    token: ${{{var}_BOT_TOKEN}}\n{app}{keys}")
}

/// `people`, the `channels` (if any), and `assistant` on `provider` with `lines` after
/// `provider`, listening to `listens`.
fn config(
    people: &str,
    channels: &[String],
    provider: &str,
    lines: &str,
    listens: &[&str],
) -> String {
    let channels = match channels {
        [] => String::new(),
        _ => format!("channels:\n{}", channels.concat()),
    };
    let listens = match listens {
        [] => String::new(),
        _ => format!("    listens: [{}]\n", listens.join(", ")),
    };
    format!(
        "{people}{channels}agents:\n  assistant:\n    provider: {provider}\n{lines}    role: ./roles/assistant.md\n{listens}"
    )
}

/// Every diagnostic of `yaml` (which must load cleanly), in the order `validate` prints them, and
/// the agents that resolved with their audience. `providers` are the built-ins, in order.
fn resolve(
    yaml: &str,
    providers: Vec<Arc<dyn Provider>>,
) -> (Vec<Diagnostic>, Vec<(String, Audience)>) {
    let dir = write_config(yaml, &[ROLE]);
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![], "{yaml}");
    let out = resolve_config(&loaded.config.unwrap(), &resolver(providers), &test_host());
    let agents = out
        .agents
        .iter()
        .map(|a| (a.spec.name.clone(), a.audience))
        .collect();
    (out.all_diagnostics(), agents)
}

/// `resolve`, without locations: tests compare codes, messages, fixes, agents and paths.
fn found(
    yaml: &str,
    providers: Vec<Arc<dyn Provider>>,
) -> (Vec<Diagnostic>, Vec<(String, Audience)>) {
    let (mut diagnostics, agents) = resolve(yaml, providers);
    for d in &mut diagnostics {
        d.location = None;
    }
    (diagnostics, agents)
}

fn path(segments: &[&str]) -> Vec<PathSegment> {
    segments.iter().map(|s| PathSegment::from(*s)).collect()
}

/// `agents.assistant.listens[i]`.
fn listens(i: usize) -> Vec<PathSegment> {
    let mut at = path(&["agents", "assistant", "listens"]);
    at.push(i.into());
    at
}

/// An error found while checking `assistant`.
fn error(code: &str, message: &str, fix: &str, at: Vec<PathSegment>) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent("assistant")
        .with_path(at)
}

/// `audience/unsupported` for `listens[i]`, on a channel of type `kind`, with `provider`'s
/// `reason` and the fix's list of built-ins.
fn unsupported(provider: &str, i: usize, kind: &str, reason: &str, list: &str) -> Diagnostic {
    error(
        "audience/unsupported",
        &format!("assistant is private, but {provider} {reason} on {kind} channels"),
        &format!(
            "make assistant shared, or move it to a provider that enforces dm_only and users on {kind} channels ({list})"
        ),
        listens(i),
    )
}

fn not_dm_only(channel: &str, fix: &str, at: Vec<PathSegment>) -> Diagnostic {
    error(
        "audience/not-dm-only",
        &format!("assistant is private, so channels.{channel} must be dm_only"),
        fix,
        at,
    )
}

fn users(channel: &str, id: &str, at: Vec<PathSegment>) -> Diagnostic {
    error(
        "audience/users",
        &format!("assistant is private, so channels.{channel} must answer @alice only"),
        &format!("set users: [{id}] in channels.{channel}"),
        at,
    )
}

fn private_assistant() -> Vec<(String, Audience)> {
    vec![("assistant".to_string(), Audience::Private)]
}

#[test]
fn refuses_a_private_channel_unless_the_provider_enforces_users_and_dm_only() {
    use Support::{No, Required, Yes};
    let exp = experimental;
    // (users, dm_only, what `audience/unsupported` says the provider lacks)
    let cases: [(Support, Support, Option<&str>); 16] = [
        (No, No, Some("can't enforce dm_only or users")),
        (No, Yes, Some("can't enforce users")),
        (No, Required, Some("can't enforce dm_only or users")),
        (
            No,
            exp(),
            Some("can't enforce users and only has experimental support for dm_only"),
        ),
        (Yes, No, Some("can't enforce dm_only")),
        (Yes, Yes, None),
        (Yes, Required, Some("can't enforce dm_only")),
        (
            Yes,
            exp(),
            Some("only has experimental support for dm_only"),
        ),
        (Required, No, Some("can't enforce dm_only")),
        (Required, Yes, None),
        (Required, Required, Some("can't enforce dm_only")),
        (
            Required,
            exp(),
            Some("only has experimental support for dm_only"),
        ),
        (
            exp(),
            No,
            Some("can't enforce dm_only and only has experimental support for users"),
        ),
        (exp(), Yes, Some("only has experimental support for users")),
        (
            exp(),
            Required,
            Some("can't enforce dm_only and only has experimental support for users"),
        ),
        (
            exp(),
            exp(),
            Some("only has experimental support for dm_only and users"),
        ),
    ];
    for (users_level, dm_only_level, reason) in cases {
        let fake = || provider("fake", users_level.clone(), dm_only_level.clone()).arc();
        // Channels written for Alice's direct messages, and channels with neither key, where M4
        // would ask for `users` (`Required`) and complain about each key set.
        let written = config(
            PEOPLE,
            &[
                channel("assistant-dm", "slack", SLACK_DM),
                channel("assistant-tg", "telegram", TELEGRAM_DM),
            ],
            "fake",
            PRIVATE,
            &["assistant-dm", "assistant-tg"],
        );
        let bare = config(
            PEOPLE,
            &[
                channel("assistant-dm", "slack", ""),
                channel("assistant-tg", "telegram", ""),
            ],
            "fake",
            PRIVATE,
            &["assistant-dm", "assistant-tg"],
        );
        let case = format!("users {users_level:?}, dm_only {dm_only_level:?}");
        match reason {
            None => {
                assert_eq!(
                    found(&written, vec![fake()]),
                    (vec![], private_assistant()),
                    "{case}"
                );
                let dm = path(&["channels", "assistant-dm"]);
                let tg = path(&["channels", "assistant-tg"]);
                assert_eq!(
                    found(&bare, vec![fake()]).0,
                    vec![
                        not_dm_only(
                            "assistant-dm",
                            "add dm_only: true to channels.assistant-dm",
                            dm.clone()
                        ),
                        users("assistant-dm", "U024BE7LH", dm),
                        not_dm_only(
                            "assistant-tg",
                            "add dm_only: true to channels.assistant-tg",
                            tg.clone()
                        ),
                        users("assistant-tg", "123456789", tg),
                    ],
                    "{case}"
                );
            }
            Some(reason) => {
                let expected = vec![
                    unsupported("fake", 0, "slack", reason, NONE_YET),
                    unsupported("fake", 1, "telegram", reason, NONE_YET),
                ];
                assert_eq!(
                    found(&written, vec![fake()]),
                    (expected.clone(), vec![]),
                    "{case}"
                );
                assert_eq!(found(&bare, vec![fake()]), (expected, vec![]), "{case}");
            }
        }
    }
}

#[test]
fn lists_the_built_in_providers_that_enforce_both_in_built_in_order() {
    let builtins = vec![
        provider("weak", Support::Required, Support::No).arc(),
        provider("strict", Support::Required, Support::Yes).arc(),
        fake().named("plain").arc(),
        provider("trial", Support::Yes, experimental()).arc(),
        provider_for(
            "slack-dm",
            &[ChannelKind::Slack],
            Support::Yes,
            Support::Yes,
        )
        .arc(),
        provider("open", Support::Yes, Support::Yes).arc(),
        // Enforces both, but can't listen to Slack: it can't run a Slack agent at all.
        listening("deaf-slack", Support::No).arc(),
        // Listening is experimental: it would work.
        listening("gateway", experimental()).arc(),
    ];
    let yaml = config(
        PEOPLE,
        &[
            channel("assistant-dm", "slack", SLACK_DM),
            channel("assistant-tg", "telegram", TELEGRAM_DM),
        ],
        "weak",
        PRIVATE,
        &["assistant-dm", "assistant-tg"],
    );
    assert_eq!(
        found(&yaml, builtins).0,
        vec![
            unsupported(
                "weak",
                0,
                "slack",
                "can't enforce dm_only",
                "strict, slack-dm, open, gateway"
            ),
            unsupported(
                "weak",
                1,
                "telegram",
                "can't enforce dm_only",
                "strict, open, deaf-slack, gateway"
            ),
        ]
    );
}

#[test]
fn asks_a_private_agent_for_one_personal_owner() {
    let fake = || fake().arc();
    assert_eq!(
        found(
            &config("", &[], "fake", "    audience: private\n", &[]),
            vec![fake()]
        ),
        (
            vec![error(
                "audience/needs-owner",
                "assistant is private, so it needs an owner",
                "add owner: \"@you\"",
                path(&["agents", "assistant", "audience"]),
            )],
            vec![]
        )
    );
    let team = "    owner: \"@acme/support\"\n    audience: private\n";
    assert_eq!(
        found(&config("", &[], "fake", team, &[]), vec![fake()]),
        (
            vec![error(
                "audience/team-owner",
                "\"@acme/support\" is a team, and a private agent belongs to one person",
                "make assistant shared, or give it a personal owner",
                path(&["agents", "assistant", "owner"]),
            )],
            vec![]
        )
    );
    for owner in ["alice@acme.com", "\"@alice\""] {
        let lines = format!("    owner: {owner}\n    audience: private\n");
        assert_eq!(
            found(&config("", &[], "fake", &lines, &[]), vec![fake()]),
            (vec![], private_assistant()),
            "{owner}"
        );
    }
}

#[test]
fn checks_the_channels_of_a_private_agent_without_a_personal_owner_for_dm_only_only() {
    let fake = || provider("fake", Support::Yes, Support::Yes).arc();
    let dm = path(&["channels", "assistant-dm"]);
    let channels = [channel("assistant-dm", "slack", "")];
    let team = "    owner: \"@acme/support\"\n    audience: private\n";
    assert_eq!(
        found(
            &config(PEOPLE, &channels, "fake", team, &["assistant-dm"]),
            vec![fake()]
        )
        .0,
        vec![
            not_dm_only(
                "assistant-dm",
                "add dm_only: true to channels.assistant-dm",
                dm.clone()
            ),
            error(
                "audience/team-owner",
                "\"@acme/support\" is a team, and a private agent belongs to one person",
                "make assistant shared, or give it a personal owner",
                path(&["agents", "assistant", "owner"]),
            ),
        ]
    );
    let unowned = "    audience: private\n";
    assert_eq!(
        found(
            &config(PEOPLE, &channels, "fake", unowned, &["assistant-dm"]),
            vec![fake()]
        )
        .0,
        vec![
            not_dm_only(
                "assistant-dm",
                "add dm_only: true to channels.assistant-dm",
                dm
            ),
            error(
                "audience/needs-owner",
                "assistant is private, so it needs an owner",
                "add owner: \"@you\"",
                path(&["agents", "assistant", "audience"]),
            ),
        ]
    );
}

#[test]
fn asks_for_the_owners_id_in_people_where_it_belongs() {
    let fake = || provider("fake", Support::Yes, Support::Yes).arc();
    let no_person = |kind: &str, owner: &str, fix: &str, at: Vec<PathSegment>| {
        error(
            "audience/no-person",
            &format!(
                "assistant is private and listens on {kind}, but people has no {kind} ID for {owner}"
            ),
            fix,
            at,
        )
    };
    // Alice is in `people`, without a Slack ID: the diagnostic points at her entry.
    let telegram_only = "people:\n  \"@alice\":\n    telegram: 123456789\n";
    let yaml = config(
        telegram_only,
        &[channel("assistant-dm", "slack", SLACK_DM)],
        "fake",
        PRIVATE,
        &["assistant-dm"],
    );
    let (all, agents) = resolve(&yaml, vec![fake()]);
    assert_eq!(
        all,
        vec![
            no_person(
                "slack",
                "@alice",
                "add the owner's Slack member ID as people.\"@alice\".slack",
                path(&["people", "@alice"]),
            )
            .with_location(Location {
                file: "escadre.yaml".into(),
                line: 2,
                col: 3,
            })
        ]
    );
    assert_eq!(agents, vec![]);
    // Not in `people` at all: at the agent's owner.
    let yaml = config(
        "",
        &[channel("assistant-tg", "telegram", TELEGRAM_DM)],
        "fake",
        PRIVATE,
        &["assistant-tg"],
    );
    assert_eq!(
        found(&yaml, vec![fake()]).0,
        vec![no_person(
            "telegram",
            "@alice",
            "add the owner's Telegram user ID as people.\"@alice\".telegram",
            path(&["agents", "assistant", "owner"]),
        )]
    );
    // Matched case-insensitively: the message names the owner as the agent writes it, the fix
    // the key as `people` writes it.
    let slack_only = "people:\n  \"@alice\":\n    slack: U024BE7LH\n";
    let lines = "    owner: \"@Alice\"\n    audience: private\n";
    let yaml = config(
        slack_only,
        &[
            channel("assistant-dm", "slack", SLACK_DM),
            channel("assistant-tg", "telegram", TELEGRAM_DM),
        ],
        "fake",
        lines,
        &["assistant-dm", "assistant-tg"],
    );
    assert_eq!(
        found(&yaml, vec![fake()]).0,
        vec![no_person(
            "telegram",
            "@Alice",
            "add the owner's Telegram user ID as people.\"@alice\".telegram",
            path(&["people", "@alice"]),
        )]
    );
    // An ID `people/bad-id` refuses is reported there only.
    let bad = "people:\n  \"@alice\":\n    slack: bob\n";
    let yaml = config(
        bad,
        &[channel("assistant-dm", "slack", SLACK_DM)],
        "fake",
        PRIVATE,
        &["assistant-dm"],
    );
    assert_eq!(
        found(&yaml, vec![fake()]).0,
        vec![
            Diagnostic::error("people/bad-id", "\"bob\" isn't a Slack member ID")
                .with_fix(
                    "copy the member ID from the person's Slack profile, for example U024BE7LH"
                )
                .with_path(path(&["people", "@alice", "slack"]))
        ]
    );
}

#[test]
fn requires_dm_only_on_each_channel_of_a_private_agent() {
    let fake = || provider("fake", Support::Yes, Support::Yes).arc();
    let dm = || path(&["channels", "assistant-dm"]);
    let add = "add dm_only: true to channels.assistant-dm";
    for (kind, keys, fix, at) in [
        ("slack", "    users: [U024BE7LH]\n", add, dm()),
        (
            "slack",
            "    users: [U024BE7LH]\n    dm_only: false\n",
            add,
            path(&["channels", "assistant-dm", "dm_only"]),
        ),
        (
            "slack",
            "    channel: C0123456789\n    users: [U024BE7LH]\n",
            "replace channel with dm_only: true in channels.assistant-dm",
            dm(),
        ),
        (
            "telegram",
            "    chats: [-1001234567890]\n    users: [123456789]\n",
            "replace chats with dm_only: true in channels.assistant-dm",
            dm(),
        ),
    ] {
        let yaml = config(
            PEOPLE,
            &[channel("assistant-dm", kind, keys)],
            "fake",
            PRIVATE,
            &["assistant-dm"],
        );
        assert_eq!(
            found(&yaml, vec![fake()]),
            (vec![not_dm_only("assistant-dm", fix, at)], vec![]),
            "{keys}"
        );
    }
}

#[test]
fn requires_users_to_be_the_owner_alone() {
    let fake = || provider("fake", Support::Yes, Support::Yes).arc();
    let listed = || path(&["channels", "assistant-dm", "users"]);
    for (kind, keys, id, at) in [
        (
            "slack",
            "    dm_only: true\n",
            "U024BE7LH",
            path(&["channels", "assistant-dm"]),
        ),
        (
            "slack",
            "    users: [U0BOBBOB1]\n    dm_only: true\n",
            "U024BE7LH",
            listed(),
        ),
        (
            "slack",
            "    users: [U024BE7LH, U0BOBBOB1]\n    dm_only: true\n",
            "U024BE7LH",
            listed(),
        ),
        (
            "telegram",
            "    users: [987654321]\n    dm_only: true\n",
            "123456789",
            listed(),
        ),
    ] {
        let yaml = config(
            PEOPLE,
            &[channel("assistant-dm", kind, keys)],
            "fake",
            PRIVATE,
            &["assistant-dm"],
        );
        assert_eq!(
            found(&yaml, vec![fake()]),
            (vec![users("assistant-dm", id, at)], vec![]),
            "{keys}"
        );
    }
}

#[test]
fn skips_a_channels_other_checks_once_its_provider_cant_enforce_them() {
    // Slack: neither key. Telegram: both.
    let mixed = Capabilities {
        channels: Some(ChannelSupport {
            types: vec![
                ChannelTypeSupport {
                    kind: ChannelKind::Slack,
                    listen: Support::Yes,
                    places: Support::Yes,
                    users: Support::No,
                    dm_only: Support::No,
                },
                ChannelTypeSupport {
                    kind: ChannelKind::Telegram,
                    listen: Support::Yes,
                    places: Support::Yes,
                    users: Support::Yes,
                    dm_only: Support::Yes,
                },
            ],
        }),
        ..Capabilities::default()
    };
    let yaml = config(
        "people:\n  \"@alice\":\n    telegram: 123456789\n",
        &[
            channel("assistant-dm", "slack", ""),
            channel("assistant-tg", "telegram", ""),
        ],
        "fake",
        PRIVATE,
        &["assistant-tg", "assistant-dm"],
    );
    let tg = path(&["channels", "assistant-tg"]);
    assert_eq!(
        found(&yaml, vec![fake().with_capabilities(mixed).arc()]).0,
        vec![
            not_dm_only(
                "assistant-tg",
                "add dm_only: true to channels.assistant-tg",
                tg.clone()
            ),
            users("assistant-tg", "123456789", tg),
            unsupported(
                "fake",
                1,
                "slack",
                "can't enforce dm_only or users",
                NONE_YET
            ),
        ]
    );
}

#[test]
fn lets_a_private_agent_listen_where_listening_is_experimental() {
    let mut capabilities = provider("fake", Support::Required, Support::Yes).capabilities();
    for kind in &mut capabilities.channels.as_mut().unwrap().types {
        kind.listen = Support::Experimental {
            feature: "channels through one gateway".into(),
        };
    }
    let yaml = config(
        PEOPLE,
        &[channel("assistant-dm", "slack", SLACK_DM)],
        "fake",
        PRIVATE,
        &["assistant-dm"],
    );
    assert_eq!(
        found(&yaml, vec![fake().with_capabilities(capabilities).arc()]),
        (
            vec![
                Diagnostic::warning(
                    "fake/experimental",
                    "Escadre's fake support for channels through one gateway is experimental"
                )
                .with_fix("test it after apply, or remove assistant-dm from listens")
                .with_agent("assistant")
                .with_path(listens(0))
            ],
            private_assistant()
        )
    );
    // The private rules still run there: a provider that can't enforce dm_only is refused.
    let mut capabilities = provider("fake", Support::Required, Support::No).capabilities();
    for kind in &mut capabilities.channels.as_mut().unwrap().types {
        kind.listen = experimental();
    }
    assert_eq!(
        found(&yaml, vec![fake().with_capabilities(capabilities).arc()]),
        (
            vec![
                Diagnostic::warning(
                    "fake/experimental",
                    "Escadre's fake support for direct message limits is experimental"
                )
                .with_fix("test it after apply, or remove assistant-dm from listens")
                .with_agent("assistant")
                .with_path(listens(0)),
                unsupported("fake", 0, "slack", "can't enforce dm_only", NONE_YET),
            ],
            vec![]
        )
    );
}

#[test]
fn keeps_m4s_other_channel_rules_for_a_private_agent() {
    // A type the provider can't listen to at all stays M4's `channel-type`.
    let slack_only = provider_for("fake", &[ChannelKind::Slack], Support::Yes, Support::Yes);
    let yaml = config(
        PEOPLE,
        &[channel("assistant-tg", "telegram", "")],
        "fake",
        PRIVATE,
        &["assistant-tg"],
    );
    assert_eq!(
        found(&yaml, vec![slack_only.arc()]).0,
        vec![error(
            "fake/channel-type",
            "fake can't listen to telegram channels",
            "remove assistant-tg from listens, or move assistant to a provider that can",
            listens(0),
        )]
    );
    // So does a type it declares with listening `No`.
    let mut capabilities = provider("fake", Support::No, Support::No).capabilities();
    for kind in &mut capabilities.channels.as_mut().unwrap().types {
        kind.listen = Support::No;
    }
    assert_eq!(
        found(&yaml, vec![fake().with_capabilities(capabilities).arc()]).0,
        vec![error(
            "fake/channel-type",
            "fake can't listen to telegram channels",
            "remove assistant-tg from listens, or move assistant to a provider that can",
            listens(0),
        )]
    );
    // A provider without channels stays M4's `no-channels`.
    let yaml = config(
        PEOPLE,
        &[channel("assistant-dm", "slack", SLACK_DM)],
        "fake",
        PRIVATE,
        &["assistant-dm"],
    );
    assert_eq!(
        found(&yaml, vec![fake().arc()]).0,
        vec![error(
            "fake/no-channels",
            "fake agents can't listen to channels",
            "remove listens",
            path(&["agents", "assistant", "listens"]),
        )]
    );
    // `channel-place` next to the private rule it breaks.
    let mut capabilities = provider("fake", Support::Yes, Support::Yes).capabilities();
    for kind in &mut capabilities.channels.as_mut().unwrap().types {
        kind.places = Support::No;
    }
    let yaml = config(
        PEOPLE,
        &[channel(
            "assistant-dm",
            "slack",
            "    channel: C0123456789\n    users: [U024BE7LH]\n",
        )],
        "fake",
        PRIVATE,
        &["assistant-dm"],
    );
    assert_eq!(
        found(&yaml, vec![fake().with_capabilities(capabilities).arc()]).0,
        vec![
            not_dm_only(
                "assistant-dm",
                "replace channel with dm_only: true in channels.assistant-dm",
                path(&["channels", "assistant-dm"]),
            ),
            error(
                "fake/channel-place",
                "fake can't keep a Slack bot to one channel",
                "remove channel from channels.assistant-dm, or move assistant to a provider that can",
                path(&["channels", "assistant-dm", "channel"]),
            ),
        ]
    );
}

#[test]
fn lets_a_private_agent_without_channels_pass() {
    let yaml = config("", &[], "fake", PRIVATE, &[]);
    for without_listens in [fake(), provider("fake", Support::No, Support::No)] {
        assert_eq!(
            found(&yaml, vec![without_listens.arc()]),
            (vec![], private_assistant())
        );
    }
}

#[test]
fn leaves_shared_agents_to_m4s_channel_checks() {
    let fake = || provider("fake", Support::Required, Support::No).arc();
    let channels = [channel("assistant-dm", "slack", "    dm_only: true\n")];
    let m4 = vec![
        error(
            "fake/channel-needs-users",
            "fake answers nobody on assistant-dm unless you list users",
            "add users to channels.assistant-dm, for example users: [U024BE7LH]",
            path(&["channels", "assistant-dm"]),
        ),
        error(
            "fake/channel-dm-only",
            "fake can't limit a channel to direct messages",
            "remove dm_only from channels.assistant-dm, or move assistant to a provider that can",
            path(&["channels", "assistant-dm", "dm_only"]),
        ),
    ];
    for lines in [
        "",
        "    audience: shared\n",
        "    owner: \"@acme/support\"\n",
        "    owner: \"@alice\"\n    audience: shared\n",
    ] {
        let yaml = config(PEOPLE, &channels, "fake", lines, &["assistant-dm"]);
        assert_eq!(found(&yaml, vec![fake()]), (m4.clone(), vec![]), "{lines}");
    }
}

/// A fake token: `looks_secret` holds for it, and not for its uppercase spelling.
const SECRET: &str = "ghp_FAKEfake0123456789FAKEfake0123456789";

#[test]
fn never_shows_a_secret_looking_owner_or_people_key() {
    let fake = || provider("fake", Support::Yes, Support::Yes).arc();
    let channels = [channel("assistant-dm", "slack", SLACK_DM)];
    // A secret-looking owner, personal or a team, is `owner/format`'s alone (DECISIONS 130 (b)):
    // no `audience/*` row quotes it.
    for owner in [format!("@{SECRET}"), format!("@acme/{SECRET}")] {
        let lines = format!("    owner: \"{owner}\"\n    audience: private\n");
        let (all, agents) = found(
            &config("", &channels, "fake", &lines, &["assistant-dm"]),
            vec![fake()],
        );
        let codes: Vec<&str> = all.iter().map(|d| d.code.as_str()).collect();
        assert_eq!((codes, agents), (vec!["owner/format"], vec![]), "{owner}");
        assert!(!format!("{all:?}").contains("FAKEfake"), "{all:?}");
    }
    // The owner's `people` key looks secret though the owner doesn't: the key is refused by
    // `people/format` alone (DECISIONS 132), and no `audience/*` row points at it.
    let people = format!("people:\n  \"@{SECRET}\":\n    telegram: 123456789\n");
    let owner = format!("@{}", SECRET.to_uppercase());
    let lines = format!("    owner: \"{owner}\"\n    audience: private\n");
    let (all, _) = resolve(
        &config(&people, &channels, "fake", &lines, &["assistant-dm"]),
        vec![fake()],
    );
    assert_eq!(
        all,
        vec![
            Diagnostic::error(
                "people/format",
                "people key isn't an email or a @handle (it looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("use an email, or a quoted \"@handle\"")
            .with_path(path(&["people"]))
            .with_location(Location {
                file: "escadre.yaml".into(),
                line: 2,
                col: 3,
            })
        ]
    );
}
