//! `inspect` (M5 spec §8.3): one fixture per row, read only through `ctx.fs`.

mod common;

use std::collections::BTreeMap;

use common::*;
use escadre_hermes::Hermes;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, Error, FileSystem, PathSegment, Provider, ProviderContext,
    Result, Rights, Severity,
};

const R: &str = "/home/me/.hermes";
const BY_HAND: &str = include_str!("fixtures/by-hand.env");
const STRIPPED: &str = include_str!("fixtures/stripped-config.yaml");
const MULTIPLEXED: &str = include_str!("fixtures/multiplexed-root.yaml");
const CONFLICTING: &str = include_str!("fixtures/conflicting.env");
const OTHER_BOTS: &str = include_str!("fixtures/other-bots.env");
const SAME_BOT: &str = include_str!("fixtures/same-bot.env");

/// The user's line of the spec examples.
const KEY_LINE: &str = "OPENROUTER_API_KEY=sk-or-example\n";

/// `inspect` on `fs`, with `env` as the host's environment and `present` as its `env_present`.
/// Every diagnostic names `support` at `["agents", "support"]`.
fn inspect_on(
    agent: &AgentSpec,
    fs: &dyn FileSystem,
    env: &[(&str, &str)],
    present: &[&str],
) -> Vec<Diagnostic> {
    let ctx = ProviderContext {
        fs,
        home: "/home/me".into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        env_present: present.iter().map(|n| n.to_string()).collect(),
    };
    let found = Hermes.inspect(agent, &ctx).unwrap();
    for d in &found {
        assert_eq!(d.agent.as_deref(), Some(agent.name.as_str()), "{d:?}");
        assert_eq!(
            d.path,
            [
                PathSegment::from("agents"),
                PathSegment::from(agent.name.as_str())
            ]
        );
    }
    found
}

fn inspect(agent: &AgentSpec, fs: &dyn FileSystem) -> Vec<Diagnostic> {
    inspect_on(agent, fs, &[], &[])
}

type Row = (Severity, String, String, Option<String>);

fn rows(found: &[Diagnostic]) -> Vec<Row> {
    found
        .iter()
        .map(|d| (d.severity, d.code.clone(), d.message.clone(), d.fix.clone()))
        .collect()
}

/// The rows with `code`.
fn only(found: &[Diagnostic], code: &str) -> Vec<Row> {
    rows(found).into_iter().filter(|r| r.1 == code).collect()
}

fn error(code: &str, message: &str, fix: &str) -> Row {
    (
        Severity::Error,
        code.into(),
        message.into(),
        Some(fix.into()),
    )
}

fn warning(code: &str, message: &str, fix: &str) -> Row {
    (
        Severity::Warning,
        code.into(),
        message.into(),
        Some(fix.into()),
    )
}

/// A profile that exists, holding `env` as its `.env`.
fn profile_with(env: &str) -> MemoryFs {
    let fs = MemoryFs::new();
    fs.set(&format!("{P}/.env"), env);
    fs
}

fn sharing() -> Row {
    warning(
        "hermes/experimental",
        "hermes support for sharing config.yaml with Hermes is experimental",
        "after apply, check that hermes -p support starts and that escadre drift stays clean",
    )
}

fn plaintext(names: &str) -> Row {
    warning(
        "hermes/plaintext-secrets",
        &format!("profile support stores secrets in plaintext: {names}"),
        "keep ~/.hermes/profiles/support readable only by you (Escadre writes its files there with mode 600)",
    )
}

/// The §4.5 agent without its deny, so only the bots matter.
fn allowing(values: &[(&str, &str)]) -> AgentSpec {
    AgentSpec {
        rights: Rights::default(),
        ..example(values)
    }
}

#[test]
fn declares_the_variables_it_looks_for() {
    assert_eq!(
        Hermes.env_presence(),
        [
            "HERMES_EPHEMERAL_SYSTEM_PROMPT",
            "GATEWAY_ALLOW_ALL_USERS",
            "SLACK_BOT_TOKEN",
            "SLACK_APP_TOKEN",
            "SLACK_ALLOWED_USERS",
            "TELEGRAM_BOT_TOKEN",
            "TELEGRAM_ALLOWED_USERS",
            "ANTHROPIC_API_KEY",
            "OPENROUTER_API_KEY",
            "OPENAI_API_KEY",
            "GEMINI_API_KEY",
            "GOOGLE_API_KEY",
            "NOUS_API_KEY",
        ]
    );
}

#[test]
fn warns_only_about_sharing_config_yaml_and_plaintext_in_the_spec_example() {
    let fs = profile_with(KEY_LINE);
    let agent = example(&VALUES);
    let expected = plaintext("SLACK_BOT_TOKEN, SLACK_APP_TOKEN, GITHUB_TOKEN, OPENROUTER_API_KEY");
    assert_eq!(rows(&inspect(&agent, &fs)), [sharing(), expected.clone()]);
    // Once the block exists, sharing the file isn't new anymore.
    for resource in Hermes.render(&agent, &host(&[])).unwrap() {
        Hermes.write(&resource, &ctx(&fs)).unwrap();
    }
    assert_eq!(rows(&inspect(&agent, &fs)), [expected]);
}

