use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use escadre_openclaw::OpenClaw;
use escadre_provider::kit::json_keys;
use escadre_provider::testing::{Case, MemoryFs, Mode, conformance};
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Capabilities, ChangeAction, ChannelKind, ChannelSpec,
    ChannelSupport, ChannelTypeSupport, Diagnostic, Error, FileSystem, HostInfo, Provider,
    ProviderContext, Resource, Result, Right, Rights, Secret, SkillFile, SkillSpec, Support,
    ToolSpec,
};

const WS: &str = "/home/me/agents/support";
const C: &str = "/home/me/.openclaw/openclaw.json";

fn slack() -> ChannelSpec {
    ChannelSpec::Slack {
        name: "support".into(),
        token: "SLACK_BOT_TOKEN".into(),
        app_token: "SLACK_APP_TOKEN".into(),
        channel: None,
        users: vec![],
        dm_only: false,
    }
}

fn telegram() -> ChannelSpec {
    ChannelSpec::Telegram {
        name: "alerts".into(),
        token: "ALERTS_BOT_TOKEN".into(),
        chats: vec![],
        users: vec![],
        dm_only: false,
    }
}

/// `support` as in M4 spec §7.3, without channels.
fn base() -> AgentSpec {
    AgentSpec {
        name: "support".into(),
        provider: "openclaw".into(),
        model: Some("anthropic/claude-opus-4-6".into()),
        workspace: Some(WS.into()),
        role: "Answer support questions.\n".into(),
        ..Default::default()
    }
}

/// §7.3's agent, listening to `support` and `alerts`, with `vars` holding `values` (placeholders
/// for the names it leaves out).
fn listening(values: &[(&str, &str)]) -> AgentSpec {
    let mut agent = base();
    agent.channels = vec![slack(), telegram()];
    for name in OpenClaw.materializes(&agent) {
        let secret = values.iter().find(|(n, _)| *n == name).map_or_else(
            || Secret::placeholder(&name),
            |(_, v)| Secret::new(v.to_string()),
        );
        agent.vars.insert(name, secret);
    }
    agent
}

const VALUES: [(&str, &str); 3] = [
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
    ("ALERTS_BOT_TOKEN", "123456:example-token"),
];

fn host(env: &[(&str, &str)]) -> HostInfo {
    HostInfo {
        home: "/home/me".into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    }
}

fn ctx(fs: &dyn FileSystem) -> ProviderContext<'_> {
    ProviderContext {
        fs,
        home: "/home/me".into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    }
}

fn render(agent: &AgentSpec) -> Vec<Resource> {
    OpenClaw.render(agent, &host(&[])).unwrap()
}

fn skill() -> SkillSpec {
    SkillSpec {
        name: "triage".into(),
        files: vec![
            SkillFile {
                path: "SKILL.md".into(),
                content: "# Triage\n".into(),
            },
            SkillFile {
                path: "scripts/run.sh".into(),
                content: "echo hi\n".into(),
            },
        ],
    }
}

#[test]
fn declares_its_name_environment_channels_and_gateway() {
    assert_eq!(OpenClaw.name(), "openclaw");
    assert_eq!(
        OpenClaw.env(),
        [
            "OPENCLAW_CONFIG_PATH",
            "OPENCLAW_STATE_DIR",
            "OPENCLAW_PROFILE"
        ]
    );
    let kind = |kind, feature: &str| ChannelTypeSupport {
        kind,
        listen: Support::Yes,
        places: Support::Experimental {
            feature: feature.into(),
        },
        users: Support::No,
        dm_only: Support::No,
    };
    assert_eq!(
        OpenClaw.capabilities(),
        Capabilities {
            channels: Some(ChannelSupport {
                types: vec![
                    kind(ChannelKind::Slack, "Slack channel limits"),
                    kind(ChannelKind::Telegram, "Telegram chat limits"),
                ],
            }),
            ..Capabilities::default()
        }
    );
    assert_eq!(
        OpenClaw.materializes(&listening(&[])),
        ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN", "ALERTS_BOT_TOKEN"]
    );
    assert!(OpenClaw.materializes(&base()).is_empty());
    assert!(OpenClaw.env_presence().is_empty());
    assert_eq!(
        OpenClaw.gateway_name("support"),
        Ok(Some("the OpenClaw gateway".into()))
    );
    for action in [
        ChangeAction::Create,
        ChangeAction::Update,
        ChangeAction::Destroy,
    ] {
        assert_eq!(
            OpenClaw.gateway_hint("support", action),
            Ok(Some(
                "restart the OpenClaw gateway so it loads the changes".into()
            ))
        );
    }
}

