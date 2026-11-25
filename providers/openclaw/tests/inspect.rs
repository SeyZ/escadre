use std::collections::{BTreeMap, BTreeSet};

use escadre_openclaw::OpenClaw;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, ChannelSpec, Diagnostic, Error, FileSystem, Provider, ProviderContext, Result,
    Secret,
};

const C: &str = "/home/me/.openclaw/openclaw.json";
const WS: &str = "/home/me/agents/support";

fn fixture(name: &str) -> String {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(path).unwrap()
}

fn slack(name: &str, token: &str, app_token: &str) -> ChannelSpec {
    ChannelSpec::Slack {
        name: name.into(),
        token: token.into(),
        app_token: app_token.into(),
        channel: None,
        users: vec![],
        dm_only: false,
    }
}

fn telegram(name: &str, token: &str) -> ChannelSpec {
    ChannelSpec::Telegram {
        name: name.into(),
        token: token.into(),
        chats: vec![],
        users: vec![],
        dm_only: false,
    }
}

/// `support` without channels.
fn quiet() -> AgentSpec {
    AgentSpec {
        name: "support".into(),
        provider: "openclaw".into(),
        workspace: Some(WS.into()),
        role: "Answer support questions.\n".into(),
        ..Default::default()
    }
}

/// `support` listening to `channels`, its variables set to `values` (placeholders otherwise).
fn listening(channels: Vec<ChannelSpec>, values: &[(&str, &str)]) -> AgentSpec {
    let mut agent = quiet();
    agent.channels = channels;
    for name in OpenClaw.materializes(&agent) {
        let secret = values.iter().find(|(n, _)| *n == name).map_or_else(
            || Secret::placeholder(&name),
            |(_, v)| Secret::new(v.to_string()),
        );
        agent.vars.insert(name, secret);
    }
    agent
}

/// M4 spec §7.3's agent.
fn example(values: &[(&str, &str)]) -> AgentSpec {
    listening(
        vec![
            slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"),
            telegram("alerts", "ALERTS_BOT_TOKEN"),
        ],
        values,
    )
}

const VALUES: [(&str, &str); 3] = [
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
    ("ALERTS_BOT_TOKEN", "123456:example-token"),
];

fn inspect_with(agent: &AgentSpec, fs: &MemoryFs, env: &[(&str, &str)]) -> Vec<Diagnostic> {
    let ctx = ProviderContext {
        fs,
        home: "/home/me".into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    let ops_before = fs.ops();
    let found = OpenClaw.inspect(agent, &ctx).unwrap();
    // Inspect records no write or remove operations.
    let ops_after = fs.ops();
    assert_eq!(ops_before, ops_after, "inspect must be read-only");
    for d in &found {
        assert_eq!(d.agent.as_deref(), Some("support"), "{}", d.code);
        assert_eq!(
            d.path,
            vec!["agents".into(), "support".into()],
            "{}",
            d.code
        );
    }
    found
}

fn inspect(agent: &AgentSpec, config: &str) -> Vec<Diagnostic> {
    let fs = MemoryFs::new();
    fs.set(C, config);
    inspect_with(agent, &fs, &[])
}

/// `(code, message, fix)` of each diagnostic.
fn rows(found: &[Diagnostic]) -> Vec<(&str, &str, &str)> {
    found
        .iter()
        .map(|d| {
            (
                d.code.as_str(),
                d.message.as_str(),
                d.fix.as_deref().unwrap_or(""),
            )
        })
        .collect()
}

fn only<'a>(found: &'a [Diagnostic], code: &str) -> Vec<(&'a str, &'a str, &'a str)> {
    rows(found)
        .into_iter()
        .filter(|(c, ..)| *c == code)
        .collect()
}

const PLAINTEXT_FIX: &str = "keep it readable only by you (Escadre writes it with mode 600)";