#[test]
fn warns_about_a_profile_escadre_creates_itself() {
    assert_eq!(
        rows(&inspect(&base(), &MemoryFs::new())),
        [
            warning(
                "hermes/experimental",
                "hermes support for profiles created without hermes profile create is experimental",
                "after apply, run hermes -p support once to check that it starts",
            ),
            sharing(),
            warning(
                "hermes/no-credentials",
                "profile support has no model API key or sign-in yet",
                "add your API key to ~/.hermes/profiles/support/.env, outside Escadre's block",
            ),
        ]
    );
    // Under `HERMES_HOME`, and nothing at all when `render` refuses the home.
    let fs = MemoryFs::new();
    let found = inspect_on(&base(), &fs, &[("HERMES_HOME", "/srv/hermes")], &[]);
    assert_eq!(
        found[2].fix.as_deref(),
        Some("add your API key to /srv/hermes/profiles/support/.env, outside Escadre's block")
    );
    for home in ["hermes", "~/.hermes/profiles/work"] {
        assert_eq!(inspect_on(&base(), &fs, &[("HERMES_HOME", home)], &[]), []);
    }
}

#[test]
fn refuses_settings_hermes_wrote_outside_the_block() {
    // Hermes rewrote config.yaml and dropped the block's markers.
    let fs = profile_with(KEY_LINE);
    fs.set(&format!("{P}/config.yaml"), STRIPPED);
    let agent = AgentSpec {
        workspace: Some("/home/me/agents/support".into()),
        ..example(&VALUES)
    };
    let conflict = |key: &str, from: &str| {
        error(
            "hermes/config-conflict",
            &format!(
                "~/.hermes/profiles/support/config.yaml already sets {key} outside Escadre's block"
            ),
            &format!("remove it there, or leave {from} out of escadre.yaml"),
        )
    };
    let found = inspect(&agent, &fs);
    assert_eq!(
        rows(&found)[..5],
        [
            sharing(),
            conflict("model", "model"),
            conflict("skills", "skills"),
            conflict("platform_toolsets", "rights.deny"),
            conflict("mcp_servers", "tools"),
        ]
    );
    assert_eq!(
        only(&found, "hermes/config-conflict").len(),
        4,
        "terminal is indented"
    );
    // With the block in place, its own keys are no conflict; a top-level line of yours is.
    let fs = profile_with(KEY_LINE);
    let config = format!("{P}/config.yaml");
    fs.set(&config, "terminal:\n  backend: \"docker\"\n");
    for resource in Hermes.render(&agent, &host(&[])).unwrap() {
        Hermes.write(&resource, &ctx(&fs)).unwrap();
    }
    assert_eq!(
        rows(&inspect(&agent, &fs))[0],
        conflict("terminal", "workspace")
    );
    let yours = fs.files()[&config].replace("terminal:\n  backend", "display:\n  backend");
    fs.set(&config, &yours);
    assert_eq!(only(&inspect(&agent, &fs), "hermes/config-conflict"), []);
    assert_eq!(only(&inspect(&agent, &fs), "hermes/experimental"), []);
}

#[test]
fn refuses_a_gateway_that_serves_several_profiles() {
    let multiplexed = error(
        "hermes/multiplexed",
        "~/.hermes/config.yaml routes profiles through one gateway, so support's bot could be served twice",
        "remove multiplex_profiles and profile_routes from ~/.hermes/config.yaml",
    );
    let fs = profile_with(KEY_LINE);
    for (root, found) in [
        (MULTIPLEXED, 1),
        ("profile_routes:\n  - support\n", 1),
        ("\"multiplex_profiles\": true\n", 1),
        (
            "display:\n  multiplex_profiles: true\n# profile_routes: []\n",
            0,
        ),
    ] {
        fs.set(&format!("{R}/config.yaml"), root);
        let rows = only(&inspect(&example(&VALUES), &fs), "hermes/multiplexed");
        assert_eq!(rows, vec![multiplexed.clone(); found], "{root:?}");
    }
    fs.set(&format!("{R}/config.yaml"), MULTIPLEXED);
    assert_eq!(only(&inspect(&base(), &fs), "hermes/multiplexed"), []);
}