#[test]
fn renders_the_workspace_the_entry_then_each_channels_account_and_binding() {
    let resources = render(&listening(&[]));
    let summary: Vec<(&str, &str, Option<&str>)> = resources
        .iter()
        .map(|r| (r.id.as_str(), r.label.as_str(), r.channel.as_deref()))
        .collect();
    assert_eq!(
        summary,
        [
            ("file:/home/me/agents/support/AGENTS.md", "AGENTS.md", None),
            (
                "file:/home/me/.openclaw/openclaw.json#/agents/entries/support",
                "~/.openclaw/openclaw.json (agents.entries.support)",
                None
            ),
            (
                "file:/home/me/.openclaw/openclaw.json#/channels/slack/accounts/support",
                "~/.openclaw/openclaw.json (channels.slack.accounts.support)",
                Some("support")
            ),
            (
                "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:support]",
                "~/.openclaw/openclaw.json (bindings: support)",
                Some("support")
            ),
            (
                "file:/home/me/.openclaw/openclaw.json#/channels/telegram/accounts/alerts",
                "~/.openclaw/openclaw.json (channels.telegram.accounts.alerts)",
                Some("alerts")
            ),
            (
                "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:alerts]",
                "~/.openclaw/openclaw.json (bindings: alerts)",
                Some("alerts")
            ),
        ]
    );
    let contents: Vec<&str> = resources.iter().map(|r| r.content.as_str()).collect();
    assert_eq!(
        contents,
        [
            "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nAnswer support questions.\n",
            "{\n  \"contextInjection\": \"always\",\n  \"model\": \"anthropic/claude-opus-4-6\",\n  \"workspace\": \"/home/me/agents/support\"\n}",
            "{\n  \"appToken\": \"${SLACK_APP_TOKEN}\",\n  \"botToken\": \"${SLACK_BOT_TOKEN}\"\n}",
            "{\n  \"agentId\": \"support\",\n  \"comment\": \"escadre:support\",\n  \"match\": {\n    \"accountId\": \"support\",\n    \"channel\": \"slack\"\n  }\n}",
            "{\n  \"botToken\": \"${ALERTS_BOT_TOKEN}\"\n}",
            "{\n  \"agentId\": \"support\",\n  \"comment\": \"escadre:alerts\",\n  \"match\": {\n    \"accountId\": \"alerts\",\n    \"channel\": \"telegram\"\n  }\n}",
        ]
    );
    // The value render differs only where the placeholders were.
    let values = render(&listening(&VALUES));
    assert_eq!(
        values[2].content,
        "{\n  \"appToken\": \"xapp-1-example\",\n  \"botToken\": \"xoxb-1-example\"\n}"
    );
    assert_eq!(
        values[4].content,
        "{\n  \"botToken\": \"123456:example-token\"\n}"
    );
}

#[test]
fn ends_agents_md_with_one_newline_and_writes_the_model_only_when_set() {
    let agent = AgentSpec {
        role: "Help.\n\n\n".into(),
        model: None,
        ..base()
    };
    let resources = render(&agent);
    assert_eq!(
        resources[0].content,
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nHelp.\n"
    );
    assert_eq!(
        resources[1].content,
        "{\n  \"contextInjection\": \"always\",\n  \"workspace\": \"/home/me/agents/support\"\n}"
    );
}

#[test]
fn writes_one_binding_per_place() {
    let mut agent = base();
    agent.channels = vec![
        ChannelSpec::Slack {
            name: "support".into(),
            token: "SLACK_BOT_TOKEN".into(),
            app_token: "SLACK_APP_TOKEN".into(),
            channel: Some("C0123456789".into()),
            users: vec![],
            dm_only: false,
        },
        ChannelSpec::Telegram {
            name: "alerts".into(),
            token: "ALERTS_BOT_TOKEN".into(),
            chats: vec!["-1001234567890".into(), "-1009876543210".into()],
            users: vec![],
            dm_only: false,
        },
    ];
    let resources = render(&agent);
    let bindings: Vec<(&str, &str, &str)> = resources
        .iter()
        .filter(|r| r.id.contains("#/bindings/"))
        .map(|r| (r.id.as_str(), r.label.as_str(), r.content.as_str()))
        .collect();
    assert_eq!(
        bindings,
        [
            (
                "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:support:C0123456789]",
                "~/.openclaw/openclaw.json (bindings: support C0123456789)",
                "{\n  \"agentId\": \"support\",\n  \"comment\": \"escadre:support:C0123456789\",\n  \"match\": {\n    \"accountId\": \"support\",\n    \"channel\": \"slack\",\n    \"peer\": {\n      \"id\": \"C0123456789\",\n      \"kind\": \"channel\"\n    }\n  }\n}"
            ),
            (
                "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:alerts:-1001234567890]",
                "~/.openclaw/openclaw.json (bindings: alerts -1001234567890)",
                "{\n  \"agentId\": \"support\",\n  \"comment\": \"escadre:alerts:-1001234567890\",\n  \"match\": {\n    \"accountId\": \"alerts\",\n    \"channel\": \"telegram\",\n    \"peer\": {\n      \"id\": \"-1001234567890\",\n      \"kind\": \"group\"\n    }\n  }\n}"
            ),
            (
                "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:alerts:-1009876543210]",
                "~/.openclaw/openclaw.json (bindings: alerts -1009876543210)",
                "{\n  \"agentId\": \"support\",\n  \"comment\": \"escadre:alerts:-1009876543210\",\n  \"match\": {\n    \"accountId\": \"alerts\",\n    \"channel\": \"telegram\",\n    \"peer\": {\n      \"id\": \"-1009876543210\",\n      \"kind\": \"group\"\n    }\n  }\n}"
            ),
        ]
    );
    // An account still comes right before its bindings.
    let order: Vec<&str> = resources.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(
        order[2],
        "~/.openclaw/openclaw.json (channels.slack.accounts.support)"
    );
    assert_eq!(
        order[4],
        "~/.openclaw/openclaw.json (channels.telegram.accounts.alerts)"
    );
}

