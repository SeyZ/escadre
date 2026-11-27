mod common;

use std::collections::BTreeMap;
use std::sync::Mutex;

use common::*;
use escadre_hermes::Hermes;
use escadre_provider::testing::{Case, MemoryFs, Mode, conformance};
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Capabilities, ChangeAction, ChannelKind, ChannelSpec,
    ChannelSupport, ChannelTypeSupport, Diagnostic, Error, FileSystem, HostInfo, PathSegment,
    Provider, Resource, Result, Right, Rights, Secret, SkillFile, SkillSpec, Support, ToolSpec,
    mask, values_of,
};

fn render(agent: &AgentSpec) -> Vec<Resource> {
    Hermes.render(agent, &host(&[])).unwrap()
}

fn content<'a>(resources: &'a [Resource], label: &str) -> &'a str {
    &resources
        .iter()
        .find(|r| r.label == label)
        .unwrap_or_else(|| panic!("no {label}"))
        .content
}

/// The §4.5 block of `config.yaml`, between its markers, for these lines of `env:`.
fn settings(token: &str) -> String {
    let messaging = r#"["file", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]"#;
    format!(
        "model:\n  default: \"anthropic/claude-opus-4.6\"\nskills:\n  external_dirs: [\"{P}/escadre-skills\"]\nplatform_toolsets:\n  cli: [\"file\", \"web\", \"browser\", \"vision\", \"image_gen\", \"skills\", \"todo\", \"cronjob\"]\n  telegram: {messaging}\n  discord: {messaging}\n  whatsapp: {messaging}\n  slack: {messaging}\n  signal: {messaging}\nmcp_servers:\n  github:\n    command: \"npx\"\n    args: [\"-y\", \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: \"{token}\"\n"
    )
}

#[test]
fn declares_its_name_environment_channels_and_gateway() {
    assert_eq!(Hermes.name(), "hermes");
    assert_eq!(Hermes.env(), ["HERMES_HOME"]);
    let kind = |kind| ChannelTypeSupport {
        kind,
        listen: Support::Experimental {
            feature: "channels through one gateway per profile".into(),
        },
        places: Support::No,
        users: Support::Required,
        dm_only: Support::No,
    };
    assert_eq!(
        Hermes.capabilities(),
        Capabilities {
            channels: Some(ChannelSupport {
                types: vec![kind(ChannelKind::Slack), kind(ChannelKind::Telegram)],
            }),
            ..Capabilities::default()
        }
    );
    assert_eq!(
        Hermes.gateway_name("support"),
        Ok(Some(
            "support's hermes gateway (hermes -p support gateway)".to_string()
        ))
    );
    for (action, hint) in [
        (
            ChangeAction::Create,
            "start its gateway with hermes -p support gateway",
        ),
        (
            ChangeAction::Update,
            "restart its gateway to load the changes: hermes -p support gateway",
        ),
        (
            ChangeAction::Destroy,
            "stop the gateway you started with hermes -p support gateway",
        ),
    ] {
        assert_eq!(
            Hermes.gateway_hint("support", action),
            Ok(Some(hint.to_string()))
        );
    }
}

#[test]
fn renders_the_persona_settings_skills_then_each_channels_block() {
    let agent = AgentSpec {
        skills: vec![triage()],
        channels: vec![help(), alerts()],
        ..base()
    };
    let resources = render(&with_vars(agent, &[]));
    let described: Vec<(&str, &str, Option<&str>)> = resources
        .iter()
        .map(|r| (r.id.as_str(), r.label.as_str(), r.channel.as_deref()))
        .collect();
    assert_eq!(
        described,
        [
            (
                "file:/home/me/.hermes/profiles/support/SOUL.md",
                "~/.hermes/profiles/support/SOUL.md",
                None
            ),
            (
                "file:/home/me/.hermes/profiles/support/config.yaml#escadre:settings",
                "~/.hermes/profiles/support/config.yaml (settings)",
                None
            ),
            (
                "file:/home/me/.hermes/profiles/support/escadre-skills/triage/SKILL.md",
                "~/.hermes/profiles/support/escadre-skills/triage/SKILL.md",
                None
            ),
            (
                "file:/home/me/.hermes/profiles/support/escadre-skills/triage/scripts/run.sh",
                "~/.hermes/profiles/support/escadre-skills/triage/scripts/run.sh",
                None
            ),
            (
                "file:/home/me/.hermes/profiles/support/.env#escadre:channels.help",
                "~/.hermes/profiles/support/.env (channels.help)",
                Some("help")
            ),
            (
                "file:/home/me/.hermes/profiles/support/.env#escadre:channels.alerts",
                "~/.hermes/profiles/support/.env (channels.alerts)",
                Some("alerts")
            ),
        ]
    );
    assert_eq!(
        resources[0].content,
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nAnswer support questions.\n"
    );
    assert_eq!(resources[3].content, "echo hi\n");
    assert_eq!(
        resources[4].content,
        "SLACK_BOT_TOKEN=${SLACK_BOT_TOKEN}\nSLACK_APP_TOKEN=${SLACK_APP_TOKEN}\nSLACK_ALLOWED_USERS=U024BE7LH,U0G9QF9C6\n"
    );
    assert_eq!(
        resources[5].content,
        "TELEGRAM_BOT_TOKEN=${ALERTS_BOT_TOKEN}\nTELEGRAM_ALLOWED_USERS=123456789\n"
    );
    let role = AgentSpec {
        role: "Answer.\n\n\n".into(),
        ..base()
    };
    assert!(render(&role)[0].content.ends_with("-->\n\nAnswer.\n"));
}