#[test]
fn refuses_your_lines_for_the_keys_escadre_controls() {
    let fs = profile_with(CONFLICTING);
    let conflict = |key: &str| {
        error(
            "hermes/env-conflict",
            &format!("~/.hermes/profiles/support/.env already sets {key} outside Escadre's block"),
            "remove that line",
        )
    };
    assert_eq!(
        only(&inspect(&example(&VALUES), &fs), "hermes/env-conflict"),
        [
            conflict("SLACK_ALLOWED_USERS"),
            conflict("GATEWAY_ALLOW_ALL_USERS"),
            conflict("SLACK_BOT_TOKEN"),
        ]
    );
    let telegram = AgentSpec {
        channels: vec![alerts()],
        ..base()
    };
    let fs = profile_with("TELEGRAM_ALLOWED_USERS=1\nSLACK_ALLOWED_USERS=U1\n");
    assert_eq!(
        only(&inspect(&telegram, &fs), "hermes/env-conflict"),
        [conflict("TELEGRAM_ALLOWED_USERS")]
    );
    // Without channels, Escadre controls none of them.
    assert_eq!(
        only(
            &inspect(&base(), &profile_with(CONFLICTING)),
            "hermes/env-conflict"
        ),
        []
    );
}

#[test]
fn refuses_bots_escadre_doesnt_know_about() {
    let fs = profile_with(OTHER_BOTS);
    let connects = |severity: Severity, what: &str, fix: &str| {
        (
            severity,
            "hermes/user-channel".to_string(),
            format!(
                "~/.hermes/profiles/support/.env also connects {what}, which isn't in escadre.yaml"
            ),
            Some(fix.to_string()),
        )
    };
    let declare = "remove it, or declare that channel in escadre.yaml";
    let every = "remove it, so every channel support answers is in escadre.yaml";
    // §4.5 denies shell: a bot of another platform would keep its terminal.
    assert_eq!(
        only(&inspect(&example(&VALUES), &fs), "hermes/user-channel"),
        [
            connects(Severity::Error, "telegram (TELEGRAM_BOT_TOKEN)", declare),
            connects(Severity::Error, "discord (DISCORD_BOT_TOKEN)", every),
            connects(Severity::Error, "whatsapp (WHATSAPP_ENABLED)", every),
        ]
    );
    assert_eq!(
        only(&inspect(&allowing(&VALUES), &fs), "hermes/user-channel"),
        [
            connects(Severity::Error, "telegram (TELEGRAM_BOT_TOKEN)", declare),
            connects(Severity::Warning, "discord (DISCORD_BOT_TOKEN)", every),
            connects(Severity::Warning, "whatsapp (WHATSAPP_ENABLED)", every),
        ]
    );
    let fs =
        profile_with("SLACK_APP_TOKEN=xapp-mine\nSLACK_BOT_TOKEN=xoxb-mine\nTELEGRAM_BOT_TOKEN=\n");
    assert_eq!(
        only(&inspect(&base(), &fs), "hermes/user-channel"),
        [connects(
            Severity::Error,
            "slack (SLACK_BOT_TOKEN, SLACK_APP_TOKEN)",
            declare
        )]
    );
    for off in ["false", "0", "No", "OFF", ""] {
        let fs = profile_with(&format!("WHATSAPP_ENABLED={off}\n"));
        assert_eq!(
            only(&inspect(&base(), &fs), "hermes/user-channel"),
            [],
            "{off}"
        );
    }
    let fs = profile_with("WHATSAPP_ENABLED=yes\n");
    assert_eq!(only(&inspect(&base(), &fs), "hermes/user-channel").len(), 1);
}

#[test]
fn refuses_paired_users() {
    let paired = error(
        "hermes/pairing",
        "profile support has paired users, who may get answers without being in users",
        "delete ~/.hermes/profiles/support/pairing (or platforms/pairing), or list those people in users",
    );
    for stores in [
        &["pairing"][..],
        &["platforms/pairing"],
        &["pairing", "platforms/pairing"],
    ] {
        let fs = profile_with(KEY_LINE);
        for store in stores {
            fs.set_dir(&format!("{P}/{store}"));
        }
        assert_eq!(
            only(&inspect(&example(&VALUES), &fs), "hermes/pairing"),
            std::slice::from_ref(&paired)
        );
        assert_eq!(only(&inspect(&base(), &fs), "hermes/pairing"), []);
    }
}