#[test]
fn puts_skills_in_the_workspace() {
    let agent = AgentSpec {
        skills: vec![skill()],
        ..base()
    };
    let labels: Vec<(String, String)> = render(&agent)
        .into_iter()
        .map(|r| (r.id, r.label))
        .take(3)
        .collect();
    assert_eq!(
        labels,
        [
            (
                "file:/home/me/agents/support/AGENTS.md".into(),
                "AGENTS.md".into()
            ),
            (
                "file:/home/me/agents/support/skills/triage/SKILL.md".into(),
                "skills/triage/SKILL.md".into()
            ),
            (
                "file:/home/me/agents/support/skills/triage/scripts/run.sh".into(),
                "skills/triage/scripts/run.sh".into()
            ),
        ]
    );
}

/// Variables set on a host.
type Env<'a> = &'a [(&'a str, &'a str)];

#[test]
fn finds_the_config_file_the_way_openclaw_does() {
    let entry_of = |env: &[(&str, &str)]| {
        let r = OpenClaw.render(&base(), &host(env)).unwrap().remove(1);
        (r.id, r.label)
    };
    let cases: [(Env, &str, &str); 7] = [
        (&[], C, "~/.openclaw/openclaw.json"),
        (
            &[("OPENCLAW_PROFILE", "dev")],
            "/home/me/.openclaw-dev/openclaw.json",
            "~/.openclaw-dev/openclaw.json",
        ),
        (
            &[("OPENCLAW_STATE_DIR", "/srv/openclaw/")],
            "/srv/openclaw/openclaw.json",
            "/srv/openclaw/openclaw.json",
        ),
        (
            &[("OPENCLAW_STATE_DIR", " ~/oc ")],
            "/home/me/oc/openclaw.json",
            "~/oc/openclaw.json",
        ),
        (
            &[
                ("OPENCLAW_STATE_DIR", "/srv/oc"),
                ("OPENCLAW_PROFILE", "dev"),
            ],
            "/srv/oc/openclaw.json",
            "/srv/oc/openclaw.json",
        ),
        (
            &[
                ("OPENCLAW_CONFIG_PATH", "~/etc/oc.json"),
                ("OPENCLAW_STATE_DIR", "/srv/oc"),
            ],
            "/home/me/etc/oc.json",
            "~/etc/oc.json",
        ),
        (
            &[("OPENCLAW_CONFIG_PATH", "  "), ("OPENCLAW_PROFILE", "")],
            C,
            "~/.openclaw/openclaw.json",
        ),
    ];
    for (env, path, shown) in cases {
        assert_eq!(
            entry_of(env),
            (
                format!("file:{path}#/agents/entries/support"),
                format!("{shown} (agents.entries.support)")
            ),
            "{env:?}"
        );
    }
}

#[test]
fn refuses_a_relative_openclaw_home() {
    for (key, value) in [
        ("OPENCLAW_STATE_DIR", "oc"),
        ("OPENCLAW_CONFIG_PATH", "./openclaw.json"),
    ] {
        assert_eq!(
            OpenClaw.render(&base(), &host(&[(key, value)])),
            Err(Error::from(
                Diagnostic::error(
                    "openclaw/relative-home",
                    format!("{key} on this host isn't an absolute path")
                )
                .with_fix("set it to an absolute path")
                .with_agent("support")
                .with_path(vec!["agents".into(), "support".into()])
            ))
        );
    }
}

const BEFORE: &str = r#"{
  "gateway": {
    "port": 18789
  },
  "agents": {
    "ownership": "explicit",
    "entries": {
      "main": {
        "workspace": "/home/me/openclaw-main"
      }
    }
  }
}
"#;

