//! What `import` lists for `hermes` (M7 spec §7.3): each named profile, values moved to
//! variables, and a fixture per row.

use std::collections::{BTreeMap, BTreeSet};

use escadre_hermes::Hermes;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, BuiltinRight, ChannelSpec, Diagnostic, HostInfo, ImportedAgent, ImportedSecret,
    ListContext, Provider, ProviderContext, ReadOnlyFs, Right, Rights, Secret, ToolSpec,
    Unsupported,
};
use indexmap::IndexMap;

const HOME: &str = "/home/me";
const P: &str = "/home/me/.hermes/profiles/support";
const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
const NOT_SHOWN: &str = "(it looks like it holds a secret, so it isn't shown)";

fn list_in(fs: &MemoryFs, env: &[(&str, &str)]) -> Vec<ImportedAgent> {
    let read_only = ReadOnlyFs::new(fs, "hermes", "listing");
    let agents = Hermes
        .list(&ListContext {
            host: ProviderContext {
                fs: &read_only,
                home: HOME.into(),
                env: env
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
                env_present: BTreeSet::new(),
                http: None,
                account: None,
                system_root: "/".into(),
                state: None,
            },
            paths: Vec::new(),
        })
        .unwrap();
    assert!(fs.ops().is_empty(), "listing wrote: {:?}", fs.ops());
    agents
}

fn list(fs: &MemoryFs) -> Vec<ImportedAgent> {
    list_in(fs, &[])
}

/// The `support` profile with `block` as its settings block and `env` as its `.env`.
fn profile(block: &str, env: &str) -> MemoryFs {
    let fs = MemoryFs::new();
    fs.set(&format!("{P}/SOUL.md"), &format!("{HEADER}Answer.\n"));
    fs.set(
        &format!("{P}/config.yaml"),
        &format!(
            "agent:\n  max_turns: 90\n# BEGIN escadre:settings\n{block}# END escadre:settings\n"
        ),
    );
    fs.set(&format!("{P}/.env"), env);
    fs
}

const ENV: &str = "OPENROUTER_API_KEY=mine\n# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-canary-1\nSLACK_APP_TOKEN=xapp-canary-1\nSLACK_ALLOWED_USERS=U024BE7LH,U0G9QF9C6\n# END escadre:channels.help\n";

#[test]
fn turns_a_profile_into_its_agent_with_values_as_variables() {
    let block = "model:\n  default: \"anthropic/claude-opus-4.6\"\nterminal:\n  cwd: \"/srv/support\"\nmcp_servers:\n  github:\n    command: \"npx\"\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: \"ghp_canary\"\n";
    let fs = profile(block, ENV);
    fs.set("/home/me/.hermes/profiles/empty/notes.txt", "x");
    fs.set(&format!("{P}/skills/mine/SKILL.md"), "x");
    let agents = list(&fs);
    assert_eq!(
        agents.len(),
        1,
        "a profile without SOUL.md, config.yaml or .env isn't one"
    );
    let agent = &agents[0];
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        (
            agent.name.as_str(),
            agent.identity.as_str(),
            agent.native.as_str(),
            agent.name_is_native,
            agent.workspace.as_deref(),
            agent.model.as_deref(),
            agent.role.as_str(),
        ),
        (
            "support",
            "support",
            "profile support",
            true,
            Some("/srv/support"),
            Some("anthropic/claude-opus-4.6"),
            "Answer.\n",
        )
    );
    assert_eq!(
        agent.tools,
        [ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec![],
            env: IndexMap::from([(
                "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
                "${GITHUB_PERSONAL_ACCESS_TOKEN}".to_string()
            )]),
        }]
    );
    assert_eq!(
        agent.channels,
        [ChannelSpec::Slack {
            name: "help".into(),
            token: "HELP_SLACK_BOT_TOKEN".into(),
            app_token: "HELP_SLACK_APP_TOKEN".into(),
            channel: None,
            users: vec!["U024BE7LH".into(), "U0G9QF9C6".into()],
            dm_only: false,
        }]
    );
    assert_eq!(
        agent.secrets,
        [
            ImportedSecret {
                name: "GITHUB_PERSONAL_ACCESS_TOKEN".into(),
                from: "~/.hermes/profiles/support/config.yaml (mcp_servers.github.env.GITHUB_PERSONAL_ACCESS_TOKEN)".into(),
            },
            ImportedSecret {
                name: "HELP_SLACK_BOT_TOKEN".into(),
                from: "~/.hermes/profiles/support/.env (channels.help: SLACK_BOT_TOKEN)".into(),
            },
            ImportedSecret {
                name: "HELP_SLACK_APP_TOKEN".into(),
                from: "~/.hermes/profiles/support/.env (channels.help: SLACK_APP_TOKEN)".into(),
            },
        ]
    );
    let values: BTreeMap<&str, &str> = agent
        .vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.expose()))
        .collect();
    assert_eq!(
        values,
        BTreeMap::from([
            ("GITHUB_PERSONAL_ACCESS_TOKEN", "ghp_canary"),
            ("HELP_SLACK_APP_TOKEN", "xapp-canary-1"),
            ("HELP_SLACK_BOT_TOKEN", "xoxb-canary-1"),
        ]),
        "your own OPENROUTER_API_KEY, outside Escadre's blocks, is never read"
    );
    assert_eq!(
        agent.files,
        [
            format!("file:{P}/SOUL.md"),
            format!("file:{P}/config.yaml#escadre:settings"),
            format!("file:{P}/.env#escadre:channels.help"),
        ]
    );
    assert_eq!(
        agent.warnings,
        [Diagnostic::warning(
            "hermes/own-skills",
            "profile support has skills of its own in skills/, which stay as they are"
        )]
    );
    assert!(!format!("{agent:?}").contains("canary"));
}

fn rows(block: &str, env: &str) -> Vec<Unsupported> {
    list(&profile(block, env)).remove(0).unsupported
}

fn row(label: &str, message: &str, fix: Option<&str>) -> Unsupported {
    let r = Unsupported::new(label, message);
    match fix {
        Some(f) => r.with_fix(f),
        None => r,
    }
}