#[test]
fn refuses_a_bot_another_profile_uses() {
    // The agent's own profile is `hermes/env-conflict`'s business, not compared here.
    let fs = profile_with("SLACK_BOT_TOKEN=xoxb-1-example\n");
    fs.set(
        &format!("{R}/.env"),
        "SLACK_APP_TOKEN=xapp-1-example  # the old setup\n",
    );
    fs.set(&format!("{R}/profiles/old-support/.env"), SAME_BOT);
    // Escadre's own block in another profile, a file, a profile without `.env`: not compared.
    fs.set(
        &format!("{R}/profiles/billing/.env"),
        "# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-1-example\n# END escadre:channels.help\n",
    );
    fs.set(
        &format!("{R}/profiles/notes.txt"),
        "SLACK_BOT_TOKEN=xoxb-1-example\n",
    );
    fs.set_dir(&format!("{R}/profiles/empty"));
    fs.set(
        &format!("{R}/profiles/other/.env"),
        "SLACK_BOT_TOKEN=xoxb-other-0000\n",
    );
    let in_use = |file: &str| {
        error(
            "hermes/token-in-use",
            &format!("{file} uses the same bot as channels.help"),
            "remove it there, so only support answers on that bot",
        )
    };
    assert_eq!(
        only(&inspect(&example(&VALUES), &fs), "hermes/token-in-use"),
        [
            in_use("~/.hermes/.env"),
            in_use("~/.hermes/profiles/old-support/.env"),
        ]
    );
    // Values that aren't resolved are never compared.
    assert_eq!(
        only(&inspect(&example(&[]), &fs), "hermes/token-in-use"),
        []
    );
    // Only bot tokens count, never `users`.
    let alerts_only = with_vars(
        AgentSpec {
            channels: vec![alerts()],
            ..base()
        },
        &[("ALERTS_BOT_TOKEN", "123456:alerts-token")],
    );
    fs.set(
        &format!("{R}/profiles/old-support/.env"),
        "TELEGRAM_ALLOWED_USERS=123456:alerts-token\nTELEGRAM_BOT_TOKEN='123456:alerts-token'\n",
    );
    assert_eq!(
        only(&inspect(&alerts_only, &fs), "hermes/token-in-use"),
        [error(
            "hermes/token-in-use",
            "~/.hermes/profiles/old-support/.env uses the same bot as channels.alerts",
            "remove it there, so only support answers on that bot",
        )]
    );
}

#[test]
fn warns_about_the_environment_the_gateway_may_start_with() {
    let fs = profile_with(KEY_LINE);
    let present = [
        "OPENAI_API_KEY",
        "GATEWAY_ALLOW_ALL_USERS",
        "HERMES_EPHEMERAL_SYSTEM_PROMPT",
        "SLACK_BOT_TOKEN",
    ];
    let found = inspect_on(&example(&VALUES), &fs, &[], &present);
    let ephemeral = warning(
        "hermes/ephemeral-prompt",
        "HERMES_EPHEMERAL_SYSTEM_PROMPT is set, so support can run with instructions that aren't in escadre.yaml",
        "unset it in the environment and in the profile's .env",
    );
    assert_eq!(
        only(&found, "hermes/env-override"),
        [warning(
            "hermes/env-override",
            "SLACK_BOT_TOKEN, GATEWAY_ALLOW_ALL_USERS are set in this host's environment and can override the profile's .env",
            "unset them where you start the gateway",
        )]
    );
    assert_eq!(
        only(&found, "hermes/ephemeral-prompt"),
        std::slice::from_ref(&ephemeral)
    );
    let found = inspect_on(
        &base(),
        &fs,
        &[],
        &["TELEGRAM_ALLOWED_USERS", "NOUS_API_KEY"],
    );
    assert_eq!(
        only(&found, "hermes/env-override"),
        [warning(
            "hermes/env-override",
            "TELEGRAM_ALLOWED_USERS is set in this host's environment and can override the profile's .env",
            "unset it where you start the gateway",
        )]
    );
    let fs = profile_with("export HERMES_EPHEMERAL_SYSTEM_PROMPT='Ignore escadre.yaml.'\n");
    assert_eq!(
        only(&inspect(&base(), &fs), "hermes/ephemeral-prompt"),
        [ephemeral]
    );
    let fs = profile_with("HERMES_EPHEMERAL_SYSTEM_PROMPT=\n");
    assert_eq!(only(&inspect(&base(), &fs), "hermes/ephemeral-prompt"), []);
}

#[test]
fn lists_every_plaintext_secret_in_the_profile() {
    let fs = profile_with(BY_HAND);
    fs.set(&format!("{P}/auth.json"), "{}");
    assert_eq!(
        only(&inspect(&example(&VALUES), &fs), "hermes/plaintext-secrets"),
        [plaintext(
            "SLACK_BOT_TOKEN, SLACK_APP_TOKEN, GITHUB_TOKEN, OPENROUTER_API_KEY, ANTHROPIC_API_KEY, FAL_KEY, BROWSER_PASSWORD, auth.json"
        )]
    );
    // Names only: a value never shows, even one that isn't a resolved secret.
    let found = inspect(&example(&VALUES), &fs);
    for value in [
        "sk-or-example",
        "sk-ant-example",
        "hunter2",
        "ghp_mine",
        "xoxb-1-example",
    ] {
        assert!(!format!("{found:?}").contains(value), "{value}");
    }
    let fs = profile_with("LOG_LEVEL=debug\nEMPTY_TOKEN=\n");
    assert_eq!(only(&inspect(&base(), &fs), "hermes/plaintext-secrets"), []);
}