const AFTER: &str = r#"{
  "gateway": {
    "port": 18789
  },
  "agents": {
    "ownership": "explicit",
    "entries": {
      "main": {
        "workspace": "/home/me/openclaw-main"
      },
      "support": {
        "contextInjection": "always",
        "model": "anthropic/claude-opus-4-6",
        "workspace": "/home/me/agents/support"
      }
    }
  },
  "channels": {
    "slack": {
      "accounts": {
        "support": {
          "appToken": "xapp-1-example",
          "botToken": "xoxb-1-example"
        }
      }
    },
    "telegram": {
      "accounts": {
        "alerts": {
          "botToken": "123456:example-token"
        }
      }
    }
  },
  "bindings": [
    {
      "agentId": "support",
      "comment": "escadre:alerts",
      "match": {
        "accountId": "alerts",
        "channel": "telegram"
      }
    },
    {
      "agentId": "support",
      "comment": "escadre:support",
      "match": {
        "accountId": "support",
        "channel": "slack"
      }
    }
  ]
}
"#;

#[test]
fn writes_the_spec_example_byte_for_byte() {
    let fs = MemoryFs::new();
    fs.set(C, BEFORE);
    for resource in render(&listening(&VALUES)) {
        OpenClaw.write(&resource, &ctx(&fs)).unwrap();
    }
    assert_eq!(fs.files()[C], AFTER);
    assert_eq!(fs.mode(C), Some(Mode::Private));
    assert_eq!(
        fs.files()["/home/me/agents/support/AGENTS.md"],
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nAnswer support questions.\n"
    );
    assert_eq!(
        fs.mode("/home/me/agents/support/AGENTS.md"),
        Some(Mode::Default)
    );
}

#[test]
fn reads_back_each_key_whatever_the_order_of_its_members() {
    let fs = MemoryFs::new();
    fs.set(C, AFTER);
    // Every key: the workspace file isn't on this file system.
    for resource in render(&listening(&VALUES)).into_iter().skip(1) {
        assert_eq!(
            OpenClaw.read(&resource.id, &ctx(&fs)).unwrap(),
            Some(resource.content.clone()),
            "{}",
            resource.label
        );
    }
    // Reordered by hand, or by OpenClaw's own rewrite: same content.
    fs.set(
        C,
        r#"{"agents": {"entries": {"support": {"workspace": "/home/me/agents/support", "model": "anthropic/claude-opus-4-6", "contextInjection": "always"}}}}"#,
    );
    let entry = &render(&base())[1];
    assert_eq!(
        OpenClaw.read(&entry.id, &ctx(&fs)).unwrap(),
        Some(entry.content.clone())
    );
    fs.delete(C);
    assert_eq!(OpenClaw.read(&entry.id, &ctx(&fs)).unwrap(), None);
}

#[test]
fn writes_the_config_only_when_a_key_changes() {
    let fs = MemoryFs::new();
    fs.set(C, AFTER);
    for resource in render(&listening(&VALUES)) {
        OpenClaw.write(&resource, &ctx(&fs)).unwrap();
    }
    assert_eq!(fs.ops(), ["write /home/me/agents/support/AGENTS.md"]);
    assert_eq!(fs.files()[C], AFTER);
}

#[test]
fn removes_its_keys_and_gives_your_file_back() {
    let fs = MemoryFs::new();
    fs.set(C, AFTER);
    let resources = render(&listening(&VALUES));
    // Bindings before their account, the entry last.
    for i in [5, 4, 3, 2, 1] {
        OpenClaw.remove(&resources[i].id, &ctx(&fs)).unwrap();
        OpenClaw.remove(&resources[i].id, &ctx(&fs)).unwrap();
    }
    assert_eq!(fs.files()[C], BEFORE);
    assert_eq!(fs.ops().len(), 5, "a missing key writes nothing");
    // Escadre's entry alone: the file goes with it.
    fs.set(C, "{\"agents\": {\"entries\": {\"support\": {}}}}");
    OpenClaw.remove(&resources[1].id, &ctx(&fs)).unwrap();
    assert_eq!(fs.files().get(C), None);
    assert_eq!(fs.ops().last().unwrap(), &format!("remove {C}"));
    // No file, nothing to do.
    OpenClaw.remove(&resources[1].id, &ctx(&fs)).unwrap();
    assert_eq!(fs.ops().len(), 6);
}

/// Your own setup, in JSON5: an account and a binding Escadre doesn't manage.
const YOURS: &str = r#"// Mine, not Escadre's.
{
  gateway: { port: 18789 },
  agents: {
    ownership: "explicit",
    entries: { main: { workspace: "/home/me/openclaw-main" } },
  },
  channels: {
    slack: {
      accounts: {
        work: { botToken: "${WORK_BOT_TOKEN}", appToken: "${WORK_APP_TOKEN}" },
      },
    },
  },
  bindings: [
    { agentId: "main", match: { channel: "slack", accountId: "work" } },
  ],
}
"#;