#[test]
fn writes_the_spec_example_byte_for_byte() {
    let fs = MemoryFs::new();
    fs.set(&format!("{P}/.env"), "OPENROUTER_API_KEY=sk-or-example\n");
    let resources = render(&example(&VALUES));
    for resource in &resources {
        Hermes.write(resource, &ctx(&fs)).unwrap();
    }
    let files = fs.files();
    assert_eq!(
        files[&format!("{P}/config.yaml")],
        format!(
            "# BEGIN escadre:settings\n{}# END escadre:settings\n",
            settings("ghp_example0000")
        )
    );
    assert_eq!(
        files[&format!("{P}/.env")],
        "OPENROUTER_API_KEY=sk-or-example\n\n# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-1-example\nSLACK_APP_TOKEN=xapp-1-example\nSLACK_ALLOWED_USERS=U024BE7LH,U0G9QF9C6\n# END escadre:channels.help\n"
    );
    assert_eq!(
        files[&format!("{P}/SOUL.md")],
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nAnswer support questions.\n"
    );
    assert_eq!(
        files[&format!("{P}/escadre-skills/triage/SKILL.md")],
        "# Triage\n"
    );
    for path in files.keys() {
        assert_eq!(fs.mode(path), Some(Mode::Private), "{path}");
    }
    assert_eq!(
        fs.ops(),
        [
            format!("write {P}/SOUL.md"),
            format!("write {P}/config.yaml"),
            format!("write {P}/escadre-skills/triage/SKILL.md"),
            format!("write {P}/.env"),
        ]
    );
    // The placeholder render, which state hashes, holds `${GITHUB_TOKEN}` instead.
    let placeholders = render(&example(&[]));
    assert_eq!(
        content(
            &placeholders,
            "~/.hermes/profiles/support/config.yaml (settings)"
        ),
        settings("${GITHUB_TOKEN}")
    );
}

#[test]
fn writes_only_the_settings_that_apply() {
    let settings_of = settings_of_agent;
    assert_eq!(settings_of(base()), "");
    assert_eq!(
        settings_of(AgentSpec {
            workspace: Some("/home/me/agents/support".into()),
            ..base()
        }),
        "terminal:\n  cwd: \"/home/me/agents/support\"\n"
    );
    assert_eq!(
        settings_of(AgentSpec {
            model: Some("openai/gpt-5.6-sol".into()),
            workspace: Some("/srv/w".into()),
            ..base()
        }),
        "model:\n  default: \"openai/gpt-5.6-sol\"\nterminal:\n  cwd: \"/srv/w\"\n"
    );
    // Allowing needs nothing, and so does a right left out.
    let allowed = AgentSpec {
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::Shell)],
            ..Rights::default()
        },
        ..base()
    };
    assert_eq!(settings_of(allowed), "");
}

#[test]
fn turns_toolsets_off_on_every_platform_of_the_example() {
    let toolsets = |rights: &[Right]| {
        let agent = AgentSpec {
            rights: deny(rights),
            ..base()
        };
        let text = settings_of_agent(agent);
        let lines: Vec<String> = text.lines().skip(1).map(str::to_string).collect();
        (text.lines().next().unwrap_or_default().to_string(), lines)
    };
    let files = [
        Right::Builtin(BuiltinRight::FilesRead),
        Right::Builtin(BuiltinRight::FilesWrite),
    ];
    let web = [
        Right::Builtin(BuiltinRight::WebFetch),
        Right::Builtin(BuiltinRight::WebSearch),
    ];
    let (first, lines) = toolsets(&files);
    assert_eq!(first, "platform_toolsets:");
    assert_eq!(
        lines,
        [
            r#"  cli: ["terminal", "web", "browser", "vision", "image_gen", "skills", "todo", "cronjob"]"#,
            r#"  telegram: ["terminal", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]"#,
            r#"  discord: ["terminal", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]"#,
            r#"  whatsapp: ["terminal", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]"#,
            r#"  slack: ["terminal", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]"#,
            r#"  signal: ["terminal", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]"#,
        ]
    );
    let (_, lines) = toolsets(&web);
    assert_eq!(
        lines[..2],
        [
            r#"  cli: ["terminal", "file", "vision", "image_gen", "skills", "todo", "cronjob"]"#,
            r#"  telegram: ["terminal", "file", "vision", "image_gen", "tts", "skills", "todo", "cronjob", "send_message"]"#,
        ]
    );
    let all: Vec<Right> = BuiltinRight::ALL.into_iter().map(Right::Builtin).collect();
    let (_, lines) = toolsets(&all);
    assert_eq!(
        lines[..2],
        [
            r#"  cli: ["vision", "image_gen", "skills", "todo", "cronjob"]"#,
            r#"  telegram: ["vision", "image_gen", "tts", "skills", "todo", "cronjob", "send_message"]"#,
        ]
    );
    // Half a pair turns nothing off (and `check` refuses it).
    assert_eq!(toolsets(&files[..1]).0, "");
}

/// The settings block of `agent` as given: a variable missing from `vars` stays a placeholder.
fn settings_of_agent(agent: AgentSpec) -> String {
    content(
        &render(&agent),
        "~/.hermes/profiles/support/config.yaml (settings)",
    )
    .to_string()
}