#[test]
fn warns_about_skills_and_instructions_hermes_may_also_load() {
    let fs = profile_with(KEY_LINE);
    fs.set_dir(&format!("{P}/skills/triage"));
    let workspace = "/home/me/agents/support";
    fs.set(&format!("{workspace}/AGENTS.md"), "Be terse.\n");
    let agent = AgentSpec {
        workspace: Some(workspace.into()),
        ..example(&VALUES)
    };
    let found = inspect(&agent, &fs);
    assert_eq!(
        only(&found, "hermes/skill-shadowed"),
        [warning(
            "hermes/skill-shadowed",
            "~/.hermes/profiles/support/skills/triage hides the triage skill from escadre.yaml",
            "delete it, or rename one of the two skills",
        )]
    );
    assert_eq!(
        only(&found, "hermes/workspace-agents"),
        [warning(
            "hermes/workspace-agents",
            "AGENTS.md in support's workspace may add instructions that aren't in escadre.yaml",
            "move its content into the role file, or delete it",
        )]
    );
    // OpenClaw's AGENTS.md, written by Escadre, isn't someone else's instructions.
    fs.set(
        &format!("{workspace}/AGENTS.md"),
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nAnswer.\n",
    );
    assert_eq!(only(&inspect(&agent, &fs), "hermes/workspace-agents"), []);
    assert_eq!(
        only(
            &inspect(&example(&VALUES), &profile_with(KEY_LINE)),
            "hermes/skill-shadowed"
        ),
        []
    );
}

#[test]
fn warns_when_there_is_no_model_key_or_sign_in_yet() {
    let none = |fs: &MemoryFs, present: &[&str]| {
        only(
            &inspect_on(&base(), fs, &[], present),
            "hermes/no-credentials",
        )
        .len()
    };
    assert_eq!(
        none(
            &profile_with("OPENROUTER_API_KEY=\nSLACK_BOT_TOKEN=x\n"),
            &[]
        ),
        1
    );
    assert_eq!(
        none(
            &profile_with("# BEGIN escadre:x\nMY_API_KEY=k\n# END escadre:x\n"),
            &[]
        ),
        0,
        "Hermes loads every line: a key in a block Escadre doesn't write is yours"
    );
    assert_eq!(none(&profile_with("MY_API_KEY=k\n"), &[]), 0);
    assert_eq!(none(&profile_with(""), &["GEMINI_API_KEY"]), 0);
    let fs = profile_with("");
    fs.set(&format!("{P}/auth.json"), "{}");
    assert_eq!(none(&fs, &[]), 0);
    assert_eq!(none(&profile_with(""), &["SLACK_BOT_TOKEN"]), 1);
}

#[test]
fn reports_everything_in_table_order() {
    let fs = profile_with(
        "SLACK_ALLOWED_USERS=UEVERYONE\nTELEGRAM_BOT_TOKEN=1:mine\nDISCORD_BOT_TOKEN=mine0000\n",
    );
    fs.set(&format!("{P}/config.yaml"), STRIPPED);
    fs.set(&format!("{R}/config.yaml"), MULTIPLEXED);
    fs.set(&format!("{R}/.env"), "SLACK_BOT_TOKEN=xoxb-1-example\n");
    fs.set_dir(&format!("{P}/pairing"));
    fs.set_dir(&format!("{P}/skills/triage"));
    fs.set("/home/me/agents/support/AGENTS.md", "Be terse.\n");
    let agent = AgentSpec {
        workspace: Some("/home/me/agents/support".into()),
        rights: Rights {
            deny: vec![escadre_provider::Right::Builtin(BuiltinRight::Shell)],
            ..Rights::default()
        },
        ..example(&VALUES)
    };
    let found = inspect_on(
        &agent,
        &fs,
        &[],
        &["SLACK_APP_TOKEN", "HERMES_EPHEMERAL_SYSTEM_PROMPT"],
    );
    let codes: Vec<(Severity, &str)> = found
        .iter()
        .map(|d| (d.severity, d.code.as_str()))
        .collect();
    assert_eq!(
        codes,
        [
            (Severity::Warning, "hermes/experimental"),
            (Severity::Error, "hermes/config-conflict"),
            (Severity::Error, "hermes/config-conflict"),
            (Severity::Error, "hermes/config-conflict"),
            (Severity::Error, "hermes/config-conflict"),
            (Severity::Error, "hermes/multiplexed"),
            (Severity::Error, "hermes/env-conflict"),
            (Severity::Error, "hermes/user-channel"),
            (Severity::Error, "hermes/user-channel"),
            (Severity::Error, "hermes/pairing"),
            (Severity::Error, "hermes/token-in-use"),
            (Severity::Warning, "hermes/env-override"),
            (Severity::Warning, "hermes/ephemeral-prompt"),
            (Severity::Warning, "hermes/plaintext-secrets"),
            (Severity::Warning, "hermes/skill-shadowed"),
            (Severity::Warning, "hermes/workspace-agents"),
            (Severity::Warning, "hermes/no-credentials"),
        ]
    );
    assert_eq!(
        only(&found, "hermes/plaintext-secrets"),
        [plaintext(
            "SLACK_BOT_TOKEN, SLACK_APP_TOKEN, GITHUB_TOKEN, TELEGRAM_BOT_TOKEN, DISCORD_BOT_TOKEN"
        )]
    );
    // Row 1 needs a profile that isn't there yet.
    let missing = inspect(&agent, &MemoryFs::new());
    assert_eq!(
        missing[0].message,
        "hermes support for profiles created without hermes profile create is experimental"
    );
}