const YOURS_AND_ESCADRES: &str = r#"{
  "gateway": {
    "port": 18789
  },
  "agents": {
    "ownership": "explicit",
    "entries": {
      "main": {
        "workspace": "/home/me/openclaw-main"
      },
      "support": {
        "contextInjection": "always",
        "model": "anthropic/claude-opus-4-6",
        "workspace": "/home/me/agents/support"
      }
    }
  },
  "channels": {
    "slack": {
      "accounts": {
        "work": {
          "botToken": "${WORK_BOT_TOKEN}",
          "appToken": "${WORK_APP_TOKEN}"
        },
        "support": {
          "appToken": "xapp-1-example",
          "botToken": "xoxb-1-example"
        }
      }
    },
    "telegram": {
      "accounts": {
        "alerts": {
          "botToken": "123456:example-token"
        }
      }
    }
  },
  "bindings": [
    {
      "agentId": "support",
      "comment": "escadre:alerts",
      "match": {
        "accountId": "alerts",
        "channel": "telegram"
      }
    },
    {
      "agentId": "support",
      "comment": "escadre:support",
      "match": {
        "accountId": "support",
        "channel": "slack"
      }
    },
    {
      "agentId": "main",
      "match": {
        "channel": "slack",
        "accountId": "work"
      }
    }
  ]
}
"#;

#[test]
fn keeps_your_own_accounts_and_bindings() {
    let fs = MemoryFs::new();
    fs.set(C, YOURS);
    let resources = render(&listening(&VALUES));
    for resource in &resources {
        OpenClaw.write(resource, &ctx(&fs)).unwrap();
    }
    // Yours stay as they are; Escadre's bindings go first, its account after yours.
    assert_eq!(fs.files()[C], YOURS_AND_ESCADRES);
    for i in [5, 4, 3, 2, 1] {
        OpenClaw.remove(&resources[i].id, &ctx(&fs)).unwrap();
    }
    // Your values come back; comments and JSON5 syntax don't survive a write (M4 spec §5).
    let values = |text: &str| {
        let doc = json_keys::parse(Some(text), json_keys::Syntax::Json5).unwrap();
        json_keys::canonical(&serde_json::Value::Object(doc))
    };
    assert_eq!(values(&fs.files()[C]), values(YOURS));
}

/// Records where each removal stops pruning.
#[derive(Default)]
struct Prunes {
    fs: MemoryFs,
    removed: Mutex<Vec<(String, Option<String>)>>,
}

impl FileSystem for Prunes {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.fs.read(path)
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.removed
            .lock()
            .unwrap()
            .push((path.into(), prune_up_to.map(String::from)));
        self.fs.remove(path, prune_up_to)
    }
}

#[test]
fn prunes_skill_directories_only_inside_the_workspace() {
    let fs = Prunes::default();
    let ids = [
        "file:/home/me/agents/support/AGENTS.md",
        "file:/home/me/agents/support/skills/triage/SKILL.md",
        "file:/home/me/agents/support/skills/triage/docs/skills/x.md",
        "file:/home/me/skills/agent/AGENTS.md",
        "file:/home/me/skills/agent/skills/triage/SKILL.md",
    ];
    for id in ids {
        OpenClaw.remove(id, &ctx(&fs)).unwrap();
    }
    let boundaries: Vec<Option<String>> = fs
        .removed
        .lock()
        .unwrap()
        .iter()
        .map(|(_, b)| b.clone())
        .collect();
    assert_eq!(
        boundaries,
        [
            None,
            Some("/home/me/agents/support".into()),
            Some("/home/me/agents/support/skills/triage/docs".into()),
            None,
            Some("/home/me/skills/agent".into()),
        ]
    );
}