const S: &str = "config.yaml (settings)";
const SERVER_OUT: &str = "leave support out of Escadre for now if they restrict the server; otherwise move them out of the block, then rerun escadre import";
const PUT_VALUE: &str = "put the value itself in its place (Escadre keeps config.yaml at mode 600), then rerun escadre import";

fn block_env(body: &str) -> String {
    format!("# BEGIN escadre:channels.help\n{body}# END escadre:channels.help\n")
}

/// A server's literal values are said to stay as text only when it has no row: a server that
/// can't be imported writes nothing, so nothing of it stays anywhere.
#[test]
fn says_a_literal_stays_as_text_only_for_a_server_it_imports() {
    let literals = |block: &str| -> Vec<String> {
        let agent = list(&profile(block, "")).remove(0);
        agent
            .warnings
            .iter()
            .filter(|d| d.code == "import/literal-value")
            .map(|d| d.message.clone())
            .collect()
    };
    let env = "mcp_servers:\n  jira:\n    command: npx\n    env:\n      LEVEL: \"1\"\n";
    let header = "mcp_servers:\n  jira:\n    url: https://mcp.example.com\n    headers:\n      X-Level: \"1\"\n";
    assert_eq!(
        literals(env),
        ["tools.jira.env.LEVEL stays as text in escadre.yaml"]
    );
    assert_eq!(
        literals(header),
        ["tools.jira.headers.X-Level stays as text in escadre.yaml"]
    );
    let blocked_env = format!("{env}      GITHUB_TOKEN: ${{X}}\n");
    let blocked_header = format!("{header}      X-Key: ${{X}}\n");
    for block in [blocked_env, blocked_header] {
        assert!(
            !list(&profile(&block, "")).remove(0).unsupported.is_empty(),
            "{block}"
        );
        assert_eq!(literals(&block), Vec::<String>::new(), "{block}");
    }
}

/// DECISIONS 115: a literal value that looks like a secret but fails M4's value rules can't be a
/// variable, so it gets a row and never stays as text in escadre.yaml.
#[test]
fn refuses_text_that_looks_like_a_secret_and_can_t_be_a_variable() {
    let canary = "ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA";
    let leave = "leave this agent out of Escadre for now";
    let env = |value: &str| {
        format!("mcp_servers:\n  jira:\n    command: npx\n    env:\n      MODE: \"{value}\"\n")
    };
    let header = format!(
        "mcp_servers:\n  jira:\n    url: https://mcp.example.com\n    headers:\n      X-Note: \"a {canary}\"\n"
    );
    let in_env = row(
        S,
        "mcp_servers.jira keeps text in env MODE that looks like a secret, and Escadre can't make it a variable (it isn't shown)",
        Some(leave),
    );
    let in_header = row(
        S,
        "mcp_servers.jira keeps text in header X-Note that looks like a secret, and Escadre can't make it a variable (it isn't shown)",
        Some(leave),
    );
    for (block, expected) in [
        (env(&format!("{canary}!")), in_env.clone()),
        (env(&format!("x {canary}")), in_env),
        (header, in_header),
    ] {
        let agent = list(&profile(&block, "")).remove(0);
        assert_eq!(agent.unsupported, [expected], "{block}");
        assert!(agent.tools.is_empty());
        assert!(!format!("{agent:?}").contains(canary), "{block}");
    }
    // A bearer token is judged without its `Bearer `, so a real one still becomes a variable.
    let bearer = "mcp_servers:\n  jira:\n    url: https://mcp.example.com\n    headers:\n      Authorization: \"Bearer ghp_example123\"\n";
    let agent = list(&profile(bearer, "")).remove(0);
    assert_eq!(agent.unsupported, []);
    assert_eq!(agent.vars.len(), 1);
}