#[test]
fn warns_only_about_plaintext_secrets_in_the_spec_example() {
    let expected = [(
        "openclaw/plaintext-secrets",
        "~/.openclaw/openclaw.json stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN, ALERTS_BOT_TOKEN",
        PLAINTEXT_FIX,
    )];
    assert_eq!(
        rows(&inspect(&example(&VALUES), &fixture("explicit.json"))),
        expected
    );
    // Its own accounts and bindings, once written, change nothing.
    let fs = MemoryFs::new();
    fs.set(C, &fixture("explicit.json"));
    let agent = example(&VALUES);
    let ctx = ProviderContext {
        fs: &fs,
        home: "/home/me".into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    for resource in OpenClaw.render(&agent, &ctx.host()).unwrap() {
        OpenClaw.write(&resource, &ctx).unwrap();
    }
    assert_eq!(rows(&inspect_with(&agent, &fs, &[])), expected);
    assert!(inspect(&quiet(), &fixture("explicit.json")).is_empty());
}

#[test]
fn needs_an_openclaw_config() {
    let fs = MemoryFs::new();
    assert_eq!(
        rows(&inspect_with(&quiet(), &fs, &[])),
        [(
            "openclaw/no-config",
            "can't find ~/.openclaw/openclaw.json",
            "set up OpenClaw on this machine first, then rerun"
        )]
    );
    let found = inspect_with(&quiet(), &fs, &[("OPENCLAW_PROFILE", "dev")]);
    assert_eq!(found[0].message, "can't find ~/.openclaw-dev/openclaw.json");
    assert!(found[0].is_error());
}

#[test]
fn says_where_a_config_breaks_never_what_it_holds() {
    let found = inspect(&example(&VALUES), &fixture("broken.json"));
    assert_eq!(
        rows(&found),
        [(
            "openclaw/parse",
            "can't read ~/.openclaw/openclaw.json: line 4, column 7",
            "fix that line, then rerun"
        )]
    );
    assert_eq!(
        rows(&inspect(&quiet(), &fixture("array.json"))),
        [(
            "openclaw/parse",
            "can't read ~/.openclaw/openclaw.json: should hold a JSON object",
            "fix that line, then rerun"
        )]
    );
}

#[test]
fn refuses_a_state_dir_and_a_profile_together() {
    let both = [
        ("OPENCLAW_STATE_DIR", "/srv/oc"),
        ("OPENCLAW_PROFILE", "dev"),
    ];
    let ambiguous = (
        "openclaw/ambiguous-home",
        "both OPENCLAW_STATE_DIR and OPENCLAW_PROFILE are set on this host",
        "unset one, or set OPENCLAW_CONFIG_PATH",
    );
    let fs = MemoryFs::new();
    fs.set("/srv/oc/openclaw.json", &fixture("explicit.json"));
    assert_eq!(rows(&inspect_with(&quiet(), &fs, &both)), [ambiguous]);
    // Still said when the file is missing, after that.
    let empty = MemoryFs::new();
    let found = inspect_with(&quiet(), &empty, &both);
    assert_eq!(rows(&found)[1..], [ambiguous], "{:?}", rows(&found));
    // With a config path, nothing is ambiguous.
    let fs = MemoryFs::new();
    fs.set("/etc/oc.json", &fixture("explicit.json"));
    let set = [both[0], both[1], ("OPENCLAW_CONFIG_PATH", "/etc/oc.json")];
    assert!(inspect_with(&quiet(), &fs, &set).is_empty());
}

#[test]
fn refuses_includes_on_the_way_to_its_keys() {
    let agent = listening(
        vec![slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN")],
        &[],
    );
    let fix = "move the included settings into openclaw.json";
    assert_eq!(
        only(
            &inspect(&agent, &fixture("included.json5")),
            "openclaw/include"
        ),
        [
            (
                "openclaw/include",
                "~/.openclaw/openclaw.json uses $include in the top level, so Escadre can't see every agent, channel and binding",
                fix
            ),
            (
                "openclaw/include",
                "~/.openclaw/openclaw.json uses $include in agents.entries, so Escadre can't see every agent, channel and binding",
                fix
            ),
            (
                "openclaw/include",
                "~/.openclaw/openclaw.json uses $include in channels.slack, so Escadre can't see every agent, channel and binding",
                fix
            ),
        ]
    );
    // An agent without channels writes nothing under channels.
    assert_eq!(
        only(
            &inspect(&quiet(), &fixture("included.json5")),
            "openclaw/include"
        )
        .len(),
        2
    );
}

#[test]
fn refuses_includes_in_bindings() {
    let agent = listening(
        vec![slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN")],
        &[],
    );
    let fix = "move the included settings into openclaw.json";
    // Object form: bindings is an object with $include.
    assert_eq!(
        only(
            &inspect(&agent, &fixture("bindings-include-object.json")),
            "openclaw/include"
        ),
        [(
            "openclaw/include",
            "~/.openclaw/openclaw.json uses $include in bindings, so Escadre can't see every agent, channel and binding",
            fix
        )]
    );
    // Array form: bindings array contains an element with $include.
    assert_eq!(
        only(
            &inspect(&agent, &fixture("bindings-include-array.json")),
            "openclaw/include"
        ),
        [(
            "openclaw/include",
            "~/.openclaw/openclaw.json uses $include in bindings, so Escadre can't see every agent, channel and binding",
            fix
        )]
    );
    // Not checked when agent has no channels.
    assert!(
        only(
            &inspect(&quiet(), &fixture("bindings-include-object.json")),
            "openclaw/include"
        )
        .is_empty()
    );
}

#[test]
fn needs_explicit_ownership_for_an_agent_with_channels() {
    let expected = [(
        "openclaw/needs-ownership",
        "support listens to channels, so OpenClaw needs agents.ownership set to \"explicit\"",
        "add \"ownership\": \"explicit\" under agents in ~/.openclaw/openclaw.json (channels you set up yourself then need a binding too)",
    )];
    for file in ["implicit.json", "default-agent.json"] {
        assert_eq!(
            only(
                &inspect(&example(&[]), &fixture(file)),
                "openclaw/needs-ownership"
            ),
            expected,
            "{file}"
        );
    }
}

#[test]
fn needs_explicit_ownership_or_a_default_agent_without_channels() {
    assert_eq!(
        rows(&inspect(&quiet(), &fixture("implicit.json"))),
        [(
            "openclaw/needs-ownership",
            "OpenClaw needs agents.ownership set to \"explicit\" before Escadre adds agents to ~/.openclaw/openclaw.json",
            "add \"ownership\": \"explicit\" under agents, or mark your main agent \"default\": true"
        )]
    );
    assert!(inspect(&quiet(), &fixture("default-agent.json")).is_empty());
}

#[test]
fn refuses_your_bindings_that_can_take_its_accounts_messages() {
    let fix = "remove it, or limit its match to another accountId";
    assert_eq!(
        only(
            &inspect(&example(&[]), &fixture("bindings.json")),
            "openclaw/binding-conflict"
        ),
        [
            (
                "openclaw/binding-conflict",
                "bindings[1] in ~/.openclaw/openclaw.json can also take messages for slack account support",
                fix
            ),
            (
                "openclaw/binding-conflict",
                "bindings[2] in ~/.openclaw/openclaw.json can also take messages for telegram account alerts",
                fix
            ),
            (
                "openclaw/binding-conflict",
                "bindings[3] in ~/.openclaw/openclaw.json can also take messages for slack account support",
                fix
            ),
        ]
    );
    assert!(
        only(
            &inspect(&quiet(), &fixture("bindings.json")),
            "openclaw/binding-conflict"
        )
        .is_empty()
    );
}

#[test]
fn refuses_your_bindings_before_escadres() {
    let fix = "remove it, or limit its match to another accountId";
    assert_eq!(
        only(
            &inspect(&example(&[]), &fixture("bindings-before.json")),
            "openclaw/binding-conflict"
        ),
        [
            (
                "openclaw/binding-conflict",
                "bindings[0] in ~/.openclaw/openclaw.json can also take messages for slack account support",
                fix
            ),
            (
                "openclaw/binding-conflict",
                "bindings[2] in ~/.openclaw/openclaw.json can also take messages for telegram account alerts",
                fix
            ),
        ]
    );
}

#[test]
fn refuses_channel_settings_next_to_its_accounts() {
    let agent = example(&[]);
    assert_eq!(
        only(
            &inspect(&agent, &fixture("channel-settings.json")),
            "openclaw/channel-settings"
        ),
        [
            (
                "openclaw/channel-settings",
                "channels.defaults in ~/.openclaw/openclaw.json sets groupPolicy, historyLimit, and Escadre adds accounts next to them",
                "move them under channels.slack.accounts.<name>, so they can't reach Escadre's accounts"
            ),
            (
                "openclaw/channel-settings",
                "channels.slack in ~/.openclaw/openclaw.json sets botToken, dmPolicy directly, and Escadre adds accounts next to them",
                "move them under channels.slack.accounts.<name>, so they can't reach Escadre's accounts"
            ),
        ]
    );
    assert!(
        only(
            &inspect(&quiet(), &fixture("channel-settings.json")),
            "openclaw/channel-settings"
        )
        .is_empty()
    );
}

#[test]
fn refuses_a_bot_another_account_uses() {
    let fs = MemoryFs::new();
    fs.set(C, &fixture("shared.json"));
    fs.set(
        "/home/me/.openclaw-dev/openclaw.json",
        &fixture("other-home.json"),
    );
    fs.set("/home/me/.openclaw-broken/openclaw.json", "{ not json");
    fs.set(
        "/home/me/.openclawx/openclaw.json",
        &fixture("other-home.json"),
    );
    fs.set_dir("/home/me/.openclaw-empty");
    let agent = listening(
        vec![
            slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"),
            telegram("alerts", "ALERTS_BOT_TOKEN"),
        ],
        &VALUES,
    );
    let found = inspect_with(&agent, &fs, &[]);
    let fix = "remove that account, or declare it in escadre.yaml";
    assert_eq!(
        only(&found, "openclaw/shared-bot"),
        [
            (
                "openclaw/shared-bot",
                "channels.slack.accounts.work in ~/.openclaw/openclaw.json uses the same bot as channels.support",
                fix
            ),
            (
                "openclaw/shared-bot",
                "channels.slack.accounts.legacy in ~/.openclaw/openclaw.json uses the same bot as channels.support",
                fix
            ),
            (
                "openclaw/shared-bot",
                "channels.slack.accounts.work in ~/.openclaw-dev/openclaw.json uses the same bot as channels.support",
                fix
            ),
        ]
    );
    // Without values, only `${NAME}` references can be compared.
    let unset = listening(
        vec![slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN")],
        &[],
    );
    let found = inspect_with(&unset, &fs, &[]);
    let shared: Vec<&str> = only(&found, "openclaw/shared-bot")
        .into_iter()
        .map(|(_, m, _)| m)
        .collect();
    assert_eq!(
        shared,
        [
            "channels.slack.accounts.legacy in ~/.openclaw/openclaw.json uses the same bot as channels.support",
            "channels.slack.accounts.work in ~/.openclaw-dev/openclaw.json uses the same bot as channels.support",
        ]
    );
    // No message or fix contains any of the test token values.
    for d in &found {
        for (_, value) in &VALUES {
            assert!(
                !d.message.contains(value),
                "message contains {value}: {}",
                d.message
            );
            if let Some(fix) = &d.fix {
                assert!(!fix.contains(value), "fix contains {value}: {fix}");
            }
        }
    }
}

#[test]
fn warns_about_accounts_whose_tokens_it_cant_compare() {
    let agent = listening(
        vec![
            slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"),
            telegram("alerts", "ALERTS_BOT_TOKEN"),
        ],
        &VALUES,
    );
    let found = inspect(&agent, &fixture("shared.json"));
    assert_eq!(
        only(&found, "openclaw/unchecked-account"),
        [
            (
                "openclaw/unchecked-account",
                "channels.slack.accounts.ref in ~/.openclaw/openclaw.json keeps its token where Escadre can't compare it",
                "make sure it isn't the bot behind channels.support"
            ),
            (
                "openclaw/unchecked-account",
                "channels.telegram.accounts.ops in ~/.openclaw/openclaw.json keeps its token where Escadre can't compare it",
                "make sure it isn't the bot behind channels.alerts"
            ),
        ]
    );
    assert!(
        found
            .iter()
            .filter(|d| d.code == "openclaw/unchecked-account")
            .all(|d| !d.is_error())
    );
}

#[test]
fn warns_about_an_account_whose_token_sits_behind_an_include() {
    let agent = listening(vec![telegram("alerts", "ALERTS_BOT_TOKEN")], &VALUES);
    let config = "{\n  \"agents\": { \"ownership\": \"explicit\" },\n  \"channels\": {\n    \"telegram\": {\n      \"accounts\": {\n        \"ops\": { \"$include\": \"./ops.json5\" }\n      }\n    }\n  }\n}\n";
    let found = inspect(&agent, config);
    assert_eq!(
        only(&found, "openclaw/unchecked-account"),
        [(
            "openclaw/unchecked-account",
            "channels.telegram.accounts.ops in ~/.openclaw/openclaw.json keeps its token where Escadre can't compare it",
            "make sure it isn't the bot behind channels.alerts"
        )]
    );
    assert_eq!(only(&found, "openclaw/include"), []);
}

#[test]
fn warns_that_apply_drops_your_comments() {
    let mut text = fixture("explicit.json");
    text.insert_str(0, "// mine\n");
    assert_eq!(
        rows(&inspect(&quiet(), &text)),
        [(
            "openclaw/comments",
            "~/.openclaw/openclaw.json has comments or JSON5 syntax, and apply rewrites it as plain JSON",
            "keep notes elsewhere (OpenClaw's own writes drop them too)"
        )]
    );
}

#[test]
fn warns_about_tools_every_agent_gets() {
    let found = inspect(&quiet(), &fixture("everything.json5"));
    assert_eq!(
        rows(&found)
            .into_iter()
            .filter(|(c, ..)| [
                "openclaw/user-tools",
                "openclaw/elevated",
                "openclaw/default-tools"
            ]
            .contains(c))
            .collect::<Vec<_>>(),
        [
            (
                "openclaw/user-tools",
                "~/.openclaw/openclaw.json loads MCP servers for every agent, support included: github, docs",
                "remove them from ~/.openclaw/openclaw.json if support shouldn't have them"
            ),
            (
                "openclaw/elevated",
                "tools.elevated is on, so some senders can run elevated commands through support",
                "set tools.elevated.enabled to false in ~/.openclaw/openclaw.json"
            ),
            (
                "openclaw/default-tools",
                "agents.defaults.tools in ~/.openclaw/openclaw.json also applies to support",
                "move those rules into escadre.yaml, or remove them"
            ),
        ]
    );
}

#[test]
fn lists_every_plaintext_secret_in_the_file() {
    let agent = listening(
        vec![slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN")],
        &[],
    );
    assert_eq!(
        only(
            &inspect(&agent, &fixture("everything.json5")),
            "openclaw/plaintext-secrets"
        ),
        [(
            "openclaw/plaintext-secrets",
            "~/.openclaw/openclaw.json stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN, channels.telegram.botToken, channels.slack.accounts.work.signingSecret, mcp.servers.github.env.GITHUB_TOKEN",
            PLAINTEXT_FIX
        )]
    );
    // Without channels, only the file's own.
    assert_eq!(
        only(
            &inspect(&quiet(), &fixture("everything.json5")),
            "openclaw/plaintext-secrets"
        )[0]
        .1,
        "~/.openclaw/openclaw.json stores secrets in plaintext: channels.telegram.botToken, channels.slack.accounts.work.signingSecret, mcp.servers.github.env.GITHUB_TOKEN"
    );
    // Escadre's accounts and the agent's own aren't listed.
    let shared = inspect(
        &listening(
            vec![slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN")],
            &VALUES,
        ),
        &fixture("shared.json"),
    );
    assert_eq!(
        only(&shared, "openclaw/plaintext-secrets")[0].1,
        "~/.openclaw/openclaw.json stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN, channels.slack.accounts.work.botToken, channels.slack.accounts.other.botToken"
    );
}

#[test]
fn warns_about_instruction_files_escadre_doesnt_write() {
    let fs = MemoryFs::new();
    fs.set(C, &fixture("explicit.json"));
    fs.set(&format!("{WS}/SOUL.md"), "Be kind.\n");
    fs.set(&format!("{WS}/USER.md"), "Sam runs support.\n");
    fs.set(&format!("{WS}/IDENTITY.md"), "  \n");
    fs.set(&format!("{WS}/MEMORY.md"), "Remembered things.\n");
    assert_eq!(
        rows(&inspect_with(&quiet(), &fs, &[])),
        [(
            "openclaw/workspace-instructions",
            "SOUL.md, USER.md in support's workspace add instructions that aren't in escadre.yaml",
            "empty them, or move their content into the role file"
        )]
    );
    // Still checked when the config is missing.
    fs.delete(C);
    assert_eq!(
        rows(&inspect_with(&quiet(), &fs, &[]))
            .into_iter()
            .map(|(c, ..)| c)
            .collect::<Vec<_>>(),
        ["openclaw/no-config", "openclaw/workspace-instructions"]
    );
}

#[test]
fn reports_everything_in_table_order() {
    let fs = MemoryFs::new();
    let config = r#"// all of it
{
  $include: "./more.json5",
  agents: { defaults: { tools: {} } },
  channels: {
    defaults: { groupPolicy: "open" },
    slack: {
      dmPolicy: "open",
      accounts: {
        work: { botToken: "xoxb-1-example" },
        ref: { botToken: { source: "env", id: "X" } },
      },
    },
  },
  bindings: [ { agentId: "main", match: { channel: "slack" } } ],
  tools: { elevated: { enabled: true } },
  mcp: { servers: { github: { command: "npx" } } },
}"#;
    fs.set("/srv/oc/openclaw.json", config);
    fs.set(&format!("{WS}/BOOTSTRAP.md"), "Start here.\n");
    let agent = listening(
        vec![slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN")],
        &VALUES,
    );
    let found = inspect_with(
        &agent,
        &fs,
        &[
            ("OPENCLAW_STATE_DIR", "/srv/oc"),
            ("OPENCLAW_PROFILE", "dev"),
        ],
    );
    let codes: Vec<&str> = found.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(
        codes,
        [
            "openclaw/ambiguous-home",
            "openclaw/include",
            "openclaw/needs-ownership",
            "openclaw/binding-conflict",
            "openclaw/channel-settings",
            "openclaw/channel-settings",
            "openclaw/shared-bot",
            "openclaw/unchecked-account",
            "openclaw/comments",
            "openclaw/user-tools",
            "openclaw/elevated",
            "openclaw/default-tools",
            "openclaw/plaintext-secrets",
            "openclaw/workspace-instructions",
        ]
    );
    let errors = found.iter().filter(|d| d.is_error()).count();
    assert_eq!(errors, 7);
}

/// A filesystem that can fail reads for testing.
struct FailingFs {
    inner: MemoryFs,
    fail_path: String,
}

impl FailingFs {
    fn new(fail_path: &str) -> Self {
        Self {
            inner: MemoryFs::new(),
            fail_path: fail_path.into(),
        }
    }
}

impl FileSystem for FailingFs {
    fn read(&self, path: &str) -> Result<Option<String>> {
        if path == self.fail_path {
            return Err(Error::Message("Permission denied".into()));
        }
        self.inner.read(path)
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.inner.write(path, content)
    }

    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.inner.remove(path, prune_up_to)
    }

    fn write_private(&self, path: &str, content: &str) -> Result<()> {
        self.inner.write_private(path, content)
    }

    fn exists(&self, path: &str) -> Result<bool> {
        self.inner.exists(path)
    }

    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.inner.list_dir(path)
    }
}

#[test]
fn skips_non_directories_and_warns_about_unreadable_homes() {
    let fs = FailingFs::new("/home/me/.openclaw-old/openclaw.json");
    fs.inner.set(C, &fixture("shared.json"));
    fs.inner.set("/home/me/.openclaw-notes", "not a directory");
    fs.inner.set_dir("/home/me/.openclaw-old");
    let agent = listening(
        vec![slack("support", "SLACK_BOT_TOKEN", "SLACK_APP_TOKEN")],
        &VALUES,
    );
    let ctx = ProviderContext {
        fs: &fs,
        home: "/home/me".into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    let ops_before = fs.inner.ops();
    let found = OpenClaw.inspect(&agent, &ctx).unwrap();
    let ops_after = fs.inner.ops();
    assert_eq!(ops_before, ops_after, "inspect must be read-only");
    for d in &found {
        assert_eq!(d.agent.as_deref(), Some("support"), "{}", d.code);
        assert_eq!(
            d.path,
            vec!["agents".into(), "support".into()],
            "{}",
            d.code
        );
    }
    assert_eq!(
        only(&found, "openclaw/unchecked-home"),
        [(
            "openclaw/unchecked-home",
            "~/.openclaw-old can't be read, so Escadre can't check it for the same bot",
            "check its permissions, or remove it if it's unused"
        )]
    );
    // The regular file is silently skipped, plan not blocked.
    assert!(found.iter().all(|d| !d.message.contains("notes")));
}
