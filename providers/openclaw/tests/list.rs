//! What `import` lists for `openclaw` (M7 spec §7.3): the entries of `agents.entries`, the
//! channels Escadre's bindings route to them with their tokens moved to variables, no rights, and
//! a fixture per row.

use std::collections::{BTreeMap, BTreeSet};

use escadre_openclaw::OpenClaw;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    ChannelSpec, Diagnostic, DirEntry, Error, FileSystem, ImportedAgent, ImportedSecret,
    ListContext, Provider, ProviderContext, ReadOnlyFs, Result, Unsupported,
};
use serde_json::{Value, json};

const HOME: &str = "/home/me";
const C: &str = "/home/me/.openclaw/openclaw.json";
const W: &str = "/home/me/agents/support";
/// Text shaped like a token (DECISIONS 74's prefixes), obviously fake.
const TOKEN: &str = "ghp_testtoken0123456789abcdefghijABCDEF";
const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";

fn list_on(fs: &dyn FileSystem) -> std::result::Result<Vec<ImportedAgent>, Error> {
    let read_only = ReadOnlyFs::new(fs, "openclaw", "listing");
    OpenClaw.list(&ListContext {
        host: ProviderContext {
            fs: &read_only,
            home: HOME.into(),
            env: BTreeMap::new(),
            env_present: BTreeSet::new(),
            http: None,
            account: None,
            system_root: "/".into(),
            state: None,
        },
        paths: Vec::new(),
    })
}

fn fs_with(doc: &Value) -> MemoryFs {
    let fs = MemoryFs::new();
    fs.set(C, &serde_json::to_string_pretty(doc).unwrap());
    fs.set(&format!("{W}/AGENTS.md"), "Answer.\n");
    fs
}

fn list(doc: &Value) -> std::result::Result<Vec<ImportedAgent>, Error> {
    let fs = fs_with(doc);
    let listed = list_on(&fs);
    assert!(fs.ops().is_empty(), "list never writes");
    listed
}

fn entry() -> Value {
    json!({ "contextInjection": "always", "workspace": W, "model": "anthropic/claude-opus-4-6" })
}

fn doc(entry: Value, accounts: Value, bindings: Value) -> Value {
    json!({
        "agents": { "ownership": "explicit", "entries": { "support": entry } },
        "channels": { "slack": { "accounts": accounts } },
        "bindings": bindings
    })
}

fn binding(comment: Option<&str>, matched: Value) -> Value {
    let mut b = json!({ "agentId": "support", "match": matched });
    if let Some(c) = comment {
        b["comment"] = json!(c);
    }
    b
}

fn slack(account: &str) -> Value {
    json!({ "accountId": account, "channel": "slack" })
}

const SET_IT: &str = "set its comment to escadre:<its accountId> (escadre:<its accountId>:<peer id> for a place), then rerun escadre import";

/// A Slack match on account `support` limited to channel `id`.
fn place(id: &str) -> Value {
    json!({ "accountId": "support", "channel": "slack", "peer": { "kind": "channel", "id": id } })
}

/// `support` with a Telegram account `alerts`, routed by `bindings`.
fn tg_doc(bindings: Value) -> Value {
    json!({
        "agents": { "ownership": "explicit", "entries": { "support": entry() } },
        "channels": { "telegram": { "accounts": { "alerts": { "botToken": "123:abc" } } } },
        "bindings": bindings
    })
}

fn tg_binding(comment: &str, peer: Value) -> Value {
    binding(
        Some(comment),
        json!({ "accountId": "alerts", "channel": "telegram", "peer": peer }),
    )
}

fn row(l: &str, m: &str, f: Option<&str>) -> Unsupported {
    let r = Unsupported::new(l, m);
    match f {
        Some(f) => r.with_fix(f),
        None => r,
    }
}