#[test]
fn says_why_each_profile_cant_be_imported_as_it_is() {
    let cases: Vec<(String, String, Vec<Unsupported>)> = vec![
        // The block starts on line 4 of config.yaml, so its line 2 is line 5.
        ("model: [unclosed\n".into(), String::new(), vec![row("config.yaml", "isn't valid YAML (line 5, column 1)", Some("fix it, then rerun escadre import"))]),
        ("model:\n  default: x\n  provider: openrouter\nterminal:\n  backend: docker\n".into(), String::new(), vec![row(S, "holds settings Escadre doesn't manage: model.provider, terminal.backend", Some("move them out of the block (for model.provider, move the whole model section out and leave model out of escadre.yaml), then rerun escadre import"))]),
        ("agent:\n  max_turns: 90\n".into(), String::new(), vec![row(S, "holds settings Escadre doesn't manage: agent", Some("move them out of the block, then rerun escadre import"))]),
        ("? [a, b]\n: c\n".into(), String::new(), vec![row(S, "isn't written the way Escadre writes it", Some("write it as top-level YAML keys, without flow style, anchors, tags or document markers, then rerun escadre import"))]),
        // A key written as a list has no name to list.
        ("mcp_servers:\n  github:\n    command: npx\n    ? [a]\n    : b\n".into(), String::new(), vec![row(S, "mcp_servers.github uses settings Escadre doesn't manage: the whole entry", Some(SERVER_OUT))]),
        ("platform_toolsets:\n  cli: [file]\n".into(), String::new(), vec![row(S, "sets platform_toolsets Escadre can't express", Some("move platform_toolsets out of the block, where it keeps working, then rerun escadre import; support is then imported without rights"))]),
        ("skills:\n  external_dirs: [/elsewhere]\n".into(), String::new(), vec![row(S, "lists skill directories other than escadre-skills", Some("move skills out of the block, then rerun escadre import"))]),
        ("mcp_servers:\n  github:\n    command: npx\n    timeout: 30\n".into(), String::new(), vec![row(S, "mcp_servers.github uses settings Escadre doesn't manage: timeout", Some(SERVER_OUT))]),
        ("mcp_servers:\n  github:\n    args: [x]\n".into(), String::new(), vec![row(S, "mcp_servers.github uses settings Escadre doesn't manage: the whole entry", Some(SERVER_OUT))]),
        ("mcp_servers:\n  github: npx\n".into(), String::new(), vec![row(S, "mcp_servers.github uses settings Escadre doesn't manage: the whole entry", Some(SERVER_OUT))]),
        ("mcp_servers:\n  github:\n    command: npx\n    url: https://mcp.example.com\n".into(), String::new(), vec![row(S, "mcp_servers.github sets both command and url", Some("keep the one the server uses, then rerun escadre import"))]),
        ("mcp_servers:\n  My Server:\n    command: npx\n".into(), String::new(), vec![row(S, "has a server name Escadre can't use: \"My Server\"", Some("rename it with lowercase letters, digits and dashes (not shell, files or web)"))]),
        ("mcp_servers:\n  web:\n    command: npx\n".into(), String::new(), vec![row(S, "has a server name Escadre can't use: \"web\"", Some("rename it with lowercase letters, digits and dashes (not shell, files or web)"))]),
        ("mcp_servers:\n  github:\n    command: npx\n    env:\n      GITHUB_TOKEN: ${GITHUB_TOKEN}\n".into(), String::new(), vec![row(S, "mcp_servers.github reads env GITHUB_TOKEN from ${GITHUB_TOKEN}, and Escadre writes values there", Some(PUT_VALUE))]),
        ("mcp_servers:\n  docs:\n    url: https://mcp.example.com\n    headers:\n      X-Key: ${DOCS_KEY}\n".into(), String::new(), vec![row(S, "mcp_servers.docs reads header X-Key from ${DOCS_KEY}, and Escadre writes values there", Some(PUT_VALUE))]),
        ("mcp_servers:\n  docs:\n    url: https://mcp.example.com\n    headers:\n      Authorization: Bearer ${DOCS_TOKEN}\n".into(), String::new(), vec![row(S, "mcp_servers.docs reads header Authorization from a variable, and Escadre writes values there", Some(PUT_VALUE))]),
        ("mcp_servers:\n  docs:\n    url: https://u:p@mcp.example.com\n".into(), String::new(), vec![row(S, "mcp_servers.docs has a credential in its url", Some("move it to a header, then rerun escadre import"))]),
        ("mcp_servers:\n  github:\n    command: npx\n    args: [server, --api-key, abc123def]\n".into(), String::new(), vec![row(S, "mcp_servers.github keeps a secret in its args: --api-key", Some("pass it through an environment variable, then rerun escadre import"))]),
        ("{model: {default: x}}\n".into(), String::new(), vec![row(S, "isn't written the way Escadre writes it", Some("write it as top-level YAML keys, without flow style, anchors, tags or document markers, then rerun escadre import"))]),
        (String::new(), "GATEWAY_ALLOW_ALL_USERS=true\n".into(), vec![row(".env", "sets GATEWAY_ALLOW_ALL_USERS, and Escadre never opens a channel to everyone", Some("remove that line and list who may talk in SLACK_ALLOWED_USERS or TELEGRAM_ALLOWED_USERS"))]),
        (String::new(), "SLACK_BOT_TOKEN=x\n".into(), vec![row(".env", "sets SLACK_BOT_TOKEN outside an Escadre block", Some("put the lines # BEGIN escadre:channels.support-slack and # END escadre:channels.support-slack around SLACK_BOT_TOKEN, SLACK_APP_TOKEN and SLACK_ALLOWED_USERS, in that order"))]),
        (String::new(), "TELEGRAM_BOT_TOKEN=x\n".into(), vec![row(".env", "sets TELEGRAM_BOT_TOKEN outside an Escadre block", Some("put the lines # BEGIN escadre:channels.support-telegram and # END escadre:channels.support-telegram around TELEGRAM_BOT_TOKEN and TELEGRAM_ALLOWED_USERS"))]),
        (String::new(), "SLACK_ALLOWED_USERS=U024BE7LH\nTELEGRAM_ALLOWED_USERS=1\n".into(), vec![
            row(".env", "sets SLACK_ALLOWED_USERS outside an Escadre block", Some("put the lines # BEGIN escadre:channels.support-slack and # END escadre:channels.support-slack around SLACK_BOT_TOKEN, SLACK_APP_TOKEN and SLACK_ALLOWED_USERS, in that order")),
            row(".env", "sets TELEGRAM_ALLOWED_USERS outside an Escadre block", Some("put the lines # BEGIN escadre:channels.support-telegram and # END escadre:channels.support-telegram around TELEGRAM_BOT_TOKEN and TELEGRAM_ALLOWED_USERS")),
        ]),
        (String::new(), block_env(""), vec![row(".env (channels.help)", "holds none of the keys Escadre writes there", Some("add SLACK_BOT_TOKEN, SLACK_APP_TOKEN and SLACK_ALLOWED_USERS (or TELEGRAM_BOT_TOKEN and TELEGRAM_ALLOWED_USERS) to it, or remove the block"))]),
        (String::new(), block_env("LOG_LEVEL=info\n"), vec![row(".env (channels.help)", "holds none of the keys Escadre writes there", Some("add SLACK_BOT_TOKEN, SLACK_APP_TOKEN and SLACK_ALLOWED_USERS (or TELEGRAM_BOT_TOKEN and TELEGRAM_ALLOWED_USERS) to it, or remove the block"))]),
        // Your own Slack keys outside a block are yours: only the keys that open a channel count.
        (String::new(), "SLACK_SIGNING_SECRET=x\nTELEGRAM_WEBHOOK_URL=y\n".into(), vec![]),
        // M4's member IDs: `U` or `W`, then six or more.
        (String::new(), block_env("SLACK_BOT_TOKEN=x\nSLACK_APP_TOKEN=y\nSLACK_ALLOWED_USERS=U123456,W123456\n"), vec![]),
        (String::new(), block_env("SLACK_BOT_TOKEN=x\nSLACK_APP_TOKEN=y\nSLACK_ALLOWED_USERS=U12345\n"), vec![row(".env (channels.help)", "lists a user in SLACK_ALLOWED_USERS that isn't a Slack member ID, and Escadre writes member IDs only", Some("leave support out of Escadre for now"))]),
        (String::new(), block_env("SLACK_BOT_TOKEN=x\nSLACK_APP_TOKEN=y\n"), vec![row(".env (channels.help)", "has no SLACK_ALLOWED_USERS, and Escadre's hermes channels need users", Some("add SLACK_ALLOWED_USERS=<member IDs, comma-separated> to the block"))]),
        (String::new(), block_env("TELEGRAM_BOT_TOKEN=x\n"), vec![row(".env (channels.help)", "has no TELEGRAM_ALLOWED_USERS, and Escadre's hermes channels need users", Some("add TELEGRAM_ALLOWED_USERS=<user IDs, comma-separated> to the block"))]),
        (String::new(), block_env("SLACK_BOT_TOKEN=x\nSLACK_ALLOWED_USERS=U024BE7LH\n"), vec![row(".env (channels.help)", "has no SLACK_APP_TOKEN, and Escadre's Slack channels use Socket Mode", Some("add it to the block"))]),
        (String::new(), block_env("SLACK_APP_TOKEN=y\nSLACK_ALLOWED_USERS=U024BE7LH\n"), vec![row(".env (channels.help)", "has no SLACK_BOT_TOKEN, and Escadre always writes it", Some("add it to the block"))]),
        (String::new(), block_env("TELEGRAM_BOT_TOKEN=\nTELEGRAM_ALLOWED_USERS=123456789\n"), vec![row(".env (channels.help)", "has no TELEGRAM_BOT_TOKEN, and Escadre always writes it", Some("add it to the block"))]),
        (String::new(), block_env("SLACK_BOT_TOKEN=x\nTELEGRAM_BOT_TOKEN=y\n"), vec![row(".env (channels.help)", "holds keys Escadre doesn't write there: TELEGRAM_BOT_TOKEN", Some("move them out of the block, one block per channel"))]),
        (String::new(), block_env("export SLACK_BOT_TOKEN=x\nSLACK_APP_TOKEN=y\nSLACK_ALLOWED_USERS=U1, U2\n"), vec![row(".env (channels.help)", "isn't written the way Escadre writes it", Some("write each line as NAME=value without export or quotes, users comma-separated without spaces, in the order SLACK_BOT_TOKEN, SLACK_APP_TOKEN, SLACK_ALLOWED_USERS"))]),
        (String::new(), block_env("TELEGRAM_BOT_TOKEN=\"x\"\nTELEGRAM_ALLOWED_USERS=123456789\n"), vec![row(".env (channels.help)", "isn't written the way Escadre writes it", Some("write each line as NAME=value without export or quotes, users comma-separated without spaces, in the order TELEGRAM_BOT_TOKEN, TELEGRAM_ALLOWED_USERS"))]),
        (String::new(), block_env("SLACK_BOT_TOKEN=x\nSLACK_APP_TOKEN=y\nSLACK_ALLOWED_USERS=U024BE7LH, U0G9QF9C6\n"), vec![row(".env (channels.help)", "isn't written the way Escadre writes it", Some("write each line as NAME=value without export or quotes, users comma-separated without spaces, in the order SLACK_BOT_TOKEN, SLACK_APP_TOKEN, SLACK_ALLOWED_USERS"))]),
        (String::new(), block_env("SLACK_BOT_TOKEN=x\nSLACK_APP_TOKEN=y\nSLACK_ALLOWED_USERS=U024BE7LH,alice\n"), vec![row(".env (channels.help)", "lists a user in SLACK_ALLOWED_USERS that isn't a Slack member ID, and Escadre writes member IDs only", Some("leave support out of Escadre for now"))]),
        (String::new(), block_env("TELEGRAM_BOT_TOKEN=x\nTELEGRAM_ALLOWED_USERS=@alice\n"), vec![row(".env (channels.help)", "lists a user in TELEGRAM_ALLOWED_USERS that isn't a Telegram user ID, and Escadre writes user IDs only", Some("leave support out of Escadre for now"))]),
        (String::new(), "# BEGIN escadre:settings.x\nA=1\n# END escadre:settings.x\n".into(), vec![row(".env", "has an Escadre block named settings.x, which isn't channels.<name>", None)]),
        (String::new(), "# BEGIN escadre:channels.Help\nA=1\n# END escadre:channels.Help\n".into(), vec![row(".env", "has an Escadre block named channels.Help, which isn't channels.<name>", None)]),
        (String::new(), format!("{}{}", block_env("TELEGRAM_BOT_TOKEN=x\nTELEGRAM_ALLOWED_USERS=123456789\n"), block_env("TELEGRAM_BOT_TOKEN=x\nTELEGRAM_ALLOWED_USERS=123456789\n")), vec![row(".env", "holds Escadre's channels.help block more than once", Some("keep one copy and delete the others"))]),
        // Without its END line, the block's lines are yours, outside any block.
        (String::new(), "# BEGIN escadre:channels.help\nTELEGRAM_ALLOWED_USERS=123456789\n".into(), vec![
            row(".env", "sets TELEGRAM_ALLOWED_USERS outside an Escadre block", Some("put the lines # BEGIN escadre:channels.support-telegram and # END escadre:channels.support-telegram around TELEGRAM_BOT_TOKEN and TELEGRAM_ALLOWED_USERS")),
            row(".env", "has Escadre's channels.help block without its END line", Some("add # END escadre:channels.help where the block ends, then rerun escadre import")),
        ]),
    ];
    for (block, env, expected) in cases {
        assert_eq!(rows(&block, &env), expected, "{block}{env}");
    }
    // The settings block twice, or without its END line.
    let fs = profile("", "");
    let config = "# BEGIN escadre:settings\n# END escadre:settings\n";
    fs.set(&format!("{P}/config.yaml"), &format!("{config}{config}"));
    assert_eq!(
        list(&fs).remove(0).unsupported,
        [row(
            "config.yaml",
            "holds Escadre's settings block more than once",
            Some("keep one copy and delete the others")
        )]
    );
    fs.set(
        &format!("{P}/config.yaml"),
        "# BEGIN escadre:settings\nmodel:\n  default: x\n",
    );
    assert_eq!(
        list(&fs).remove(0).unsupported,
        [row(
            "config.yaml",
            "has Escadre's settings block without its END line",
            Some("add # END escadre:settings where the block ends, then rerun escadre import")
        )]
    );
    let fs = profile("", "");
    fs.set(&format!("{P}/config.yaml"), "model:\n  default: x\n");
    fs.delete(&format!("{P}/SOUL.md"));
    fs.set(&format!("{P}/escadre-skills/x/notes.md"), "x");
    assert_eq!(
        list(&fs).remove(0).unsupported,
        [
            row(
                "SOUL.md",
                "is missing, and Escadre writes the role there",
                Some("create it with the agent's instructions")
            ),
            row(
                "config.yaml",
                "has no Escadre block",
                Some(
                    "put the lines # BEGIN escadre:settings and # END escadre:settings around the sections Escadre should manage (model with only default, terminal with only cwd, skills with only external_dirs, platform_toolsets, mcp_servers), or add the two lines at the end if there are none; the rest stays yours"
                )
            ),
            row(
                "escadre-skills/x",
                "has no SKILL.md",
                Some("add one, or remove the folder")
            ),
        ]
    );
    let fs = profile("", "");
    fs.set("/home/me/.hermes/profiles/Main/SOUL.md", "x");
    let agents = list(&fs);
    assert_eq!(
        (agents[0].name.as_str(), agents[0].native.as_str()),
        ("main", "profile Main")
    );
    assert_eq!(
        agents[0].unsupported[0],
        row(
            "profile Main",
            "has a name Escadre can't use as an agent name",
            None
        )
    );
}