#[test]
fn writes_tool_values_into_env_and_headers_only() {
    let tools = AgentSpec {
        tools: vec![
            github(),
            docs(),
            ToolSpec::Stdio {
                name: "on".into(),
                command: "uvx".into(),
                args: vec![],
                env: [
                    ("A".to_string(), "x${A_TOKEN}y${GITHUB_TOKEN}".to_string()),
                    ("Y".to_string(), "plain".to_string()),
                ]
                .into_iter()
                .collect(),
            },
        ],
        channels: vec![help()],
        ..base()
    };
    assert_eq!(
        Hermes.materializes(&tools),
        [
            "SLACK_BOT_TOKEN",
            "SLACK_APP_TOKEN",
            "GITHUB_TOKEN",
            "DOCS_TOKEN",
            "A_TOKEN"
        ]
    );
    let valued = with_vars(
        tools.clone(),
        &[
            ("GITHUB_TOKEN", "ghp_example0000"),
            ("A_TOKEN", "a-token-1234"),
        ],
    );
    let text = settings_of_agent(valued);
    assert_eq!(
        text,
        "mcp_servers:\n  github:\n    command: \"npx\"\n    args: [\"-y\", \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: \"ghp_example0000\"\n  docs:\n    url: \"https://docs.example.com/mcp\"\n    headers:\n      Authorization: \"Bearer ${DOCS_TOKEN}\"\n      X-Team: \"support\"\n  \"on\":\n    command: \"uvx\"\n    env:\n      A: \"xa-token-1234yghp_example0000\"\n      \"Y\": \"plain\"\n"
    );
    // `<tool>.*` leaves the server out, and its variables with it.
    let dropped = AgentSpec {
        rights: deny(&[Right::Mcp {
            tool: "docs".into(),
            name: "*".into(),
        }]),
        ..tools
    };
    assert_eq!(
        Hermes.materializes(&dropped),
        [
            "SLACK_BOT_TOKEN",
            "SLACK_APP_TOKEN",
            "GITHUB_TOKEN",
            "A_TOKEN"
        ]
    );
    assert!(!settings_of_agent(dropped).contains("docs"));
    let all_dropped = AgentSpec {
        tools: vec![docs()],
        rights: deny(&[Right::Mcp {
            tool: "docs".into(),
            name: "*".into(),
        }]),
        ..base()
    };
    assert_eq!(settings_of_agent(all_dropped), "");
}

#[test]
fn finds_the_profile_the_way_hermes_does() {
    let soul = |env: &[(&str, &str)]| {
        let soul = Hermes.render(&base(), &host(env)).unwrap().remove(0);
        (soul.id, soul.label)
    };
    assert_eq!(
        soul(&[]),
        (
            "file:/home/me/.hermes/profiles/support/SOUL.md".into(),
            "~/.hermes/profiles/support/SOUL.md".into()
        )
    );
    assert_eq!(soul(&[("HERMES_HOME", "  ")]), soul(&[]));
    assert_eq!(
        soul(&[("HERMES_HOME", " /srv/hermes/ ")]),
        (
            "file:/srv/hermes/profiles/support/SOUL.md".into(),
            "/srv/hermes/profiles/support/SOUL.md".into()
        )
    );
    assert_eq!(
        soul(&[("HERMES_HOME", "~/h")]).1,
        "~/h/profiles/support/SOUL.md"
    );
    assert_eq!(
        soul(&[("HERMES_HOME", "~")]).0,
        "file:/home/me/profiles/support/SOUL.md"
    );
}

#[test]
fn refuses_a_relative_home_or_a_profile_as_home() {
    let refused = |home: &str, env: &[(&str, &str)]| {
        let host = HostInfo {
            home: home.into(),
            ..host(env)
        };
        match Hermes.render(&base(), &host) {
            Err(Error::Diagnostic(d)) => *d,
            other => panic!("{other:?}"),
        }
    };
    let at = vec![PathSegment::from("agents"), PathSegment::from("support")];
    for relative in ["hermes", "./hermes", "~hermes"] {
        assert_eq!(
            refused("/home/me", &[("HERMES_HOME", relative)]),
            Diagnostic::error(
                "hermes/relative-home",
                "HERMES_HOME on this host isn't an absolute path"
            )
            .with_fix("set it to an absolute path")
            .with_agent("support")
            .with_path(at.clone())
        );
    }
    assert_eq!(
        refused("me", &[]).message,
        "HOME on this host isn't an absolute path"
    );
    assert_eq!(
        refused("/home/me", &[("HERMES_HOME", "~/.hermes/profiles/work")]),
        Diagnostic::error(
            "hermes/home-is-profile",
            "HERMES_HOME on this host points at a profile (~/.hermes/profiles/work)"
        )
        .with_fix("point it at Hermes's root (~/.hermes), or unset it")
        .with_agent("support")
        .with_path(at)
    );
    let elsewhere = refused("/home/me", &[("HERMES_HOME", "/opt/h/profiles/x/")]);
    assert_eq!(
        (elsewhere.message.as_str(), elsewhere.fix.as_deref()),
        (
            "HERMES_HOME on this host points at a profile (/opt/h/profiles/x)",
            Some("point it at Hermes's root (/opt/h), or unset it")
        )
    );
    // A profiles directory itself, or a name that only ends like one, is a root.
    for root in ["/opt/h/profiles", "/opt/my-profiles/x"] {
        assert!(
            Hermes
                .render(&base(), &host(&[("HERMES_HOME", root)]))
                .is_ok()
        );
    }
}

#[test]
fn reads_back_its_blocks_and_gives_your_lines_back() {
    let fs = MemoryFs::new();
    let env = format!("{P}/.env");
    let config = format!("{P}/config.yaml");
    fs.set(&env, "OPENROUTER_API_KEY=sk-or-example\n");
    fs.set(&config, "display:\n  compact: true\n");
    let agent = AgentSpec {
        workspace: Some("/home/me/agents/support".into()),
        channels: vec![help(), alerts()],
        ..base()
    };
    let resources = render(&with_vars(agent, &[]));
    for resource in &resources {
        Hermes.write(resource, &ctx(&fs)).unwrap();
        assert_eq!(
            Hermes.read(&resource.id, &ctx(&fs)).unwrap().as_deref(),
            Some(resource.content.as_str())
        );
    }
    assert_eq!(
        fs.read(&config).unwrap().unwrap(),
        "display:\n  compact: true\n\n# BEGIN escadre:settings\nterminal:\n  cwd: \"/home/me/agents/support\"\n# END escadre:settings\n"
    );
    for resource in resources.iter().rev() {
        Hermes.remove(&resource.id, &ctx(&fs)).unwrap();
        assert_eq!(Hermes.read(&resource.id, &ctx(&fs)).unwrap(), None);
    }
    let files = fs.files();
    assert_eq!(files[&env], "OPENROUTER_API_KEY=sk-or-example\n");
    assert_eq!(files[&config], "display:\n  compact: true\n");
    assert_eq!(files.len(), 2);

    // A block that was the whole file takes the file with it; nothing left to do writes nothing.
    let fs = MemoryFs::new();
    let settings = &resources[1];
    Hermes.write(settings, &ctx(&fs)).unwrap();
    Hermes.remove(&settings.id, &ctx(&fs)).unwrap();
    Hermes.remove(&settings.id, &ctx(&fs)).unwrap();
    fs.set(&env, "MINE=1\n");
    Hermes.remove(&resources[2].id, &ctx(&fs)).unwrap();
    assert_eq!(
        fs.ops(),
        [format!("write {config}"), format!("remove {config}")]
    );
    assert_eq!(
        Hermes.read("mem:/x", &ctx(&fs)),
        Err(Error::Message("hermes doesn't manage mem:/x".into()))
    );
}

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
fn prunes_skill_directories_up_to_the_profile_and_keeps_the_profile() {
    let fs = Prunes::default();
    for id in [
        format!("file:{P}/SOUL.md"),
        format!("file:{P}/escadre-skills/triage/SKILL.md"),
        format!("file:{P}/escadre-skills/triage/docs/escadre-skills/x.md"),
    ] {
        Hermes.remove(&id, &ctx(&fs)).unwrap();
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
            Some(P.into()),
            Some(format!("{P}/escadre-skills/triage/docs")),
        ]
    );
}