#[test]
fn owns_only_the_ids_it_renders() {
    let agent = AgentSpec {
        skills: vec![skill()],
        ..listening(&[])
    };
    for resource in render(&agent) {
        assert!(OpenClaw.owns(&resource.id), "{}", resource.id);
    }
    for id in [
        "file:/home/me/agents/support/skills/triage/docs/skills/x.md",
        "file:/home/me/skills/agent/AGENTS.md",
        "file:/srv/oc/openclaw.json#/channels/telegram/accounts/alerts",
        "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:alerts:-1001234567890]",
    ] {
        assert!(OpenClaw.owns(id), "{id}");
    }
    let refused = [
        "mem:/x",
        "/home/me/agents/support/AGENTS.md",
        "file:agents/support/AGENTS.md",
        "file:/AGENTS.md",
        "file:/home/me/agents/support/SOUL.md",
        "file:/home/me/agents/support/skills/triage",
        "file:/skills/triage/SKILL.md",
        "file:/home/me/agents/../AGENTS.md",
        "file:/home/me/agents//support/AGENTS.md",
        "file:/home/me/agents/./support/skills/triage/SKILL.md",
        // The whole config, and keys Escadre never writes.
        "file:/home/me/.openclaw/openclaw.json",
        "file:/home/me/.openclaw/openclaw.json#",
        "file:/home/me/.openclaw/openclaw.json#/gateway",
        "file:/home/me/.openclaw/openclaw.json#/agents/entries",
        "file:/home/me/.openclaw/openclaw.json#/agents/entries/",
        "file:/home/me/.openclaw/openclaw.json#/agents/defaults/support",
        "file:/home/me/.openclaw/openclaw.json#/agents/entries/support/model",
        "file:/home/me/.openclaw/openclaw.json#/agents/entries/a~2b",
        "file:/home/me/.openclaw/openclaw.json#/channels/slack/botToken",
        "file:/home/me/.openclaw/openclaw.json#/channels/slack/accounts",
        "file:/home/me/.openclaw/openclaw.json#/channels/discord/accounts/support",
        "file:/home/me/.openclaw/openclaw.json#/bindings",
        "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=mine]",
        "file:/home/me/.openclaw/openclaw.json#/bindings/[agentId=support]",
        "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:]",
        "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:support:]",
        "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:a:b:c]",
        "file:.openclaw/openclaw.json#/agents/entries/support",
        "file:/home/me/a#b/openclaw.json#/agents/entries/support",
    ];
    // Refused ids never reach the file system.
    let fs = MemoryFs::new();
    fs.set(C, AFTER);
    fs.set("/home/me/agents/support/SOUL.md", "Be kind.\n");
    for id in refused {
        let resource = Resource {
            id: id.into(),
            label: "x".into(),
            content: "{}".into(),
            channel: None,
            uploads: Vec::new(),
        };
        assert!(!OpenClaw.owns(id), "{id}");
        assert!(OpenClaw.read(id, &ctx(&fs)).is_err(), "{id}");
        assert!(OpenClaw.write(&resource, &ctx(&fs)).is_err(), "{id}");
        assert!(OpenClaw.remove(id, &ctx(&fs)).is_err(), "{id}");
    }
    assert!(fs.ops().is_empty());
    assert_eq!(fs.files()[C], AFTER);
    assert_eq!(
        OpenClaw.remove("file:/home/me/.openclaw/openclaw.json", &ctx(&fs)),
        Err(Error::Message(
            "openclaw doesn't manage file:/home/me/.openclaw/openclaw.json".into()
        ))
    );
}

/// Agents whose workspace files would have a `#` in their path, each with its `check` rows.
fn hashed() -> Vec<(AgentSpec, Vec<Row>)> {
    let skill_hash = |path: &str, index: &str| {
        row(
            "openclaw/skill-hash",
            &format!("openclaw can't use a skill path that contains #: {path}"),
            "rename it without #",
            &format!("agents.support.skills.{index}"),
        )
    };
    let experimental = row(
        "openclaw/experimental",
        "Escadre's openclaw support for workspace skills is experimental",
        "check that support lists its skills after apply",
        "agents.support.skills",
    );
    let file = |path: &str| SkillFile {
        path: path.into(),
        content: "x\n".into(),
    };
    vec![
        (
            AgentSpec {
                workspace: Some("/home/me/agents/a#b".into()),
                ..base()
            },
            vec![row(
                "openclaw/workspace-hash",
                "openclaw can't use a workspace path that contains #",
                "move support to a folder without # in its path",
                "agents.support.workspace",
            )],
        ),
        // A skill folder, every file of it, reported once.
        (
            AgentSpec {
                skills: vec![
                    skill(),
                    SkillSpec {
                        name: "triage#2".into(),
                        ..skill()
                    },
                ],
                ..base()
            },
            vec![experimental.clone(), skill_hash("triage#2/SKILL.md", "1")],
        ),
        // A file inside a skill: its id would read as the key agents.entries.support of a JSON
        // file `W/skills/triage/a`.
        (
            AgentSpec {
                skills: vec![SkillSpec {
                    name: "triage".into(),
                    files: vec![
                        file("SKILL.md"),
                        file("a#/agents/entries/support"),
                        file("b#c"),
                    ],
                }],
                ..base()
            },
            vec![
                experimental,
                skill_hash("triage/a#/agents/entries/support", "0"),
            ],
        ),
    ]
}