#[test]
fn moves_channel_tokens_to_variables_and_lists_no_rights() {
    let accounts =
        json!({ "support": { "appToken": "xapp-canary-1", "botToken": "xoxb-canary-1" } });
    let bindings = json!([binding(Some("escadre:support"), slack("support"))]);
    let agent = list(&doc(entry(), accounts, bindings)).unwrap().remove(0);
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        (
            agent.name.as_str(),
            agent.identity.as_str(),
            agent.native.as_str(),
            agent.name_is_native,
            agent.model.as_deref(),
            agent.workspace.as_deref(),
            agent.role.as_str(),
        ),
        (
            "support",
            "support",
            "agents.entries.support",
            true,
            Some("anthropic/claude-opus-4-6"),
            Some(W),
            "Answer.\n",
        )
    );
    assert_eq!(
        agent.channels,
        [ChannelSpec::Slack {
            name: "support".into(),
            token: "SUPPORT_SLACK_BOT_TOKEN".into(),
            app_token: "SUPPORT_SLACK_APP_TOKEN".into(),
            channel: None,
            users: vec![],
            dm_only: false,
        }]
    );
    assert_eq!(
        agent.vars["SUPPORT_SLACK_BOT_TOKEN"].expose(),
        "xoxb-canary-1"
    );
    assert_eq!(
        agent.vars["SUPPORT_SLACK_APP_TOKEN"].expose(),
        "xapp-canary-1"
    );
    assert_eq!(
        agent.secrets,
        [
            ImportedSecret {
                name: "SUPPORT_SLACK_BOT_TOKEN".into(),
                from: "~/.openclaw/openclaw.json (channels.slack.accounts.support.botToken)".into(),
            },
            ImportedSecret {
                name: "SUPPORT_SLACK_APP_TOKEN".into(),
                from: "~/.openclaw/openclaw.json (channels.slack.accounts.support.appToken)".into(),
            },
        ]
    );
    assert_eq!(
        agent.files,
        [
            format!("file:{W}/AGENTS.md"),
            format!("file:{C}#/agents/entries/support"),
            format!("file:{C}#/channels/slack/accounts/support"),
            format!("file:{C}#/bindings/[comment=escadre:support]"),
        ]
    );
    assert!(
        agent.rights.allow.is_empty()
            && agent.rights.ask.is_empty()
            && agent.rights.deny.is_empty()
    );
    assert!(
        !format!("{agent:?}").contains("canary"),
        "Debug never shows a token"
    );
}

/// §7.2: Telegram `chats` and the channels follow the reverse file order of their bindings, and
/// an agent without Escadre's bindings listens to nothing. A channel's name holds no digit-first
/// variable: `<C>` is §7.4's part of a name.
#[test]
fn lists_channels_and_places_in_reverse_binding_order() {
    let document = json!({
        "agents": { "ownership": "explicit", "entries": { "support": entry(), "quiet": {
            "contextInjection": "always", "workspace": "/home/me/agents/quiet" } } },
        "channels": {
            "slack": { "accounts": { "help-desk": { "botToken": "xoxb-1", "appToken": "xapp-1" } } },
            "telegram": { "accounts": { "alerts": { "botToken": "123:abc" } } }
        },
        "bindings": [
            binding(Some("escadre:alerts:-1002"), json!({ "accountId": "alerts", "channel": "telegram", "peer": { "kind": "group", "id": "-1002" } })),
            binding(Some("escadre:alerts:-1001"), json!({ "accountId": "alerts", "channel": "telegram", "peer": { "kind": "group", "id": "-1001" } })),
            binding(Some("escadre:help-desk:C0123456789"), json!({ "accountId": "help-desk", "channel": "slack", "peer": { "kind": "channel", "id": "C0123456789" } })),
            { "agentId": "someone-else", "match": { "channel": "slack" } },
        ]
    });
    let fs = fs_with(&document);
    fs.set("/home/me/agents/quiet/AGENTS.md", "Stay quiet.\n");
    fs.set(&format!("{W}/skills/triage/SKILL.md"), "Triage.\n");
    let agents = list_on(&fs).unwrap();
    let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["support", "quiet"], "in file order");
    let (support, quiet) = (&agents[0], &agents[1]);
    assert_eq!(support.unsupported, []);
    assert_eq!(
        support.channels,
        [
            ChannelSpec::Slack {
                name: "help-desk".into(),
                token: "HELP_DESK_SLACK_BOT_TOKEN".into(),
                app_token: "HELP_DESK_SLACK_APP_TOKEN".into(),
                channel: Some("C0123456789".into()),
                users: vec![],
                dm_only: false,
            },
            ChannelSpec::Telegram {
                name: "alerts".into(),
                token: "ALERTS_TELEGRAM_BOT_TOKEN".into(),
                chats: vec!["-1001".into(), "-1002".into()],
                users: vec![],
                dm_only: false,
            },
        ]
    );
    assert_eq!(
        support.vars["ALERTS_TELEGRAM_BOT_TOKEN"].expose(),
        "123:abc"
    );
    assert_eq!(support.skills.len(), 1);
    assert_eq!(
        support.files,
        [
            format!("file:{W}/AGENTS.md"),
            format!("file:{W}/skills/triage/SKILL.md"),
            format!("file:{C}#/agents/entries/support"),
            format!("file:{C}#/channels/slack/accounts/help-desk"),
            format!("file:{C}#/bindings/[comment=escadre:help-desk:C0123456789]"),
            format!("file:{C}#/channels/telegram/accounts/alerts"),
            format!("file:{C}#/bindings/[comment=escadre:alerts:-1001]"),
            format!("file:{C}#/bindings/[comment=escadre:alerts:-1002]"),
        ]
    );
    assert_eq!(
        (
            quiet.channels.len(),
            quiet.vars.len(),
            quiet.unsupported.len()
        ),
        (0, 0, 0)
    );
}