#[test]
fn tells_you_how_to_free_a_file_someone_else_wrote() {
    for resource in render(&example(&[])) {
        assert_eq!(
            Hermes.unmanaged_fix(&base(), &resource),
            Ok(Some(
                "remove it, or rename support so Escadre gets a profile of its own".to_string()
            ))
        );
    }
}

fn codes(agent: AgentSpec) -> Vec<(String, String, Option<String>, Vec<PathSegment>)> {
    Hermes
        .check(&agent)
        .into_iter()
        .map(|d| {
            assert_eq!(d.agent.as_deref(), Some(agent.name.as_str()));
            (d.code, d.message, d.fix, d.path)
        })
        .collect()
}

fn path(segments: &[&str]) -> Vec<PathSegment> {
    segments
        .iter()
        .map(|s| match s.parse::<usize>() {
            Ok(i) => PathSegment::Index(i),
            Err(_) => PathSegment::from(*s),
        })
        .collect()
}

#[test]
fn reports_its_checks_in_table_order() {
    let mcp = |tool: &str, name: &str| Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    };
    let agent = AgentSpec {
        name: "default".into(),
        model: Some("opus".into()),
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        tools: vec![
            ToolSpec::Stdio {
                name: "github".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "--token=${GITHUB_TOKEN}".into()],
                env: Default::default(),
            },
            ToolSpec::Http {
                name: "docs".into(),
                url: "https://docs.example.com/mcp?key=${DOCS_TOKEN}".into(),
                headers: Default::default(),
            },
        ],
        rights: Rights {
            allow: vec![mcp("github", "*")],
            ask: vec![Right::Builtin(BuiltinRight::WebFetch), mcp("docs", "*")],
            deny: vec![
                Right::Builtin(BuiltinRight::Shell),
                Right::Builtin(BuiltinRight::FilesWrite),
                Right::Builtin(BuiltinRight::WebSearch),
                mcp("github", "delete_repo"),
            ],
        },
        channels: vec![
            help(),
            alerts(),
            ChannelSpec::Slack {
                name: "sales".into(),
                token: "SALES_BOT_TOKEN".into(),
                app_token: "SALES_APP_TOKEN".into(),
                channel: None,
                users: vec!["U024BE7LH".into()],
                dm_only: false,
            },
        ],
        ..base()
    };
    let deny = path(&["agents", "default", "rights", "deny"]);
    assert_eq!(
        codes(agent),
        [
            (
                "hermes/no-budget".into(),
                "hermes has no spend limits Escadre can set, but budget is set".into(),
                Some("remove budget, or move default to a provider that supports it".into()),
                path(&["agents", "default", "budget"])
            ),
            (
                "hermes/cant-ask".into(),
                "hermes can't ask before web.fetch".into(),
                Some("move web.fetch to allow or deny".into()),
                path(&["agents", "default", "rights", "ask"])
            ),
            (
                "hermes/cant-ask".into(),
                "hermes can't ask before docs.*".into(),
                Some("move docs.* to allow or deny".into()),
                path(&["agents", "default", "rights", "ask"])
            ),
            (
                "hermes/file-toolset".into(),
                "hermes turns file reads and writes off together, but only files.write is denied"
                    .into(),
                Some("deny both files.read and files.write, or neither".into()),
                deny.clone()
            ),
            (
                "hermes/web-toolset".into(),
                "hermes turns web fetch and search off together, but only web.search is denied"
                    .into(),
                Some("deny both web.fetch and web.search, or neither".into()),
                deny.clone()
            ),
            (
                "hermes/cant-deny-tool".into(),
                "hermes can't turn off one tool of an MCP server (github.delete_repo)".into(),
                Some(
                    "deny github.* to drop the whole server, or move github.delete_repo out of deny"
                        .into()
                ),
                deny.clone()
            ),
            (
                "hermes/experimental".into(),
                "Escadre's hermes support for turning off toolsets is experimental".into(),
                Some(
                    "after apply, check that default still has the tools it needs, MCP tools included"
                        .into()
                ),
                deny
            ),
            (
                "hermes/variable".into(),
                "hermes would put ${GITHUB_TOKEN} on the command line of tools.github (args[1])"
                    .into(),
                Some("pass it through env instead, for example GITHUB_TOKEN: ${GITHUB_TOKEN}".into()),
                path(&["tools", "github", "args", "1"])
            ),
            (
                "hermes/variable".into(),
                "hermes would put ${DOCS_TOKEN} in the URL of tools.docs".into(),
                Some("move it to a header".into()),
                path(&["tools", "docs", "url"])
            ),
            (
                "hermes/model-format".into(),
                "hermes needs a model like anthropic/claude-opus-4.6, not \"opus\"".into(),
                Some("use provider/model".into()),
                path(&["agents", "default", "model"])
            ),
            (
                "hermes/reserved-name".into(),
                "hermes keeps \"default\" for its main profile".into(),
                Some("rename this agent".into()),
                path(&["agents", "default"])
            ),
            (
                "hermes/one-per-type".into(),
                "hermes can listen to one slack channel per agent, but default listens to help and sales"
                    .into(),
                Some("move sales to another agent".into()),
                path(&["agents", "default", "listens", "2"])
            ),
        ]
    );
}