#[test]
fn refuses_a_hash_in_its_paths() {
    for (agent, rows) in hashed() {
        assert_eq!(codes(&agent), rows, "{:?}", agent.workspace);
    }
    assert_eq!(
        OpenClaw.render(
            &base(),
            &host(&[("OPENCLAW_CONFIG_PATH", "/home/me/oc#1.json")])
        ),
        Err(Error::Message(
            "can't use file:/home/me/oc#1.json#/agents/entries/support: a # in the path or the pointer can't be told from the one that starts it"
                .into()
        ))
    );
}

#[test]
fn never_renders_a_workspace_file_whose_path_holds_a_hash() {
    for (agent, _) in hashed() {
        let fs = MemoryFs::new();
        let rendered = OpenClaw.render(&agent, &host(&[]));
        for resource in rendered.iter().flatten() {
            OpenClaw.write(resource, &ctx(&fs)).unwrap();
        }
        assert!(fs.ops().is_empty(), "{:?}", fs.ops());
        let refused = OpenClaw
            .check(&agent)
            .into_iter()
            .find(Diagnostic::is_error);
        assert_eq!(rendered, Err(Error::from(refused.unwrap())));
    }
}

#[test]
fn reports_a_broken_config_without_quoting_it() {
    let fs = MemoryFs::new();
    fs.set(C, "{\n  \"x\": xoxb-1-example\n}\n");
    let entry = &render(&base())[1];
    assert_eq!(
        OpenClaw.read(&entry.id, &ctx(&fs)),
        Err(Error::Message(
            "can't read ~/.openclaw/openclaw.json: line 2, column 8".into()
        ))
    );
    fs.set(C, "{\"agents\": [\"main\"]}");
    assert_eq!(
        OpenClaw.write(entry, &ctx(&fs)),
        Err(Error::Message(
            "can't write agents.entries.support: agents isn't an object in ~/.openclaw/openclaw.json"
                .into()
        ))
    );
    assert_eq!(
        OpenClaw.read("mem:/x", &ctx(&fs)),
        Err(Error::Message("openclaw doesn't manage mem:/x".into()))
    );
}

#[test]
fn tells_you_how_to_free_a_key_someone_else_wrote() {
    let resources = render(&listening(&[]));
    assert_eq!(OpenClaw.unmanaged_fix(&base(), &resources[0]), Ok(None));
    for resource in &resources[1..] {
        assert_eq!(
            OpenClaw.unmanaged_fix(&base(), resource),
            Ok(Some(
                "remove it from ~/.openclaw/openclaw.json, or rename the agent or channel in escadre.yaml"
                    .into()
            )),
            "{}",
            resource.label
        );
    }
}

/// A `check` diagnostic: code, message, fix and dotted path.
type Row = (String, String, Option<String>, String);

fn codes(agent: &AgentSpec) -> Vec<Row> {
    OpenClaw
        .check(agent)
        .into_iter()
        .map(|d| {
            let path: Vec<String> = d
                .path
                .iter()
                .map(|s| match s {
                    escadre_provider::PathSegment::Key(k) => k.clone(),
                    escadre_provider::PathSegment::Index(i) => i.to_string(),
                })
                .collect();
            assert_eq!(d.agent.as_deref(), Some("support"));
            (d.code, d.message, d.fix, path.join("."))
        })
        .collect()
}

fn row(code: &str, message: &str, fix: &str, path: &str) -> Row {
    (code.into(), message.into(), Some(fix.into()), path.into())
}

#[test]
fn needs_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..base()
    };
    assert_eq!(
        codes(&agent),
        [row(
            "openclaw/needs-workspace",
            "openclaw needs a workspace",
            "add workspace: ./agents/support",
            "agents.support"
        )]
    );
    assert!(matches!(
        OpenClaw.render(&agent, &host(&[])),
        Err(Error::Diagnostic(d)) if d.code == "openclaw/needs-workspace"
    ));
}

#[test]
fn has_no_spend_limits_and_no_tools_of_its_own() {
    let agent = AgentSpec {
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        tools: vec![ToolSpec::Http {
            name: "docs".into(),
            url: "https://docs.example/mcp".into(),
            headers: Default::default(),
        }],
        ..base()
    };
    assert_eq!(
        codes(&agent),
        [
            row(
                "openclaw/no-budget",
                "openclaw has no spend limits Escadre can set, but budget is set",
                "remove budget, or move support to a provider that supports it",
                "agents.support.budget"
            ),
            row(
                "openclaw/no-tools",
                "openclaw shares MCP servers with every agent on the gateway, so support can't have its own tools",
                "remove tools from support, or move it to a provider that scopes tools per agent",
                "agents.support.tools"
            ),
        ]
    );
}