#[test]
fn says_why_each_entry_cant_be_imported_as_it_is() {
    let ok_accounts = || json!({ "support": { "appToken": "xapp-1", "botToken": "xoxb-1" } });
    let one = |b: Value| json!([b]);
    let label = "agents.entries.support";
    let cases: Vec<(Value, Vec<Unsupported>)> = vec![
        (
            doc(json!({ "workspace": W }), json!({}), json!([])),
            vec![row(
                label,
                "has no contextInjection \"always\", and Escadre always writes it",
                Some("add \"contextInjection\": \"always\" to it, then rerun escadre import"),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always" }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                "has no workspace, and Escadre needs one",
                Some("add \"workspace\" to it"),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always", "workspace": "agents/support" }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                "has a relative workspace, and Escadre writes absolute paths",
                Some("make it absolute"),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always", "workspace": "/home/me/agents/empty" }),
                json!({}),
                json!([]),
            ),
            vec![row(
                "AGENTS.md",
                "is missing, and Escadre writes the role there",
                Some("create it with the agent's instructions"),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always", "workspace": W, "tools": { "deny": ["exec"] } }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                "has a tool policy, and Escadre can't set rights on openclaw yet",
                Some(
                    "leave support out of Escadre for now: removing the policy would let it use more tools",
                ),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always", "workspace": W, "sandbox": {}, "identity": {} }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                "holds settings Escadre doesn't manage: sandbox, identity",
                Some(
                    "leave support out of Escadre for now if they restrict it (sandbox and skills do); otherwise remove them, then rerun escadre import",
                ),
            )],
        ),
        // R18: `default` decides who answers unrouted messages, so removing it is no fix.
        (
            doc(
                json!({ "contextInjection": "always", "workspace": W, "default": true }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                "holds settings Escadre doesn't manage: default",
                Some("leave support out of Escadre for now"),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always", "workspace": W, "model": { "primary": "a/b", "fallbacks": ["c/d"] } }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                "has a model with fallbacks, and Escadre writes one model",
                Some("set model to a \"provider/model\" string"),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always", "workspace": W, "model": { "primary": "a/b" } }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                "has its model as an object, and Escadre writes a \"provider/model\" string",
                Some("write it as \"provider/model\""),
            )],
        ),
        (
            doc(entry(), ok_accounts(), one(binding(None, slack("support")))),
            vec![row(
                "bindings[0]",
                "routes slack account support to support without Escadre's comment",
                Some("add \"comment\": \"escadre:support\" to bindings[0]"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("mine"),
                    json!({ "accountId": "support", "channel": "slack", "peer": { "kind": "channel", "id": "C0123456789" } }),
                )),
            ),
            vec![row(
                "bindings[0]",
                "routes slack account support to support without Escadre's comment",
                Some("add \"comment\": \"escadre:support:<peer id>\" to bindings[0]"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(Some("escadre:support"), slack("other"))),
            ),
            vec![row(
                "bindings[0]",
                "has Escadre's comment escadre:support but doesn't route account support",
                Some(
                    "set its comment to escadre:<its accountId>; a binding without accountId can't be imported",
                ),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support"),
                    json!({ "accountId": "support", "channel": "slack", "guildId": "g" }),
                )),
            ),
            vec![row(
                "bindings[0]",
                "matches on guildId, which Escadre doesn't manage",
                Some(
                    "leave support out of Escadre for now: removing the condition would route more messages to it",
                ),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(
                    json!({ "agentId": "support", "type": "acp", "comment": "escadre:support", "match": slack("support") }),
                ),
            ),
            vec![row(
                "bindings[0]",
                "matches on type, which Escadre doesn't manage",
                Some(
                    "leave support out of Escadre for now: removing the condition would route more messages to it",
                ),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support:D1"),
                    json!({ "accountId": "support", "channel": "slack", "peer": { "kind": "direct", "id": "D1" } }),
                )),
            ),
            vec![row(
                "bindings[0]",
                "matches a peer of kind direct, and Escadre writes channel places (Slack) and group places (Telegram) only",
                Some("leave support out of Escadre for now"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                json!([
                    binding(
                        Some("escadre:support:C0000000001"),
                        json!({ "accountId": "support", "channel": "slack", "peer": { "kind": "channel", "id": "C0000000001" } })
                    ),
                    binding(
                        Some("escadre:support:C0000000002"),
                        json!({ "accountId": "support", "channel": "slack", "peer": { "kind": "channel", "id": "C0000000002" } })
                    ),
                ]),
            ),
            vec![row(
                "bindings",
                "route slack account support to 2 channels, and an Escadre Slack channel holds one",
                Some("keep one of those bindings, then rerun escadre import"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                json!([
                    binding(Some("escadre:support"), slack("support")),
                    binding(
                        Some("escadre:support:C0000000001"),
                        json!({ "accountId": "support", "channel": "slack", "peer": { "kind": "channel", "id": "C0000000001" } })
                    ),
                ]),
            ),
            vec![row(
                "bindings",
                "route slack account support both as a whole and by place",
                Some(
                    "remove the binding without match.peer (its places stay), then rerun escadre import",
                ),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support"),
                    json!({ "accountId": "support", "channel": "discord" }),
                )),
            ),
            vec![row(
                "bindings[0]",
                "routes a discord account, and Escadre manages slack and telegram channels only",
                None,
            )],
        ),
        (
            doc(
                entry(),
                json!({ "Support": { "appToken": "xapp-1", "botToken": "xoxb-1" } }),
                one(binding(Some("escadre:Support"), slack("Support"))),
            ),
            vec![row(
                "channels.slack.accounts.Support",
                "has a name Escadre can't use as a channel name",
                Some("rename the account and its bindings in openclaw.json"),
            )],
        ),
        (
            doc(
                entry(),
                json!({ "support": { "botToken": "x", "appToken": "y", "dmPolicy": "open", "allowFrom": ["*"] } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                "holds settings Escadre doesn't manage: dmPolicy, allowFrom",
                Some(
                    "leave support out of Escadre for now: Escadre can't limit openclaw senders, and removing these could let more people in",
                ),
            )],
        ),
        (
            doc(
                entry(),
                json!({ "support": { "botToken": "${SLACK_BOT_TOKEN}", "appToken": "y" } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                "reads botToken from ${SLACK_BOT_TOKEN}, and Escadre writes the token itself",
                Some("put the token in its place, then rerun escadre import"),
            )],
        ),
        (
            doc(
                entry(),
                json!({ "support": { "botToken": { "source": "file", "path": "/x" }, "appToken": "y" } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                "keeps botToken in a file or a secret reference, and Escadre writes the token itself",
                Some("put the token itself in botToken, then rerun escadre import"),
            )],
        ),
        (
            doc(
                entry(),
                json!({ "support": { "botToken": "x" } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                "has no appToken, and Escadre's Slack channels use Socket Mode",
                Some("add appToken, then rerun escadre import"),
            )],
        ),
        (
            doc(
                entry(),
                json!({ "support": { "appToken": "y" } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                "has no botToken, and Escadre always writes it",
                Some("add botToken, then rerun escadre import"),
            )],
        ),
        (
            doc(
                entry(),
                json!({}),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "bindings[0]",
                "routes account support, which channels.slack.accounts doesn't define",
                None,
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support:general"),
                    json!({ "accountId": "support", "channel": "slack", "peer": { "kind": "channel", "id": "general" } }),
                )),
            ),
            vec![row(
                "bindings[0]",
                "matches a peer id that isn't a Slack channel ID, and Escadre writes channel IDs only",
                Some("leave support out of Escadre for now"),
            )],
        ),
        // DECISIONS 86, W2b to W9.
        (
            tg_doc(json!([tg_binding(
                "escadre:alerts:-0012",
                json!({ "kind": "group", "id": "-0012" })
            )])),
            vec![row(
                "bindings[0]",
                "matches a peer id that isn't a Telegram chat ID, and Escadre writes chat IDs only",
                Some("leave support out of Escadre for now"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(None, json!({ "channel": "slack" }))),
            ),
            vec![row(
                "bindings[0]",
                "routes slack messages to support without an accountId, and Escadre's bindings always name one",
                Some("leave support out of Escadre for now"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(Some("escadre:*"), slack("*"))),
            ),
            vec![row(
                "bindings[0]",
                "routes every slack account to support, and Escadre's bindings name one",
                Some("leave support out of Escadre for now"),
            )],
        ),
        (
            doc(entry(), ok_accounts(), one(binding(None, slack("*")))),
            vec![row(
                "bindings[0]",
                "routes every slack account to support, and Escadre's bindings name one",
                Some("leave support out of Escadre for now"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support"),
                    json!({ "accountId": "support" }),
                )),
            ),
            vec![row(
                "bindings[0]",
                "has no match.channel, and Escadre manages slack and telegram channels only",
                None,
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support"),
                    json!({ "accountId": "support", "channel": 5 }),
                )),
            ),
            vec![row(
                "bindings[0]",
                "has a match.channel that isn't a string, and Escadre manages slack and telegram channels only",
                None,
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support:C0123456789"),
                    json!({ "accountId": "support", "channel": "slack", "peer": { "id": "C0123456789" } }),
                )),
            ),
            vec![row(
                "bindings[0]",
                "matches a peer without a kind, and Escadre writes channel places (Slack) and group places (Telegram) only",
                Some("leave support out of Escadre for now"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support:C0000000002"),
                    place("C0000000001"),
                )),
            ),
            vec![row(
                "bindings[0]",
                "has Escadre's comment escadre:support:C0000000002 but routes place C0000000001",
                Some("set its comment to escadre:support:C0000000001, then rerun escadre import"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support:C0000000001"),
                    slack("support"),
                )),
            ),
            vec![row(
                "bindings[0]",
                "has Escadre's comment escadre:support:C0000000001 but matches no place",
                Some("set its comment to escadre:support, then rerun escadre import"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(Some("escadre:support"), place("C0000000001"))),
            ),
            vec![row(
                "bindings[0]",
                "has Escadre's comment escadre:support but matches place C0000000001",
                Some("set its comment to escadre:support:C0000000001, then rerun escadre import"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(Some("escadre:a:b:c"), slack("support"))),
            ),
            vec![row(
                "bindings[0]",
                "has the comment escadre:a:b:c, which isn't one Escadre writes",
                Some(
                    "set it to escadre:<its accountId> (escadre:<its accountId>:<peer id> for a place), then rerun escadre import",
                ),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(Some("escadre:"), slack("support"))),
            ),
            vec![row(
                "bindings[0]",
                "has the comment escadre:, which isn't one Escadre writes",
                Some(
                    "set it to escadre:<its accountId> (escadre:<its accountId>:<peer id> for a place), then rerun escadre import",
                ),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always", "workspace": W, "default": true, "sandbox": {} }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                "holds settings Escadre doesn't manage: default, sandbox",
                Some("leave support out of Escadre for now"),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always", "workspace": W, "$include": "./more.json5" }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                "uses $include, so Escadre can't see all of its settings",
                Some(
                    "leave support out of Escadre for now, or move the included settings into openclaw.json",
                ),
            )],
        ),
        (
            doc(
                entry(),
                json!({ "support": { "botToken": "x", "appToken": "y", "$include": "./a.json5" } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                "uses $include, so Escadre can't see all of its settings",
                Some(
                    "leave support out of Escadre for now, or move the included settings into openclaw.json",
                ),
            )],
        ),
    ];
    for token in [json!(null), json!(42), json!(true)] {
        let document = doc(
            entry(),
            json!({ "support": { "botToken": token, "appToken": "y" } }),
            json!([binding(Some("escadre:support"), slack("support"))]),
        );
        assert_eq!(
            list(&document).unwrap()[0].unsupported,
            [row(
                "channels.slack.accounts.support",
                "sets botToken to something that isn't a token",
                Some("put the token itself in botToken, then rerun escadre import"),
            )],
            "{document}"
        );
    }
    for (document, expected) in cases {
        assert_eq!(
            list(&document).unwrap()[0].unsupported,
            expected,
            "{document}"
        );
    }
    let hash = list(&json!({ "agents": { "entries": { "a#b": entry() } } })).unwrap();
    assert_eq!(
        hash[0].unsupported,
        [row(
            "agents.entries.a#b",
            "has an id Escadre can't use as an agent name",
            Some(
                "rename it and its bindings in openclaw.json with lowercase letters, digits and dashes"
            )
        )],
        "a # in an id blocks only that entry"
    );
    let main = json!({ "agents": { "entries": { "Main_Bot": entry() } } });
    assert_eq!(
        list(&main).unwrap()[0].name,
        "main-bot",
        "the name rule (§7.2)"
    );
    // M1's names stop at 63 characters: a longer lowercase id isn't one.
    let long = "a".repeat(64);
    let listed = list(&json!({ "agents": { "entries": { &long: entry() } } })).unwrap();
    assert_eq!(
        (
            listed[0].name.len(),
            listed[0].unsupported[0].message.as_str()
        ),
        (63, "has an id Escadre can't use as an agent name")
    );
    let slash = list(&doc(
        json!({ "contextInjection": "always", "workspace": format!("{W}/") }),
        json!({}),
        json!([]),
    ))
    .unwrap();
    assert_eq!(
        (
            slash[0].workspace.as_deref(),
            slash[0].files[0].as_str(),
            &slash[0].unsupported
        ),
        (Some(W), format!("file:{W}/AGENTS.md").as_str(), &vec![]),
        "a trailing / is trimmed"
    );
    assert_eq!(
        list(&main).unwrap()[0].unsupported,
        [row(
            "agents.entries.Main_Bot",
            "has an id Escadre can't use as an agent name",
            Some(
                "rename it and its bindings in openclaw.json with lowercase letters, digits and dashes"
            )
        )]
    );
    let fs = fs_with(&doc(entry(), json!({}), json!([])));
    fs.set(&format!("{W}/skills/x/notes.md"), "x");
    assert_eq!(
        list_on(&fs).unwrap()[0].unsupported,
        [row(
            "skills/x",
            "has no SKILL.md",
            Some("add one, or remove the folder")
        )]
    );
}

/// DECISIONS 80: a row quotes text from `openclaw.json` only when it can't show a secret: names
/// that pass M1's grammar, or text the literal-secret check doesn't flag. Otherwise it says why
/// it isn't shown. The tokens a listing takes are never in a row either.
#[test]
fn never_quotes_file_text_that_looks_like_a_secret() {
    let ok_accounts = || json!({ "support": { "appToken": "xapp-1", "botToken": "xoxb-1" } });
    let one = |b: Value| json!([b]);
    let label = "agents.entries.support";
    let keep_out = "leave support out of Escadre for now if they restrict it (sandbox and skills do); otherwise remove them, then rerun escadre import";
    let route_out = "leave support out of Escadre for now: removing the condition would route more messages to it";
    let cases: Vec<(Value, Vec<Unsupported>)> = vec![
        (
            doc(
                json!({ "contextInjection": "always", "workspace": W, TOKEN: 1 }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                &format!("holds settings Escadre doesn't manage {NOT_SHOWN}"),
                Some(keep_out),
            )],
        ),
        (
            doc(
                json!({ "contextInjection": "always", "workspace": W, "sandbox": {}, TOKEN: 1 }),
                json!({}),
                json!([]),
            ),
            vec![row(
                label,
                &format!("holds settings Escadre doesn't manage: sandbox {NOT_SHOWN}"),
                Some(keep_out),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support"),
                    json!({ "accountId": "support", "channel": "slack", TOKEN: "g" }),
                )),
            ),
            vec![row(
                "bindings[0]",
                &format!("matches on settings Escadre doesn't manage {NOT_SHOWN}"),
                Some(route_out),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support"),
                    json!({ "accountId": "support", "channel": "slack", "guildId": "g", TOKEN: "g" }),
                )),
            ),
            vec![row(
                "bindings[0]",
                &format!("matches on guildId, which Escadre doesn't manage {NOT_SHOWN}"),
                Some(route_out),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support:D1"),
                    json!({ "accountId": "support", "channel": "slack", "peer": { "kind": TOKEN, "id": "D1" } }),
                )),
            ),
            vec![row(
                "bindings[0]",
                &format!("matches a peer of a kind Escadre doesn't write {NOT_SHOWN}"),
                Some("leave support out of Escadre for now"),
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support"),
                    json!({ "accountId": "support", "channel": TOKEN }),
                )),
            ),
            vec![row(
                "bindings[0]",
                &format!("routes an account of a type Escadre doesn't manage {NOT_SHOWN}"),
                None,
            )],
        ),
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(Some(&format!("escadre:{TOKEN}")), slack("support"))),
            ),
            vec![row(
                "bindings[0]",
                &format!("has Escadre's comment {NOT_SHOWN}"),
                Some(SET_IT),
            )],
        ),
        // Without an accountId, no comment makes it importable: the fix says so at once.
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support:xoxb-testtoken-0000"),
                    json!({ "channel": "slack", "peer": { "kind": "channel", "id": "C0123456789" } }),
                )),
            ),
            vec![row(
                "bindings[0]",
                &format!("has Escadre's comment {NOT_SHOWN}"),
                Some("leave support out of Escadre for now"),
            )],
        ),
        // W6e: the place looks like a secret, not the account, so renaming it is no fix.
        (
            doc(
                entry(),
                ok_accounts(),
                one(binding(
                    Some("escadre:support:xoxb-testtoken-0000"),
                    place("C0123456789"),
                )),
            ),
            vec![row(
                "bindings[0]",
                &format!("has Escadre's comment {NOT_SHOWN}"),
                Some(SET_IT),
            )],
        ),
        // A name M1's grammar accepts can still look like a secret: the comment that routes it
        // is checked before any row names the account.
        (
            doc(
                entry(),
                json!({ "sk-testtoken-0123456789": { "appToken": "xapp-1", "botToken": "xoxb-1" } }),
                one(binding(
                    Some("escadre:sk-testtoken-0123456789"),
                    slack("sk-testtoken-0123456789"),
                )),
            ),
            vec![row(
                "bindings[0]",
                &format!("has Escadre's comment {NOT_SHOWN}"),
                Some("rename the account and its bindings in openclaw.json"),
            )],
        ),
        (
            doc(entry(), ok_accounts(), one(binding(None, slack(TOKEN)))),
            vec![row(
                "bindings[0]",
                &format!("routes a slack account to support without Escadre's comment {NOT_SHOWN}"),
                Some("add \"comment\": \"escadre:<its accountId>\" to bindings[0]"),
            )],
        ),
        (
            doc(
                entry(),
                json!({ "support": { "botToken": "x", "appToken": "y", TOKEN: 1 } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                &format!("holds settings Escadre doesn't manage {NOT_SHOWN}"),
                Some(
                    "leave support out of Escadre for now: Escadre can't limit openclaw senders, and removing these could let more people in",
                ),
            )],
        ),
        (
            doc(
                entry(),
                json!({ "support": { "botToken": "${AKIAIOSFODNN7EXAMPLE}", "appToken": "y" } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                &format!(
                    "reads botToken from a variable, and Escadre writes the token itself {NOT_SHOWN}"
                ),
                Some("put the token in its place, then rerun escadre import"),
            )],
        ),
        // R6: a default after `:-` is often a token itself, so a reference that isn't a plain
        // `${NAME}` is never quoted, and says why when its default looks like one.
        (
            doc(
                entry(),
                json!({ "support": { "botToken": "${SLACK_BOT_TOKEN:-xoxb-testtoken-0000}", "appToken": "y" } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                &format!(
                    "reads botToken from a variable, and Escadre writes the token itself {NOT_SHOWN}"
                ),
                Some("put the token in its place, then rerun escadre import"),
            )],
        ),
        (
            doc(
                entry(),
                json!({ "support": { "botToken": "${SLACK_BOT_TOKEN:-none}", "appToken": "y" } }),
                one(binding(Some("escadre:support"), slack("support"))),
            ),
            vec![row(
                "channels.slack.accounts.support",
                "reads botToken from a variable, and Escadre writes the token itself",
                Some("put the token in its place, then rerun escadre import"),
            )],
        ),
    ];
    for (document, expected) in cases {
        let agents = list(&document).unwrap();
        assert_eq!(agents[0].unsupported, expected, "{document}");
        let shown = format!("{agents:?}");
        for secret in [TOKEN, "AKIA", "xoxb-testtoken", "sk-testtoken"] {
            assert!(!shown.contains(secret), "{secret} in {shown}");
        }
    }
    // An id that isn't a name and looks like a secret names nothing of it, not even as the
    // candidate's name or native place.
    // Its fixes say "this agent", whatever rows it gets: a tool policy, another key, a
    // binding without Escadre's comment and one with it.
    let to_it = |comment: Option<&str>| {
        let mut b = json!({ "agentId": TOKEN, "match": slack("support") });
        if let Some(c) = comment {
            b["comment"] = json!(c);
        }
        b
    };
    let agents = list(&json!({
        "agents": { "ownership": "explicit", "entries": { TOKEN: {
            "contextInjection": "always", "workspace": W, "tools": {}, "sandbox": {}
        } } },
        "channels": { "slack": { "accounts": {
            "support": { "appToken": "xapp-1", "botToken": "xoxb-1", "dmPolicy": "open" }
        } } },
        "bindings": [to_it(None), to_it(Some("escadre:support:C0123456789"))]
    }))
    .unwrap();
    assert_eq!(
        (agents[0].name.as_str(), agents[0].native.as_str()),
        ("agent-1", "agents.entries")
    );
    assert_eq!(
        agents[0].unsupported,
        [
            row(
                "agents.entries",
                &format!("has an id Escadre can't use as an agent name {NOT_SHOWN}"),
                Some(
                    "rename it and its bindings in openclaw.json with lowercase letters, digits and dashes"
                ),
            ),
            row(
                "agents.entries",
                "has a tool policy, and Escadre can't set rights on openclaw yet",
                Some(
                    "leave this agent out of Escadre for now: removing the policy would let it use more tools"
                ),
            ),
            row(
                "agents.entries",
                "holds settings Escadre doesn't manage: sandbox",
                Some(
                    "leave this agent out of Escadre for now if they restrict it (sandbox and skills do); otherwise remove them, then rerun escadre import"
                ),
            ),
            row(
                "bindings[1]",
                "has Escadre's comment escadre:support:C0123456789 but matches no place",
                Some("set its comment to escadre:support, then rerun escadre import"),
            ),
            row(
                "bindings[0]",
                "routes slack account support to this agent without Escadre's comment",
                Some("add \"comment\": \"escadre:support\" to bindings[0]"),
            ),
        ]
    );
    // Only `identity` and `files` hold it, for matching and the adoption check; neither prints.
    let printed = format!("{:?} {:?}", agents[0].unsupported, agents[0].secrets);
    assert!(!printed.contains("testtoken"), "{printed}");
}

/// A file system whose reads and listings of the paths under `broken` fail.
struct Unreadable<'a> {
    inner: &'a MemoryFs,
    broken: Vec<String>,
}

impl Unreadable<'_> {
    fn check(&self, path: &str) -> Result<()> {
        match self.broken.iter().any(|b| path.starts_with(b.as_str())) {
            true => Err(Error::Message(format!("can't read {path}: denied"))),
            false => Ok(()),
        }
    }
}