#[test]
fn accepts_what_hermes_can_enforce() {
    let both_files = AgentSpec {
        model: Some("anthropic/claude-opus-4.6".into()),
        tools: vec![github(), docs()],
        rights: Rights {
            allow: vec![
                Right::Builtin(BuiltinRight::WebFetch),
                Right::Mcp {
                    tool: "github".into(),
                    name: "get_pull_request".into(),
                },
            ],
            ask: vec![],
            deny: vec![
                Right::Builtin(BuiltinRight::FilesRead),
                Right::Builtin(BuiltinRight::FilesWrite),
                Right::Mcp {
                    tool: "docs".into(),
                    name: "*".into(),
                },
            ],
        },
        channels: vec![help(), alerts()],
        ..base()
    };
    assert_eq!(
        codes(both_files)
            .into_iter()
            .map(|(code, ..)| code)
            .collect::<Vec<_>>(),
        ["hermes/experimental"]
    );
    assert_eq!(codes(example(&[])).len(), 1, "§4.5 only warns");
    for model in ["a/b", "a/b/c", "openrouter/anthropic/claude-opus-4.6"] {
        let agent = AgentSpec {
            model: Some(model.into()),
            ..base()
        };
        assert_eq!(codes(agent), [], "{model}");
    }
    for model in ["/opus", "anthropic/", "anthropic /opus", "a/b c"] {
        let agent = AgentSpec {
            model: Some(model.into()),
            ..base()
        };
        assert_eq!(codes(agent)[0].0, "hermes/model-format", "{model}");
    }
    // A server whose `<tool>.*` is denied isn't written, so its variables go nowhere.
    let dropped = AgentSpec {
        tools: vec![ToolSpec::Http {
            name: "docs".into(),
            url: "https://docs.example.com/${DOCS_TOKEN}".into(),
            headers: Default::default(),
        }],
        rights: deny(&[Right::Mcp {
            tool: "docs".into(),
            name: "*".into(),
        }]),
        ..base()
    };
    assert_eq!(codes(dropped), []);
    let command = AgentSpec {
        tools: vec![ToolSpec::Stdio {
            name: "x".into(),
            command: "${BIN}/run".into(),
            args: vec![],
            env: Default::default(),
        }],
        ..base()
    };
    assert_eq!(
        codes(command)[0].1,
        "hermes would put ${BIN} on the command line of tools.x (command)"
    );
}

#[test]
fn passes_the_conformance_suite() {
    let everything = AgentSpec {
        model: Some("anthropic/claude-opus-4.6".into()),
        workspace: Some("/home/test/agents/support".into()),
        skills: vec![triage()],
        tools: vec![github(), docs()],
        rights: deny(&[
            Right::Builtin(BuiltinRight::Shell),
            Right::Builtin(BuiltinRight::WebFetch),
            Right::Builtin(BuiltinRight::WebSearch),
        ]),
        channels: vec![help(), alerts()],
        ..base()
    };
    let elsewhere = HostInfo {
        home: "/Users/me".into(),
        env: BTreeMap::from([("HERMES_HOME".to_string(), "~/hermes".to_string())]),
    };
    conformance(
        &Hermes,
        &[
            Case::new("bare agent", base()),
            Case::new("the spec example", example(&[])),
            Case::new("listening to slack and telegram", everything.clone()),
            Case::new("on another host", everything).on(elsewhere),
            // DECISIONS 87: text no rule makes a secret is listed back as text.
            Case::new(
                "a tool with a short literal env value",
                AgentSpec {
                    tools: vec![ToolSpec::Stdio {
                        name: "logs".into(),
                        command: "npx".into(),
                        args: vec![],
                        env: [("LOG_LEVEL".to_string(), "info".to_string())]
                            .into_iter()
                            .collect(),
                    }],
                    ..base()
                },
            ),
        ],
    );
}

fn without_users(mut channel: ChannelSpec) -> ChannelSpec {
    match &mut channel {
        ChannelSpec::Slack { users, .. } | ChannelSpec::Telegram { users, .. } => users.clear(),
    }
    channel
}

#[test]
fn never_writes_an_allow_everyone_setting() {
    // Even a channel without `users` (which the core refuses) gets an empty allowlist, never
    // Hermes's allow-everyone flag, and no chat setting is ever written.
    let channel_sets = [
        vec![help(), alerts()],
        vec![without_users(help()), without_users(alerts())],
    ];
    for channels in channel_sets {
        let agent = with_vars(
            AgentSpec {
                channels,
                ..example(&[])
            },
            &VALUES,
        );
        for resource in render(&agent) {
            assert!(!resource.content.contains("ALLOW_ALL"), "{}", resource.id);
            assert!(
                !resource.content.contains("allowed_chats"),
                "{}",
                resource.id
            );
        }
    }
    let open = AgentSpec {
        channels: vec![without_users(help())],
        ..base()
    };
    assert!(render(&open)[2].content.ends_with("SLACK_ALLOWED_USERS=\n"));
}

/// `support` with a persona, settings, two skill files and two channels.
fn everything() -> AgentSpec {
    let agent = AgentSpec {
        skills: vec![triage()],
        channels: vec![help(), alerts()],
        ..example(&[])
    };
    with_vars(agent, &[])
}