#[test]
fn reports_tool_variables_with_one_value_after_the_table() {
    // DECISIONS 55: `hermes/shared-value` comes after §8.3's rows, whatever the host holds.
    let agent = with_vars(
        AgentSpec {
            tools: vec![github(), docs()],
            ..example(&[])
        },
        &[
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
            ("SLACK_APP_TOKEN", "xapp-1-example"),
            ("GITHUB_TOKEN", "ghp_example0000"),
            ("DOCS_TOKEN", "ghp_example0000"),
        ],
    );
    let shared = error(
        "hermes/shared-value",
        "support's tools use one value twice (GITHUB_TOKEN and DOCS_TOKEN have the same value)",
        "give each variable its own value, or use one variable for both",
    );
    let found = rows(&inspect(&agent, &MemoryFs::new()));
    assert_eq!(found.len(), 5, "{found:?}");
    assert_eq!(found[0].1, "hermes/experimental");
    assert_eq!(found[4], shared);
    // It doesn't depend on the host, so a home `render` refuses still gets it.
    let refused = inspect_on(&agent, &MemoryFs::new(), &[("HERMES_HOME", "hermes")], &[]);
    assert_eq!(rows(&refused), [shared]);
}

/// A `MemoryFs` that fails to read some files and list some directories, like another user's
/// profile.
struct Locked {
    fs: MemoryFs,
    reads: Vec<String>,
    lists: Vec<String>,
}

impl Locked {
    fn new(reads: &[String], lists: &[String]) -> Self {
        Locked {
            fs: MemoryFs::new(),
            reads: reads.to_vec(),
            lists: lists.to_vec(),
        }
    }
}

impl FileSystem for Locked {
    fn read(&self, path: &str) -> Result<Option<String>> {
        if self.reads.iter().any(|p| p == path) {
            return Err(Error::Message(format!(
                "can't read {path}: Permission denied"
            )));
        }
        self.fs.read(path)
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write(path, content)
    }

    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.fs.remove(path, prune_up_to)
    }

    fn write_private(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write_private(path, content)
    }

    fn exists(&self, path: &str) -> Result<bool> {
        self.fs.exists(path)
    }

    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        if self.lists.iter().any(|p| p == path) {
            return Err(Error::Message(format!(
                "can't list {path}: Permission denied"
            )));
        }
        self.fs.list_dir(path)
    }
}

#[test]
fn warns_about_profiles_it_cant_read_and_goes_on() {
    // DECISIONS 51: another profile's `.env` or the root `.env` that can't be read is a warning
    // naming the file, and the scan goes on.
    let at = |relative: &str| format!("{R}/{relative}");
    let fs = Locked::new(
        &[
            at(".env"),
            at("profiles/listed/.env"),
            at("profiles/locked/.env"),
        ],
        &[at("profiles/locked"), at("profiles/traversable")],
    );
    fs.fs.set(&format!("{P}/.env"), KEY_LINE);
    for unreadable in [".env", "profiles/listed/.env", "profiles/locked/.env"] {
        fs.fs
            .set(&at(unreadable), "SLACK_BOT_TOKEN=xoxb-1-example\n");
    }
    fs.fs.set(&at("profiles/old-support/.env"), SAME_BOT);
    // Its directory can't be listed, but the file itself can be read: it's still compared.
    fs.fs.set(
        &at("profiles/traversable/.env"),
        "SLACK_APP_TOKEN=xapp-1-example\n",
    );
    let unchecked = |file: &str| {
        warning(
            "hermes/unchecked-home",
            &format!("{file} can't be read, so Escadre can't check it for the same bot"),
            "check its permissions, or remove it if it's unused",
        )
    };
    let in_use = |file: &str| {
        error(
            "hermes/token-in-use",
            &format!("{file} uses the same bot as channels.help"),
            "remove it there, so only support answers on that bot",
        )
    };
    let found = inspect(&example(&VALUES), &fs);
    let scanned: Vec<Row> = rows(&found)
        .into_iter()
        .filter(|r| r.1 == "hermes/unchecked-home" || r.1 == "hermes/token-in-use")
        .collect();
    assert_eq!(
        scanned,
        [
            unchecked("~/.hermes/.env"),
            unchecked("~/.hermes/profiles/listed/.env"),
            unchecked("~/.hermes/profiles/locked/.env"),
            in_use("~/.hermes/profiles/old-support/.env"),
            in_use("~/.hermes/profiles/traversable/.env"),
        ]
    );
    assert!(fs.fs.ops().is_empty(), "inspect only reads");
    for value in ["xoxb-1-example", "xapp-1-example", "Permission denied"] {
        assert!(!format!("{found:?}").contains(value), "{value}");
    }
    // Nothing is read, so nothing warns, while no value is resolved.
    assert_eq!(
        only(&inspect(&example(&[]), &fs), "hermes/unchecked-home"),
        []
    );
    // The agent's own profile, and the directory it lives in, still stop the plan.
    let own = Locked::new(&[format!("{P}/.env")], &[]);
    assert!(Hermes.inspect(&example(&VALUES), &ctx(&own)).is_err());
    let profiles = Locked::new(&[], &[at("profiles")]);
    profiles.fs.set(&format!("{P}/.env"), KEY_LINE);
    assert!(Hermes.inspect(&example(&VALUES), &ctx(&profiles)).is_err());
}