impl FileSystem for Unreadable<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.check(path)?;
        self.inner.read(path)
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.inner.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.inner.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.check(path)?;
        self.inner.exists(path)
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        self.check(path)?;
        self.inner.entries(path)
    }
}

/// DECISIONS 43, R17: what can't be read blocks only its entry, and the listing goes on.
#[test]
fn blocks_only_the_entry_it_cant_read_and_keeps_listing() {
    let document = json!({ "agents": { "entries": {
        "locked": { "contextInjection": "always", "workspace": "/srv/locked" },
        "support": entry(),
    } } });
    let fs = fs_with(&document);
    fs.set("/srv/locked/AGENTS.md", "Help.\n");
    fs.set("/srv/locked/skills/x/SKILL.md", "x");
    let broken = Unreadable {
        inner: &fs,
        broken: vec!["/srv/locked/AGENTS.md".into(), "/srv/locked/skills".into()],
    };
    let agents = list_on(&broken).unwrap();
    let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["locked", "support"], "no candidate is dropped");
    assert_eq!(
        agents[0].unsupported,
        [
            row(
                "AGENTS.md",
                "can't be read",
                Some("make AGENTS.md a readable file, or remove it")
            ),
            row(
                "skills",
                "can't be read",
                Some("make skills a readable folder, or remove it")
            ),
        ]
    );
    assert_eq!(agents[1].unsupported, []);
    assert!(!format!("{agents:?}").contains("denied"));
}