#[test]
fn owns_only_the_ids_it_renders() {
    let profiles = [
        (host(&[]), P),
        (host(&[("HERMES_HOME", "/")]), "/profiles/support"),
        (
            host(&[("HERMES_HOME", "~/h")]),
            "/home/me/h/profiles/support",
        ),
        // A `#` in the root only reaches what precedes the profile, never Escadre's blocks.
        (
            host(&[("HERMES_HOME", "/srv/h#escadre:channels.x")]),
            "/srv/h#escadre:channels.x/profiles/support",
        ),
        // A home in a `profiles` directory, whose `.hermes` only looks like a profile.
        (
            HostInfo {
                home: "/srv/profiles".into(),
                ..host(&[])
            },
            "/srv/profiles/.hermes/profiles/support",
        ),
    ];
    for (host, dir) in &profiles {
        let fs = MemoryFs::new();
        for resource in Hermes.render(&everything(), host).unwrap() {
            assert!(Hermes.owns(&resource.id), "{}", resource.id);
            Hermes.write(&resource, &ctx(&fs)).unwrap();
        }
        let files: Vec<String> = fs.files().into_keys().collect();
        assert_eq!(files.len(), 5, "{files:?}");
        assert!(
            files.iter().all(|f| f.starts_with(&format!("{dir}/"))),
            "{files:?}"
        );
    }
    for id in [
        format!("file:{P}/escadre-skills/triage/docs/escadre-skills/x.md"),
        "file:/srv/escadre-skills/h/profiles/support/escadre-skills/triage/SKILL.md".into(),
        "file:/home/me/.hermes/profiles/code-review-2/.env#escadre:channels.alerts-2".into(),
    ] {
        assert!(Hermes.owns(&id), "{id}");
    }
    let refused: Vec<String> = [
        "mem:/x",
        "/home/me/.hermes/profiles/support/SOUL.md",
        "file:home/me/.hermes/profiles/support/SOUL.md",
        "file:/etc/hosts",
        // The default profile, and what isn't a profile Escadre writes.
        "file:/home/me/.hermes/SOUL.md",
        "file:/home/me/.hermes/config.yaml#escadre:settings",
        "file:/home/me/.hermes/.env#escadre:channels.help",
        "file:/home/me/.hermes/profiles/SOUL.md",
        "file:/home/me/.hermes/profiles//SOUL.md",
        "file:/home/me/.hermes/profiles/default/SOUL.md",
        "file:/home/me/.hermes/profiles/Support/SOUL.md",
        "file:/home/me/.hermes/profiles/support/../work/SOUL.md",
        "file://profiles/support/SOUL.md",
        // A profile as Hermes's root, as `render` refuses it: by its text, so with a `..` or
        // nested deeper it would pass.
        "file:/home/me/.hermes/profiles/work/profiles/support/SOUL.md",
        "file:/home/me/.hermes/profiles/work/profiles/support/config.yaml#escadre:settings",
    ]
    .into_iter()
    .map(String::from)
    .chain(
        [
            // Hermes's own files in the profile, and the files Escadre only has blocks in.
            "",
            "/",
            "/auth.json",
            "/memories/MEMORY.md",
            "/skills/triage/SKILL.md",
            "/pairing/slack.json",
            "/config.yaml",
            "/.env",
            "/SOUL.md/x",
            // Blocks Escadre never writes.
            "/config.yaml#escadre:other",
            "/config.yaml#escadre:channels.help",
            "/.env#escadre:settings",
            "/.env#escadre:channels.",
            "/.env#escadre:channels.Help",
            "/.env#escadre:channels.a.b",
            "/.env#escadre:channels.help/x",
            "/SOUL.md#escadre:settings",
            // Skill paths render never writes, or that would leave the skill.
            "/escadre-skills/triage",
            "/escadre-skills/triage/",
            "/escadre-skills/SKILL.md",
            "/escadre-skills/triage//SKILL.md",
            "/escadre-skills/triage/../../auth.json",
            "/escadre-skills/../SOUL.md",
            "/escadre-skills/./SKILL.md",
            "/escadre-skills/tri#age/SKILL.md",
            "/escadre-skills/triage/a#escadre:settings",
        ]
        .map(|rest| format!("file:{P}{rest}")),
    )
    .collect();
    // Refused ids never reach the file system.
    let fs = MemoryFs::new();
    fs.set(&format!("{P}/auth.json"), "{}");
    fs.set(&format!("{P}/.env"), "OPENROUTER_API_KEY=sk-or-example\n");
    fs.set("/home/me/.hermes/SOUL.md", "Mine.\n");
    for id in refused {
        let resource = Resource {
            id: id.clone(),
            label: "x".into(),
            content: "x\n".into(),
            channel: None,
            uploads: Vec::new(),
        };
        assert!(!Hermes.owns(&id), "{id}");
        assert_eq!(
            Hermes.read(&id, &ctx(&fs)),
            Err(Error::Message(format!("hermes doesn't manage {id}"))),
            "{id}"
        );
        assert!(Hermes.write(&resource, &ctx(&fs)).is_err(), "{id}");
        assert!(Hermes.remove(&id, &ctx(&fs)).is_err(), "{id}");
    }
    assert!(fs.ops().is_empty());
}

type Row = (String, String, Option<String>, Vec<PathSegment>);

/// Agents whose skill files would have a `#` in their path, each with its `check` rows.
fn hashed() -> Vec<(AgentSpec, Vec<Row>)> {
    let row = |file: &str, index: &str| {
        (
            "hermes/skill-hash".to_string(),
            format!("hermes can't use a skill path that contains #: {file}"),
            Some("rename it without #".to_string()),
            path(&["agents", "support", "skills", index]),
        )
    };
    let file = |path: &str| SkillFile {
        path: path.into(),
        content: "x\n".into(),
    };
    vec![
        // A skill folder, every file of it, reported once.
        (
            AgentSpec {
                skills: vec![
                    triage(),
                    SkillSpec {
                        name: "triage#2".into(),
                        ..triage()
                    },
                ],
                ..base()
            },
            vec![row("triage#2/SKILL.md", "1")],
        ),
        // A file whose id would read as the settings block of a file `escadre-skills/triage/a`.
        (
            AgentSpec {
                skills: vec![SkillSpec {
                    name: "triage".into(),
                    files: vec![file("SKILL.md"), file("a#escadre:settings"), file("b#c")],
                }],
                ..base()
            },
            vec![row("triage/a#escadre:settings", "0")],
        ),
    ]
}