#[test]
fn refuses_every_right_for_now() {
    let mcp = |name: &str| Right::Mcp {
        tool: "docs".into(),
        name: name.into(),
    };
    let agent = AgentSpec {
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::FilesRead), mcp("search")],
            ask: vec![Right::Builtin(BuiltinRight::Shell), mcp("*")],
            deny: vec![Right::Builtin(BuiltinRight::FilesRead), mcp("delete")],
        },
        ..base()
    };
    assert_eq!(
        codes(&agent),
        [
            row(
                "openclaw/cant-allow",
                "escadre can't set files.read on openclaw yet",
                "remove it from allow; openclaw's own tool policy then decides",
                "agents.support.rights.allow"
            ),
            row(
                "openclaw/cant-ask",
                "openclaw can't ask before shell",
                "move shell to allow or deny",
                "agents.support.rights.ask"
            ),
            row(
                "openclaw/cant-ask",
                "openclaw can't ask before docs.*",
                "move docs.* to allow or deny",
                "agents.support.rights.ask"
            ),
            row(
                "openclaw/cant-deny",
                "escadre can't deny files.read on openclaw yet",
                "remove it from deny, or move support to a provider that can deny it",
                "agents.support.rights.deny"
            ),
        ]
    );
}

#[test]
fn needs_a_model_with_its_provider() {
    for model in ["opus", "/opus", "anthropic/", "anthropic /opus", "a/b c"] {
        let agent = AgentSpec {
            model: Some(model.into()),
            ..base()
        };
        assert_eq!(
            codes(&agent),
            [row(
                "openclaw/model-format",
                &format!("openclaw needs a model like anthropic/claude-opus-4-6, not \"{model}\""),
                "use provider/model",
                "agents.support.model"
            )],
            "{model}"
        );
    }
    for model in ["anthropic/claude-opus-4-6", "openai/gpt-5.6-sol", "a/b/c"] {
        let agent = AgentSpec {
            model: Some(model.into()),
            ..base()
        };
        assert!(codes(&agent).is_empty(), "{model}");
    }
}

#[test]
fn calls_workspace_skills_experimental() {
    let agent = AgentSpec {
        skills: vec![skill()],
        ..base()
    };
    let found = OpenClaw.check(&agent);
    assert!(!found[0].is_error());
    assert_eq!(
        codes(&agent),
        [row(
            "openclaw/experimental",
            "Escadre's openclaw support for workspace skills is experimental",
            "check that support lists its skills after apply",
            "agents.support.skills"
        )]
    );
}

#[test]
fn reports_its_checks_in_table_order() {
    let agent = AgentSpec {
        workspace: None,
        model: Some("opus".into()),
        skills: vec![skill()],
        budget: Some(Budget {
            amount: 5.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        tools: vec![ToolSpec::Http {
            name: "docs".into(),
            url: "https://docs.example/mcp".into(),
            headers: Default::default(),
        }],
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::WebSearch)],
            ask: vec![Right::Builtin(BuiltinRight::FilesWrite)],
            deny: vec![Right::Builtin(BuiltinRight::Shell)],
        },
        ..base()
    };
    let order: Vec<String> = codes(&agent).into_iter().map(|(code, ..)| code).collect();
    assert_eq!(
        order,
        [
            "openclaw/needs-workspace",
            "openclaw/no-budget",
            "openclaw/no-tools",
            "openclaw/cant-allow",
            "openclaw/cant-ask",
            "openclaw/cant-deny",
            "openclaw/model-format",
            "openclaw/experimental",
        ]
    );
    assert!(codes(&listening(&[])).is_empty());
}

#[test]
fn passes_the_conformance_suite() {
    let places = AgentSpec {
        channels: vec![
            ChannelSpec::Slack {
                name: "support".into(),
                token: "SLACK_BOT_TOKEN".into(),
                app_token: "SLACK_APP_TOKEN".into(),
                channel: Some("C0123456789".into()),
                users: vec![],
                dm_only: false,
            },
            ChannelSpec::Telegram {
                name: "alerts".into(),
                token: "ALERTS_BOT_TOKEN".into(),
                chats: vec!["-1001234567890".into()],
                users: vec![],
                dm_only: false,
            },
        ],
        ..base()
    };
    let elsewhere = HostInfo {
        home: "/Users/me".into(),
        env: BTreeMap::from([(
            "OPENCLAW_CONFIG_PATH".to_string(),
            "~/oc/openclaw.json".to_string(),
        )]),
    };
    conformance(
        &OpenClaw,
        &[
            Case::new("bare agent", base()),
            Case::new(
                "with skills",
                AgentSpec {
                    skills: vec![skill()],
                    ..base()
                },
            ),
            Case::new("listening to slack and telegram", listening(&[])),
            Case::new("limited to places", places),
            Case::new("on another host", listening(&[])).on(elsewhere),
            Case::new(
                "with a profile",
                AgentSpec {
                    workspace: Some("/srv/agents/support".into()),
                    ..listening(&[])
                },
            )
            .on(host(&[("OPENCLAW_PROFILE", "work")])),
        ],
    );
}