/// DECISIONS 80: text from a profile's files that looks like a secret is never quoted, in a
/// row, a fix or a warning, and never becomes part of the agent.
#[test]
fn never_quotes_profile_text_that_looks_like_a_secret() {
    let hidden_env = row(
        S,
        "mcp_servers.github has an env key that looks like it holds a secret, so it isn't shown",
        Some("rename it, then rerun escadre import"),
    );
    let cases: Vec<(String, String, Vec<Unsupported>)> = vec![
        ("model:\n  default: x\n  ghp_testtoken0123456789:\n    y: z\n".into(), String::new(), vec![row(S, &format!("holds settings Escadre doesn't manage {NOT_SHOWN}"), Some("move them out of the block, then rerun escadre import"))]),
        ("sk-testtoken0123456789: x\nagent: y\n".into(), String::new(), vec![row(S, &format!("holds settings Escadre doesn't manage: agent {NOT_SHOWN}"), Some("move them out of the block, then rerun escadre import"))]),
        ("mcp_servers:\n  ghp_testtoken0123456789:\n    command: npx\n".into(), String::new(), vec![row(S, &format!("has a server name Escadre can't use {NOT_SHOWN}"), Some("rename it with lowercase letters, digits and dashes (not shell, files or web)"))]),
        // A valid tool name that looks like a secret goes through the same gate (DECISIONS 94).
        ("mcp_servers:\n  sk-testtoken0123456789:\n    command: npx\n".into(), String::new(), vec![row(S, &format!("has a server name Escadre can't use {NOT_SHOWN}"), Some("rename it with lowercase letters, digits and dashes (not shell, files or web)"))]),
        ("mcp_servers:\n  github:\n    command: npx\n    ghp_testtoken0123456789: x\n".into(), String::new(), vec![row(S, &format!("mcp_servers.github uses settings Escadre doesn't manage {NOT_SHOWN}"), Some(SERVER_OUT))]),
        ("mcp_servers:\n  github:\n    command: npx\n    env:\n      ghp_testtoken0123456789: a\n      AKIATESTTOKEN0123456: b\n".into(), String::new(), vec![hidden_env]),
        ("mcp_servers:\n  docs:\n    url: https://mcp.example.com\n    headers:\n      xoxb-testtoken-0123: x\n".into(), String::new(), vec![row(S, "mcp_servers.docs has a header name that looks like it holds a secret, so it isn't shown", Some("rename it, then rerun escadre import"))]),
        // R6: a default after `:-` is often a token itself, and a name can be one too.
        ("mcp_servers:\n  github:\n    command: npx\n    env:\n      GITHUB_TOKEN: \"${GITHUB_TOKEN:-ghp_testtoken0123456789}\"\n      LOG: \"${AKIATESTTOKEN0123456}\"\n      URL: \"https://${HOST}/x\"\n".into(), String::new(), vec![
            row(S, "mcp_servers.github reads env GITHUB_TOKEN from a variable, and Escadre writes values there", Some(PUT_VALUE)),
            row(S, "mcp_servers.github reads env LOG from a variable, and Escadre writes values there", Some(PUT_VALUE)),
            row(S, "mcp_servers.github reads env URL from a variable, and Escadre writes values there", Some(PUT_VALUE)),
        ]),
        ("mcp_servers:\n  github:\n    command: npx\n    args: [\"--token=ghp_testtoken0123456789\"]\n".into(), String::new(), vec![row(S, "mcp_servers.github keeps a secret in its args: --token", Some("pass it through an environment variable, then rerun escadre import"))]),
        (String::new(), block_env("SLACK_BOT_TOKEN=x\nSLACK_APP_TOKEN=y\nSLACK_ALLOWED_USERS=U024BE7LH\nghp_testtoken0123456789=1\n"), vec![row(".env (channels.help)", &format!("holds keys Escadre doesn't write there {NOT_SHOWN}"), Some("move them out of the block, one block per channel"))]),
        (String::new(), "# BEGIN escadre:xoxb-testtoken-0123\nA=1\n# END escadre:xoxb-testtoken-0123\n".into(), vec![row(".env", &format!("has an Escadre block whose name isn't channels.<name> {NOT_SHOWN}"), None)]),
        (String::new(), "# BEGIN escadre:channels.ghp_testtoken0123456789\nA=1\n# END escadre:channels.ghp_testtoken0123456789\n".into(), vec![row(".env", &format!("has an Escadre block whose name isn't channels.<name> {NOT_SHOWN}"), None)]),
    ];
    for (block, env, expected) in cases {
        let agent = list(&profile(&block, &env)).remove(0);
        assert_eq!(agent.unsupported, expected, "{block}{env}");
        let shown = format!(
            "{:?}{:?}{:?}{:?}{:?}",
            agent.unsupported, agent.warnings, agent.secrets, agent.tools, agent.channels
        );
        for token in ["testtoken", "AKIA"] {
            assert!(!shown.contains(token), "{block}{env}: {shown}");
        }
    }
    // A command path is quoted in its warning only when it doesn't look like a secret; one that
    // looks secret is a row, never a warning (DECISIONS 121).
    let listed = |command: &str| {
        let block = format!("mcp_servers:\n  github:\n    command: \"{command}\"\n");
        list(&profile(&block, "")).remove(0)
    };
    let warnings = |command: &str| listed(command).warnings;
    assert_eq!(
        warnings("/opt/homebrew/bin/npx"),
        [Diagnostic::warning(
            "import/absolute-command",
            "tools.github.command is an absolute path (/opt/homebrew/bin/npx), so it only works where that file exists"
        )
        .with_fix("use the command's name if it's on PATH")]
    );
    let hidden = listed("/opt/ghp_testtoken0123456789/npx");
    assert_eq!(hidden.warnings, []);
    assert_eq!(
        hidden
            .unsupported
            .iter()
            .map(|row| row.message.as_str())
            .collect::<Vec<_>>(),
        ["mcp_servers.github keeps a secret in its command"]
    );
    // A profile whose name looks like a secret is never named, not even in where its values are.
    let fs = MemoryFs::new();
    let dir = "/home/me/.hermes/profiles/ghp_testtoken0123456789";
    fs.set(&format!("{dir}/SOUL.md"), "x");
    fs.set(
        &format!("{dir}/config.yaml"),
        "# BEGIN escadre:settings\nplatform_toolsets:\n  cli: [file]\n# END escadre:settings\n",
    );
    fs.set(&format!("{dir}/skills/mine/SKILL.md"), "x");
    fs.set(
        &format!("{dir}/.env"),
        &format!("SLACK_BOT_TOKEN=x\nTELEGRAM_BOT_TOKEN=y\n{ENV}"),
    );
    let agent = list(&fs).remove(0);
    assert_eq!(
        (agent.name.as_str(), agent.native.as_str()),
        ("agent-1", "profile")
    );
    assert_eq!(
        agent.unsupported,
        [
            row(
                "profile",
                &format!("has a name Escadre can't use as an agent name {NOT_SHOWN}"),
                None
            ),
            row(
                S,
                "sets platform_toolsets Escadre can't express",
                Some(
                    "move platform_toolsets out of the block, where it keeps working, then rerun escadre import; this agent is then imported without rights"
                )
            ),
            row(
                ".env",
                "sets SLACK_BOT_TOKEN outside an Escadre block",
                Some(
                    "put the lines # BEGIN escadre:channels.agent-1-slack and # END escadre:channels.agent-1-slack around SLACK_BOT_TOKEN, SLACK_APP_TOKEN and SLACK_ALLOWED_USERS, in that order"
                )
            ),
            row(
                ".env",
                "sets TELEGRAM_BOT_TOKEN outside an Escadre block",
                Some(
                    "put the lines # BEGIN escadre:channels.agent-1-telegram and # END escadre:channels.agent-1-telegram around TELEGRAM_BOT_TOKEN and TELEGRAM_ALLOWED_USERS"
                )
            ),
        ]
    );
    assert_eq!(
        agent.files,
        Vec::<String>::new(),
        "files hold the profile's path"
    );
    assert_eq!(
        agent.warnings,
        [Diagnostic::warning(
            "hermes/own-skills",
            "profile has skills of its own in skills/, which stay as they are"
        )]
    );
    assert_eq!(agent.secrets, []);
    assert_eq!(agent.vars.len(), 2, "its values still mask what's printed");
    let shown = format!(
        "{:?}{:?}{:?}{:?}{}{}",
        agent.unsupported, agent.warnings, agent.secrets, agent.files, agent.name, agent.native
    );
    assert!(!shown.contains("testtoken"), "{shown}");
}