#[test]
fn refuses_a_hash_in_skill_paths() {
    for (agent, rows) in hashed() {
        assert_eq!(codes(agent.clone()), rows);
        let refused = Hermes.check(&agent).remove(0);
        assert_eq!(Hermes.render(&agent, &host(&[])), Err(Error::from(refused)));
    }
}

#[test]
fn refuses_two_tool_variables_with_one_value() {
    let fs = MemoryFs::new();
    let shared = |agent: &AgentSpec| -> Vec<Diagnostic> {
        Hermes
            .inspect(agent, &ctx(&fs))
            .unwrap()
            .into_iter()
            .filter(|d| d.code == "hermes/shared-value")
            .collect()
    };
    let tools = AgentSpec {
        tools: vec![github(), docs()],
        channels: vec![help()],
        ..base()
    };
    let same = [
        ("SLACK_BOT_TOKEN", "xoxb-1-example"),
        ("SLACK_APP_TOKEN", "xapp-1-example"),
        ("GITHUB_TOKEN", "ghp_example0000"),
        ("DOCS_TOKEN", "ghp_example0000"),
    ];
    let refused = shared(&with_vars(tools.clone(), &same));
    assert_eq!(
        refused,
        [Diagnostic::error(
            "hermes/shared-value",
            "support's tools use one value twice (GITHUB_TOKEN and DOCS_TOKEN have the same value)"
        )
        .with_fix("give each variable its own value, or use one variable for both")
        .with_agent("support")
        .with_path(vec!["agents".into(), "support".into()])]
    );
    assert!(!format!("{refused:?}").contains("ghp_example0000"));
    // Why: masked back, the block names one variable for both, so it never matches what state hashes.
    let block = |agent: &AgentSpec| {
        content(
            &render(agent),
            "~/.hermes/profiles/support/config.yaml (settings)",
        )
        .to_string()
    };
    let valued = with_vars(tools.clone(), &same);
    assert_ne!(
        mask(&block(&valued), &values_of(&valued.vars)),
        block(&with_vars(tools.clone(), &[]))
    );

    // Two variables of one tool, too.
    let one_tool = AgentSpec {
        tools: vec![ToolSpec::Stdio {
            name: "on".into(),
            command: "uvx".into(),
            args: vec![],
            env: [
                ("A".to_string(), "${A_TOKEN}".to_string()),
                ("B".to_string(), "x${A_TOKEN}${B_TOKEN}".to_string()),
            ]
            .into_iter()
            .collect(),
        }],
        ..base()
    };
    let one_value = [("A_TOKEN", "a-token-1234"), ("B_TOKEN", "a-token-1234")];
    assert_eq!(
        shared(&with_vars(one_tool, &one_value))
            .iter()
            .map(|d| d.message.as_str())
            .collect::<Vec<_>>(),
        ["support's tools use one value twice (A_TOKEN and B_TOKEN have the same value)"]
    );

    // DECISIONS 114 (a): a name that looks like a secret hides both names.
    let embedded = "X_ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    for hidden in ["X_AKIAIOSFODNN7EXAMPLE", embedded] {
        let hiding = AgentSpec {
            tools: vec![ToolSpec::Stdio {
                name: "on".into(),
                command: "uvx".into(),
                args: vec![],
                env: [
                    ("A".to_string(), format!("${{{hidden}}}")),
                    ("B".to_string(), "${B_TOKEN}".to_string()),
                ]
                .into_iter()
                .collect(),
            }],
            ..base()
        };
        let refused = shared(&with_vars(
            hiding,
            &[(hidden, "a-token-1234"), ("B_TOKEN", "a-token-1234")],
        ));
        assert_eq!(
            refused
                .iter()
                .map(|d| d.message.as_str())
                .collect::<Vec<_>>(),
            [
                "support's tools use one value twice (two of their variables have the same value) (it looks like it holds a secret, so it isn't shown)"
            ]
        );
        let text = format!("{refused:?}");
        assert!(
            !text.contains("AKIAIOSFODNN7EXAMPLE") && !text.contains("ghp_abc"),
            "{text}"
        );
    }

    // Distinct values, a value not resolved, a server left out, and a channel's token (in its own
    // block of `.env`) all pass.
    let distinct = [
        ("GITHUB_TOKEN", "ghp_example0000"),
        ("DOCS_TOKEN", "docs-token-0000"),
    ];
    let dropped = AgentSpec {
        rights: deny(&[Right::Mcp {
            tool: "docs".into(),
            name: "*".into(),
        }]),
        ..tools.clone()
    };
    let channel_too = [
        ("SLACK_BOT_TOKEN", "ghp_example0000"),
        ("GITHUB_TOKEN", "ghp_example0000"),
        ("DOCS_TOKEN", "docs-token-0000"),
    ];
    for agent in [
        with_vars(tools.clone(), &distinct),
        with_vars(tools.clone(), &same[2..3]),
        with_vars(dropped, &same),
        with_vars(tools, &channel_too),
    ] {
        assert_eq!(shared(&agent), []);
    }
}