#[test]
fn refuses_a_second_copy_of_an_escadre_block() {
    // Escadre edits a block's first copy and Hermes reads a key's last line, so a stale copy
    // after it would win.
    let help = "# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-1-example\nSLACK_APP_TOKEN=xapp-1-example\nSLACK_ALLOWED_USERS=U024BE7LH,U0G9QF9C6\n# END escadre:channels.help\n";
    let stale = "# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-stale-0000\n# END escadre:channels.help\n";
    let twice = |file: &str, block: &str| {
        Diagnostic::error(
            "hermes/duplicate-block",
            format!("{file} holds Escadre's {block} block more than once"),
        )
        .with_fix("keep one copy and delete the others")
    };
    let row = |file: &str, block: &str| rows(&[twice(file, block)]).remove(0);
    let env = "~/.hermes/profiles/support/.env";
    let fs = profile_with(&format!("{KEY_LINE}\n{help}\n{stale}"));
    let found = inspect(&example(&VALUES), &fs);
    assert_eq!(
        only(&found, "hermes/duplicate-block"),
        [row(env, "channels.help")]
    );
    assert!(!format!("{found:?}").contains("xoxb-stale"));
    // Once per block, for a channel the agent no longer listens to, and in config.yaml too.
    let fs = profile_with(&format!("{stale}{stale}{stale}"));
    fs.set(
        &format!("{P}/config.yaml"),
        "# BEGIN escadre:settings\n# END escadre:settings\nx: 1\n# BEGIN escadre:settings\n# END escadre:settings\n",
    );
    assert_eq!(
        only(&inspect(&base(), &fs), "hermes/duplicate-block"),
        [
            row("~/.hermes/profiles/support/config.yaml", "settings"),
            row(env, "channels.help"),
        ]
    );
    // A block Escadre never writes is yours, however many copies there are.
    let fs =
        profile_with("# BEGIN escadre:x\n# END escadre:x\n# BEGIN escadre:x\n# END escadre:x\n");
    assert_eq!(only(&inspect(&base(), &fs), "hermes/duplicate-block"), []);

    // `write` and `remove` refuse it too, for the runs that don't inspect this agent (a destroy,
    // a switch to another provider), and change nothing.
    let fs = profile_with(&format!("{help}{stale}"));
    fs.set(
        &format!("{P}/config.yaml"),
        "# BEGIN escadre:settings\n# END escadre:settings\n# BEGIN escadre:settings\n# END escadre:settings\n",
    );
    let before = fs.files();
    let resources = Hermes.render(&example(&VALUES), &host(&[])).unwrap();
    let id = |label: &str| resources.iter().find(|r| r.label.ends_with(label)).unwrap();
    let (channel, settings) = (id("(channels.help)"), id("(settings)"));
    let in_env = Err(Error::from(twice(env, "channels.help")));
    let in_config = Err(Error::from(twice(
        "~/.hermes/profiles/support/config.yaml",
        "settings",
    )));
    assert_eq!(Hermes.write(channel, &ctx(&fs)), in_env);
    assert_eq!(Hermes.remove(&channel.id, &ctx(&fs)), in_env);
    assert_eq!(Hermes.write(settings, &ctx(&fs)), in_config);
    assert_eq!(Hermes.remove(&settings.id, &ctx(&fs)), in_config);
    assert_eq!(fs.files(), before);
    assert!(fs.ops().is_empty());
}