#[test]
fn refuses_files_it_cant_read_whole() {
    let fail = |doc: &Value| match list(doc) {
        Err(Error::Diagnostic(d)) => *d,
        other => panic!("{other:?}"),
    };
    let include = |dotted: &str| {
        Diagnostic::error(
            "openclaw/include",
            format!("~/.openclaw/openclaw.json uses $include in {dotted}, so Escadre can't see every agent, channel and binding"),
        )
        .with_fix("move the included settings into openclaw.json")
    };
    assert_eq!(
        fail(&json!({ "agents": { "$include": "./agents.json5" } })),
        include("agents")
    );
    assert_eq!(
        fail(&json!({ "channels": { "telegram": { "accounts": { "$include": "./t.json5" } } } })),
        include("channels.telegram.accounts")
    );
    assert_eq!(
        fail(&json!({ "bindings": { "$include": "./b.json5" } })),
        include("bindings")
    );
    assert_eq!(
        fail(&json!({ "bindings": [{ "$include": "./b.json5" }] })),
        include("bindings")
    );
    let fs = MemoryFs::new();
    fs.set(C, "{\n  \"agents\": ghp_testtoken0123456789abcdef\n}\n");
    match list_on(&fs) {
        Err(Error::Diagnostic(d)) => assert_eq!(
            *d,
            Diagnostic::error(
                "openclaw/parse",
                "can't read ~/.openclaw/openclaw.json: line 2, column 13"
            )
            .with_fix("fix that line, then rerun")
        ),
        other => panic!("{other:?}"),
    }
    assert_eq!(list(&json!({})).unwrap(), [], "no entries, no candidates");
    assert_eq!(
        list_on(&MemoryFs::new()).unwrap(),
        [],
        "no openclaw.json, no candidates"
    );
}