/// A `${NAME}` of a variable it materializes, left in a value render, would read as written by
/// hand when the core compares the host's copy, so that resource could never match.
#[test]
fn never_writes_a_placeholder_of_a_name_it_materializes() {
    let on = ToolSpec::Stdio {
        name: "on".into(),
        command: "uvx".into(),
        args: vec!["--verbose".into()],
        env: [
            ("A".to_string(), "x${A_TOKEN}y${GITHUB_TOKEN}".to_string()),
            ("B".to_string(), "${A_TOKEN}${A_TOKEN}".to_string()),
        ]
        .into_iter()
        .collect(),
    };
    let all = with_vars(
        AgentSpec {
            workspace: Some("/home/me/agents/support".into()),
            tools: vec![github(), docs(), on],
            ..everything()
        },
        &[],
    );
    let elsewhere = host(&[("HERMES_HOME", "~/hermes")]);
    for (agent, host) in [
        (base(), host(&[])),
        (example(&[]), host(&[])),
        (all.clone(), host(&[])),
        (all, elsewhere),
    ] {
        let names = Hermes.materializes(&agent);
        let mut valued = agent.clone();
        valued.vars = names
            .iter()
            .enumerate()
            .map(|(i, name)| (name.clone(), Secret::new(format!("fake-value-{i}"))))
            .collect();
        let values = values_of(&valued.vars);
        let written = Hermes.render(&valued, &host).unwrap();
        let hashed = Hermes.render(&with_vars(agent, &[]), &host).unwrap();
        assert_eq!(written.len(), hashed.len());
        for (resource, placeholder) in written.iter().zip(&hashed) {
            for name in &names {
                assert!(
                    !resource.content.contains(&format!("${{{name}}}")),
                    "{} holds ${{{name}}}",
                    resource.id
                );
            }
            assert_eq!(
                mask(&resource.content, &values),
                placeholder.content,
                "{}",
                resource.id
            );
        }
        for value in values.values() {
            assert!(written.iter().any(|r| r.content.contains(value.as_str())));
        }
    }
    // The one place a variable it materializes could stay a placeholder, the command line next to
    // `env`, is a check error, so such an agent is never rendered.
    let ToolSpec::Stdio { env, .. } = github() else {
        unreachable!("github is a stdio tool")
    };
    let both = AgentSpec {
        tools: vec![ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec!["--token=${GITHUB_TOKEN}".into()],
            env,
        }],
        ..base()
    };
    assert_eq!(Hermes.materializes(&both), ["GITHUB_TOKEN"]);
    assert_eq!(codes(both)[0].0, "hermes/variable");
}

#[test]
fn writes_only_what_the_spec_lists_in_the_profile() {
    let all = with_vars(
        AgentSpec {
            workspace: Some("/home/me/agents/support".into()),
            tools: vec![github(), docs()],
            rights: deny(&[
                Right::Builtin(BuiltinRight::Shell),
                Right::Builtin(BuiltinRight::WebFetch),
                Right::Builtin(BuiltinRight::WebSearch),
            ]),
            ..everything()
        },
        &VALUES,
    );
    let fs = MemoryFs::new();
    for resource in render(&all) {
        Hermes.write(&resource, &ctx(&fs)).unwrap();
    }
    let files = fs.files();
    let in_profile: Vec<&str> = files
        .keys()
        .map(|f| f.strip_prefix(&format!("{P}/")).unwrap())
        .collect();
    assert_eq!(
        in_profile,
        [
            ".env",
            "SOUL.md",
            "config.yaml",
            "escadre-skills/triage/SKILL.md",
            "escadre-skills/triage/scripts/run.sh"
        ]
    );
    for (path, text) in &files {
        assert_eq!(fs.mode(path), Some(Mode::Private), "{path}");
        for never in [
            "GATEWAY_ALLOW_ALL_USERS",
            "platforms",
            "_config_version",
            "security",
            "secrets",
            "AGENTS.md",
            "HOME_CHANNEL",
        ] {
            assert!(!text.contains(never), "{path} holds {never}");
        }
    }
    let top: Vec<&str> = files[&format!("{P}/config.yaml")]
        .lines()
        .filter(|line| !line.starts_with([' ', '#']))
        .collect();
    assert_eq!(
        top,
        [
            "model:",
            "terminal:",
            "skills:",
            "platform_toolsets:",
            "mcp_servers:"
        ]
    );
    let keys: Vec<&str> = files[&format!("{P}/.env")]
        .lines()
        .filter(|line| !line.starts_with('#') && !line.is_empty())
        .filter_map(|line| line.split_once('=').map(|(key, _)| key))
        .collect();
    assert_eq!(
        keys,
        [
            "SLACK_BOT_TOKEN",
            "SLACK_APP_TOKEN",
            "SLACK_ALLOWED_USERS",
            "TELEGRAM_BOT_TOKEN",
            "TELEGRAM_ALLOWED_USERS"
        ]
    );
}

#[test]
fn reads_the_hermes_home_without_dots_or_doubled_slashes() {
    let refused = |written: &str| match Hermes.render(&base(), &host(&[("HERMES_HOME", written)])) {
        Err(Error::Diagnostic(d)) => (d.code.clone(), d.message.clone(), d.fix.clone()),
        other => panic!("{written}: {other:?}"),
    };
    for written in [
        "/home/me/.hermes/profiles/work/.",
        "/home/me/.hermes//profiles/work",
        "~/.hermes/profiles/./work/./",
        "/home/me/./.hermes/profiles//work",
    ] {
        assert_eq!(
            refused(written),
            (
                "hermes/home-is-profile".to_string(),
                "HERMES_HOME on this host points at a profile (~/.hermes/profiles/work)"
                    .to_string(),
                Some("point it at Hermes's root (~/.hermes), or unset it".to_string())
            ),
            "{written}"
        );
    }
    // Any other root is written the way Hermes reads it.
    let soul = |written: &str| {
        let soul = Hermes
            .render(&base(), &host(&[("HERMES_HOME", written)]))
            .unwrap()
            .remove(0);
        (soul.id, soul.label)
    };
    assert_eq!(
        soul("/srv//hermes/./"),
        (
            "file:/srv/hermes/profiles/support/SOUL.md".into(),
            "/srv/hermes/profiles/support/SOUL.md".into()
        )
    );
    // `..` stays as written: only the file system can resolve it.
    assert_eq!(
        soul("/srv/x/../hermes").0,
        "file:/srv/x/../hermes/profiles/support/SOUL.md"
    );
}