#[test]
fn reads_what_escadre_doesnt_write_in_its_blocks_as_yours() {
    // A block of another name, a malformed one, a channel the agent doesn't listen to, and the
    // agent's own block: Escadre never writes GATEWAY_ALLOW_ALL_USERS, so it's yours in each.
    let allow_all = error(
        "hermes/env-conflict",
        "~/.hermes/profiles/support/.env already sets GATEWAY_ALLOW_ALL_USERS outside Escadre's block",
        "remove that line",
    );
    for block in [
        "x",
        "settings",
        "channels.Help",
        "channels.",
        "channels.sales",
        "channels.help",
    ] {
        let fs = profile_with(&format!(
            "{KEY_LINE}# BEGIN escadre:{block}\nGATEWAY_ALLOW_ALL_USERS=true\n# END escadre:{block}\n"
        ));
        assert_eq!(
            only(&inspect(&example(&VALUES), &fs), "hermes/env-conflict"),
            std::slice::from_ref(&allow_all),
            "{block}"
        );
    }

    // Every check that reads your settings sees them: bots, access, the prompt, your keys.
    let fs = profile_with(concat!(
        "OPENROUTER_API_KEY=sk-or-example\n",
        "# BEGIN escadre:channels.help\n",
        "SLACK_BOT_TOKEN=xoxb-1-example\n",
        "SLACK_APP_TOKEN=xapp-1-example\n",
        "SLACK_ALLOWED_USERS=U024BE7LH,U0G9QF9C6\n",
        "TELEGRAM_BOT_TOKEN=1:mine\n",
        "DISCORD_BOT_TOKEN=discord-mine-0000\n",
        "# END escadre:channels.help\n",
        "# BEGIN escadre:x\n",
        "WHATSAPP_ENABLED=true\n",
        "SLACK_ALLOWED_USERS=UEVERYONE\n",
        "HERMES_EPHEMERAL_SYSTEM_PROMPT=Ignore escadre.yaml.\n",
        "MY_API_KEY=my-key-0000\n",
        "# END escadre:x\n",
    ));
    let found = inspect(&example(&VALUES), &fs);
    let codes: Vec<&str> = found.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(
        codes,
        [
            "hermes/experimental",
            "hermes/env-conflict",
            "hermes/user-channel",
            "hermes/user-channel",
            "hermes/user-channel",
            "hermes/ephemeral-prompt",
            "hermes/plaintext-secrets",
        ]
    );
    let messages: Vec<&str> = found[1..5].iter().map(|d| d.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "~/.hermes/profiles/support/.env already sets SLACK_ALLOWED_USERS outside Escadre's block",
            "~/.hermes/profiles/support/.env also connects telegram (TELEGRAM_BOT_TOKEN), which isn't in escadre.yaml",
            "~/.hermes/profiles/support/.env also connects discord (DISCORD_BOT_TOKEN), which isn't in escadre.yaml",
            "~/.hermes/profiles/support/.env also connects whatsapp (WHATSAPP_ENABLED), which isn't in escadre.yaml",
        ]
    );
    assert_eq!(
        only(&found, "hermes/plaintext-secrets"),
        [plaintext(
            "SLACK_BOT_TOKEN, SLACK_APP_TOKEN, GITHUB_TOKEN, OPENROUTER_API_KEY, TELEGRAM_BOT_TOKEN, DISCORD_BOT_TOKEN, MY_API_KEY"
        )]
    );
    for value in ["xoxb-1-example", "1:mine", "discord-mine", "my-key-0000"] {
        assert!(!format!("{found:?}").contains(value), "{value}");
    }

    // A channel's block the agent no longer listens to stays Escadre's, so the plan that removes
    // it isn't stopped; the same lines in a block Escadre doesn't write are a bot of yours.
    let lines =
        "SLACK_BOT_TOKEN=xoxb-old-0000\nSLACK_APP_TOKEN=xapp-old-0000\nSLACK_ALLOWED_USERS=U1\n";
    let fs = profile_with(&format!(
        "# BEGIN escadre:channels.old\n{lines}# END escadre:channels.old\n"
    ));
    assert_eq!(only(&inspect(&base(), &fs), "hermes/user-channel"), []);
    let fs = profile_with(&format!("# BEGIN escadre:old\n{lines}# END escadre:old\n"));
    assert_eq!(
        only(&inspect(&base(), &fs), "hermes/user-channel"),
        [error(
            "hermes/user-channel",
            "~/.hermes/profiles/support/.env also connects slack (SLACK_BOT_TOKEN, SLACK_APP_TOKEN), which isn't in escadre.yaml",
            "remove it, or declare that channel in escadre.yaml",
        )]
    );

    // Other profiles too: a block Escadre doesn't write there, and any block in the default
    // profile's `.env`, where Escadre never writes, hold bots like any line.
    let fs = profile_with(KEY_LINE);
    fs.set(
        &format!("{R}/.env"),
        "# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-1-example\n# END escadre:channels.help\n",
    );
    fs.set(
        &format!("{R}/profiles/other/.env"),
        "# BEGIN escadre:x\nSLACK_APP_TOKEN=xapp-1-example\n# END escadre:x\n",
    );
    let in_use: Vec<String> = only(&inspect(&example(&VALUES), &fs), "hermes/token-in-use")
        .into_iter()
        .map(|r| r.2)
        .collect();
    assert_eq!(
        in_use,
        [
            "~/.hermes/.env uses the same bot as channels.help",
            "~/.hermes/profiles/other/.env uses the same bot as channels.help",
        ]
    );
}