/// The agent `support` as M5 writes it, listed back.
fn round_trip(agent: AgentSpec) -> ImportedAgent {
    let fs = MemoryFs::new();
    let ctx = ProviderContext {
        fs: &fs,
        home: HOME.into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    let host = HostInfo {
        home: HOME.into(),
        env: BTreeMap::new(),
    };
    for resource in Hermes.render(&agent, &host).unwrap() {
        Hermes.write(&resource, &ctx).unwrap();
    }
    let written = MemoryFs::new();
    for (path, content) in fs.files() {
        written.set(&path, &content);
    }
    list(&written).remove(0)
}

fn support(tools: Vec<ToolSpec>, deny: &[BuiltinRight], vars: &[(&str, &str)]) -> AgentSpec {
    AgentSpec {
        name: "support".into(),
        provider: "hermes".into(),
        role: "Answer.\n".into(),
        tools,
        rights: Rights {
            deny: deny.iter().map(|r| Right::Builtin(*r)).collect(),
            ..Rights::default()
        },
        vars: vars
            .iter()
            .map(|(k, v)| (k.to_string(), Secret::new(v.to_string())))
            .collect(),
        ..AgentSpec::default()
    }
}

/// §7.2: built-ins in the order shell, files.read, files.write, web.fetch, web.search, each
/// toolset back to the rights that turn it off.
#[test]
fn turns_toolsets_back_into_deny_rights() {
    use BuiltinRight::*;
    for (deny, expected) in [
        (
            vec![FilesRead, FilesWrite],
            vec!["files.read", "files.write"],
        ),
        (
            vec![WebSearch, WebFetch, Shell],
            vec!["shell", "web.fetch", "web.search"],
        ),
        (
            vec![WebSearch, FilesWrite, Shell, WebFetch, FilesRead],
            vec![
                "shell",
                "files.read",
                "files.write",
                "web.fetch",
                "web.search",
            ],
        ),
    ] {
        let listed = round_trip(support(Vec::new(), &deny, &[]));
        assert_eq!(listed.unsupported, []);
        assert_eq!(listed.rights.deny, expected, "{deny:?}");
        assert!(listed.rights.allow.is_empty() && listed.rights.ask.is_empty());
    }
}

/// §7.4 as DECISIONS 87 amends it: a literal value becomes a variable when its key names a
/// secret or the value passes M4's rules, a bearer token under `<T>_TOKEN`; the rest stays text,
/// with `import/literal-value`. A key that holds another value under a name already taken gets
/// the next number; one value under one name stays one variable.
#[test]
fn moves_every_header_and_env_value_to_a_variable_of_its_own() {
    let docs = ToolSpec::Http {
        name: "docs".into(),
        url: "https://docs.example.com/mcp".into(),
        headers: IndexMap::from([
            ("Authorization".to_string(), "Bearer ${T}".to_string()),
            ("X-Org".to_string(), "${ORG}".to_string()),
            ("X-Team".to_string(), "support".to_string()),
            ("X-Empty".to_string(), String::new()),
        ]),
    };
    let stdio = |name: &str, var: &str| ToolSpec::Stdio {
        name: name.into(),
        command: "npx".into(),
        args: vec![],
        env: IndexMap::from([("TOKEN".to_string(), format!("${{{var}}}"))]),
    };
    let quiet = ToolSpec::Stdio {
        name: "quiet".into(),
        command: "npx".into(),
        args: vec![],
        env: IndexMap::from([
            ("LEVEL".to_string(), "1".to_string()),
            ("EMPTY".to_string(), String::new()),
            ("API_KEY".to_string(), "${K}".to_string()),
        ]),
    };
    let agent = support(
        vec![
            docs,
            stdio("a", "A"),
            stdio("b", "B"),
            stdio("c", "A"),
            quiet,
        ],
        &[],
        &[
            ("T", "test-bearer-0001"),
            ("ORG", "acme-corp-0001"),
            ("A", "test-value-a-0002"),
            ("B", "test-value-b-0003"),
            ("K", "abc"),
        ],
    );
    let listed = round_trip(agent);
    assert_eq!(listed.unsupported, []);
    let refs: Vec<Vec<(String, String)>> = listed
        .tools
        .iter()
        .map(|t| match t {
            ToolSpec::Stdio { env, .. } => env.clone().into_iter().collect(),
            ToolSpec::Http { headers, .. } => headers.clone().into_iter().collect(),
        })
        .collect();
    let pair = |k: &str, v: &str| (k.to_string(), v.to_string());
    assert_eq!(
        refs,
        [
            vec![
                pair("Authorization", "Bearer ${DOCS_TOKEN}"),
                pair("X-Org", "${DOCS_X_ORG}"),
                pair("X-Team", "support"),
                pair("X-Empty", ""),
            ],
            vec![pair("TOKEN", "${TOKEN}")],
            vec![pair("TOKEN", "${TOKEN_2}")],
            vec![pair("TOKEN", "${TOKEN}")],
            vec![
                pair("LEVEL", "1"),
                pair("EMPTY", ""),
                pair("API_KEY", "${API_KEY}"),
            ],
        ]
    );
    let secrets: Vec<(&str, &str)> = listed
        .secrets
        .iter()
        .map(|s| (s.name.as_str(), s.from.as_str()))
        .collect();
    let at = "~/.hermes/profiles/support/config.yaml";
    assert_eq!(
        secrets,
        [
            (
                "DOCS_TOKEN",
                &*format!("{at} (mcp_servers.docs.headers.Authorization)")
            ),
            (
                "DOCS_X_ORG",
                &*format!("{at} (mcp_servers.docs.headers.X-Org)")
            ),
            ("TOKEN", &*format!("{at} (mcp_servers.a.env.TOKEN)")),
            ("TOKEN_2", &*format!("{at} (mcp_servers.b.env.TOKEN)")),
            ("API_KEY", &*format!("{at} (mcp_servers.quiet.env.API_KEY)")),
        ]
    );
    let values: Vec<(&str, &str)> = listed
        .vars
        .iter()
        .map(|(k, v)| (k.as_str(), v.expose()))
        .collect();
    assert_eq!(
        values,
        [
            ("API_KEY", "abc"),
            ("DOCS_TOKEN", "test-bearer-0001"),
            ("DOCS_X_ORG", "acme-corp-0001"),
            ("TOKEN", "test-value-a-0002"),
            ("TOKEN_2", "test-value-b-0003"),
        ],
        "a secret's name keeps even a short value a secret, which M4's rules then refuse"
    );
    let literal = |path: &str| {
        Diagnostic::warning(
            "import/literal-value",
            format!("{path} stays as text in escadre.yaml"),
        )
        .with_fix("make it a variable if it's a secret")
    };
    assert_eq!(
        listed.warnings,
        [
            literal("tools.docs.headers.X-Team"),
            literal("tools.quiet.env.LEVEL")
        ]
    );
}

/// What stays text in `escadre.yaml` is listed as a warning (DECISIONS 74).
#[test]
fn warns_about_what_stays_as_text() {
    let block = "mcp_servers:\n  github:\n    command: npx\n    args: [\"-y\", \"server\"]\n  docs:\n    url: \"https://mcp.example.com/?team=support\"\n";
    let agent = list(&profile(block, "")).remove(0);
    assert_eq!(agent.unsupported, []);
    assert_eq!(
        agent.warnings,
        [
            Diagnostic::warning(
                "import/literal-value",
                "tools.github.args stays as text in escadre.yaml"
            )
            .with_fix("make it a variable if it's a secret"),
            Diagnostic::warning(
                "import/literal-value",
                "tools.docs.url stays as text in escadre.yaml"
            )
            .with_fix("make it a variable if it's a secret"),
        ]
    );
}

/// DECISIONS 43, 73 R17: a file of one profile that can't be read blocks that profile only, and
/// never says why; the listing goes on.
#[test]
fn blocks_only_the_profile_it_cant_read_and_keeps_listing() {
    let fs = profile("", "");
    let profiles = "/home/me/.hermes/profiles";
    for (name, file) in [("a", "SOUL.md"), ("b", "config.yaml"), ("c", ".env")] {
        let dir = format!("{profiles}/{name}");
        fs.set(&format!("{dir}/SOUL.md"), "x");
        fs.set(
            &format!("{dir}/config.yaml"),
            "# BEGIN escadre:settings\n# END escadre:settings\n",
        );
        // A link to itself: every read of it fails.
        fs.set_symlink(&format!("{dir}/{file}"), &format!("{dir}/{file}"));
    }
    let agents = list(&fs);
    let found: Vec<(&str, &[Unsupported])> = agents
        .iter()
        .map(|a| (a.name.as_str(), a.unsupported.as_slice()))
        .collect();
    let unreadable = |file: &str| {
        vec![row(
            file,
            "can't be read",
            Some(&format!("make {file} a readable file, or remove it")),
        )]
    };
    assert_eq!(
        found,
        [
            ("a", unreadable("SOUL.md").as_slice()),
            ("b", unreadable("config.yaml").as_slice()),
            ("c", unreadable(".env").as_slice()),
            ("support", &[][..]),
        ]
    );
    assert!(!format!("{agents:?}").contains("symbolic"));
}

/// The root comes from `HERMES_HOME` as M5 reads it; a root Hermes can't use is M5's error.
#[test]
fn lists_the_profiles_of_the_root_hermes_home_names() {
    let fs = MemoryFs::new();
    fs.set(
        "/srv/hermes/profiles/ops/SOUL.md",
        &format!("{HEADER}Run.\n"),
    );
    let agents = list_in(&fs, &[("HERMES_HOME", "/srv//hermes/")]);
    assert_eq!(agents[0].files, ["file:/srv/hermes/profiles/ops/SOUL.md"]);
    let agents = list_in(&fs, &[]);
    assert!(agents.is_empty(), "no ~/.hermes/profiles: nothing to list");
    let read_only = ReadOnlyFs::new(&fs, "hermes", "listing");
    let err = Hermes
        .list(&ListContext {
            host: ProviderContext {
                fs: &read_only,
                home: HOME.into(),
                env: BTreeMap::from([("HERMES_HOME".to_string(), "hermes".to_string())]),
                env_present: BTreeSet::new(),
                http: None,
                account: None,
                system_root: "/".into(),
                state: None,
            },
            paths: Vec::new(),
        })
        .unwrap_err()
        .into_diagnostic("x");
    assert_eq!(err.code, "hermes/relative-home");
}

/// A file system whose `exists` always fails.
struct NoExists<'a>(&'a MemoryFs);

impl escadre_provider::FileSystem for NoExists<'_> {
    fn read(&self, path: &str) -> escadre_provider::Result<Option<String>> {
        self.0.read(path)
    }
    fn write(&self, path: &str, content: &str) -> escadre_provider::Result<()> {
        self.0.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> escadre_provider::Result<()> {
        self.0.remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> escadre_provider::Result<bool> {
        Err(escadre_provider::Error::Message(format!(
            "can't check {path}"
        )))
    }
    fn list_dir(&self, path: &str) -> escadre_provider::Result<Option<Vec<String>>> {
        self.0.list_dir(path)
    }
    fn entries(
        &self,
        path: &str,
    ) -> escadre_provider::Result<Option<Vec<escadre_provider::DirEntry>>> {
        self.0.entries(path)
    }
}

/// A profile whose files can't be checked is listed, and says what it can't read; one that is a
/// symlink is never followed, and a warning says it's left out.
#[test]
fn lists_what_it_cant_check_and_says_what_it_leaves_out() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.hermes/profiles/ops/notes.txt", "x");
    let no_exists = NoExists(&fs);
    let read_only = ReadOnlyFs::new(&no_exists, "hermes", "listing");
    let agents = Hermes
        .list(&ListContext {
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
        .unwrap();
    let names: Vec<&str> = agents.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(names, ["ops"], "can't tell it holds nothing: listed");
    let fs = profile("", "");
    fs.set_symlink("/home/me/.hermes/profiles/linked", "/srv/hermes/linked");
    fs.set("/srv/hermes/linked/SOUL.md", "x");
    fs.set_symlink(
        "/home/me/.hermes/profiles/ghp_testtoken0123456789",
        "/srv/hermes/x",
    );
    let agents = list(&fs);
    let link = |label: &str| ImportedAgent {
        warnings: vec![
            Diagnostic::warning(
                "hermes/profile-link",
                format!("{label} is a symbolic link, so import doesn't list it"),
            )
            .with_fix("replace the link with the folder it points to, then rerun escadre import"),
        ],
        ..ImportedAgent::default()
    };
    assert_eq!(agents.len(), 3);
    assert_eq!(agents[0], link("profile"));
    assert_eq!(agents[1], link("profile linked"));
    assert_eq!(agents[2].name, "support");
}

/// R16, DECISIONS 81 through the shared walk: hidden files under `escadre-skills/` are ignored, a
/// hidden folder there is named in `files`.
#[test]
fn ignores_hidden_files_in_escadre_skills() {
    let fs = profile(
        "skills:\n  external_dirs: [\"/home/me/.hermes/profiles/support/escadre-skills\"]\n",
        "",
    );
    let skills = format!("{P}/escadre-skills");
    fs.set(&format!("{skills}/.DS_Store"), "x");
    fs.set(&format!("{skills}/triage/SKILL.md"), "# Triage\n");
    fs.set(&format!("{skills}/triage/.notes"), "x");
    fs.set(&format!("{skills}/.cache/SKILL.md"), "x");
    let agent = list(&fs).remove(0);
    assert_eq!(agent.unsupported, []);
    let skill: Vec<(&str, Vec<&str>)> = agent
        .skills
        .iter()
        .map(|s| {
            (
                s.name.as_str(),
                s.files.iter().map(|f| f.path.as_str()).collect(),
            )
        })
        .collect();
    assert_eq!(skill, [("triage", vec!["SKILL.md"])]);
    assert_eq!(
        agent.files,
        [
            format!("file:{P}/SOUL.md"),
            format!("file:{P}/config.yaml#escadre:settings"),
            format!("file:{skills}/.cache/SKILL.md"),
            format!("file:{skills}/triage/SKILL.md"),
        ]
    );
}
