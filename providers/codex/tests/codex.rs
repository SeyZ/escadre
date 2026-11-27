use std::sync::Mutex;

use escadre_codex::Codex;
use escadre_provider::testing::{Case, MemoryFs, conformance};
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Diagnostic, Error, FileSystem, HostInfo, Provider,
    ProviderContext, Resource, Result, Right, Rights, SkillFile, SkillSpec, ToolSpec,
};
use indexmap::IndexMap;

const WS: &str = "/home/me/agents/reviewer";
const CONFIG: &str = "/home/me/.codex/config.toml";
const TRUST_ID: &str = "file:/home/me/.codex/config.toml#projects:/home/me/agents/reviewer";
const TRUST: &str = "[projects.\"/home/me/agents/reviewer\"]\ntrust_level = \"trusted\"\n";

/// `reviewer`, allowed to run shell commands (Codex's default) and nothing else listed.
fn base() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "codex".into(),
        model: None,
        workspace: Some(WS.into()),
        role: "Review pull requests.".into(),
        skills: vec![],
        tools: vec![],
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::Shell)],
            ..Rights::default()
        },
        budget: None,
        ..Default::default()
    }
}

fn skill() -> SkillSpec {
    SkillSpec {
        name: "code-review".into(),
        files: vec![
            SkillFile {
                path: "SKILL.md".into(),
                content: "# Code review\n".into(),
            },
            SkillFile {
                path: "scripts/run.sh".into(),
                content: "echo hi\n".into(),
            },
        ],
    }
}

fn host(env: &[(&str, &str)]) -> HostInfo {
    HostInfo {
        home: "/home/me".into(),
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
    }
}

fn ctx<'a>(fs: &'a dyn FileSystem) -> ProviderContext<'a> {
    ctx_on(fs, &[])
}

fn ctx_on<'a>(fs: &'a dyn FileSystem, env: &[(&str, &str)]) -> ProviderContext<'a> {
    let host = host(env);
    ProviderContext {
        env_present: Default::default(),
        fs,
        home: host.home,
        env: host.env,
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    }
}

/// The trust table of `base()`, as `render` gives it.
fn trust() -> Resource {
    Resource {
        channel: None,
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
        uploads: Vec::new(),
    }
}

/// `d` as `inspect` reports it for `reviewer`.
fn for_reviewer(d: Diagnostic) -> Diagnostic {
    d.with_agent("reviewer")
        .with_path(vec!["agents".into(), "reviewer".into()])
}

fn windows_line_endings(shown: &str) -> Diagnostic {
    Diagnostic::error(
        "codex/crlf-config",
        format!("{shown} uses Windows line endings"),
    )
    .with_fix("convert it to LF line endings, then run escadre again")
}

fn projects_inline(shown: &str) -> Diagnostic {
    Diagnostic::error(
        "codex/trust-inline",
        format!("{shown} sets projects inline, so Escadre can't add its trust entry safely"),
    )
    .with_fix("rewrite it with [projects.\"<W>\"] tables")
}

/// The `.codex/config.toml` of `base()`.
const BARE_CONFIG: &str = "# Managed by Escadre. Edit escadre.yaml instead.

approval_policy = \"on-request\"
approvals_reviewer = \"user\"
sandbox_mode = \"read-only\"
web_search = \"disabled\"
";

#[test]
fn declares_its_name_and_environment() {
    assert_eq!(Codex.name(), "codex");
    assert_eq!(Codex.env(), ["CODEX_HOME"]);
}

#[test]
fn needs_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..base()
    };
    assert_eq!(
        Codex.check(&agent),
        vec![
            Diagnostic::error("codex/needs-workspace", "codex needs a workspace")
                .with_fix("add workspace: ./agents/reviewer")
                .with_agent("reviewer")
                .with_path(vec!["agents".into(), "reviewer".into()])
        ]
    );
}

#[test]
fn refuses_a_workspace_path_that_contains_a_hash() {
    let agent = AgentSpec {
        workspace: Some("/home/me/a#b/reviewer".into()),
        ..base()
    };
    assert_eq!(
        Codex.check(&agent),
        vec![
            Diagnostic::error(
                "codex/workspace-hash",
                "codex can't use a workspace path that contains #"
            )
            .with_fix("move reviewer to a folder without # in its path")
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into(), "workspace".into()])
        ]
    );
    assert_eq!(Codex.check(&base()), vec![]);
}

#[test]
fn has_no_spend_limits() {
    let agent = AgentSpec {
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        ..base()
    };
    assert_eq!(
        Codex.check(&agent),
        vec![
            Diagnostic::error(
                "codex/no-budget",
                "codex has no spend limits Escadre can set, but budget is set"
            )
            .with_fix("remove budget, or move reviewer to a provider that supports it")
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into(), "budget".into()])
        ]
    );
}

#[test]
fn refuses_a_relative_codex_home() {
    let fs = MemoryFs::new();
    assert_eq!(
        Codex.inspect(&base(), &ctx_on(&fs, &[("CODEX_HOME", "codex-home")])),
        Ok(vec![for_reviewer(
            Diagnostic::error(
                "codex/relative-home",
                "CODEX_HOME should be an absolute path (found codex-home)"
            )
            .with_fix("set CODEX_HOME to an absolute path, or unset it")
        )])
    );
    assert_eq!(
        Codex.inspect(&base(), &ctx_on(&fs, &[("CODEX_HOME", "/opt/codex")])),
        Ok(vec![])
    );
}

#[test]
fn renders_instructions_config_skills_and_trust() {
    let agent = AgentSpec {
        skills: vec![skill()],
        ..base()
    };
    let file = |label: &str, content: &str| Resource {
        channel: None,
        id: format!("file:{WS}/{label}"),
        label: label.into(),
        content: content.into(),
        uploads: Vec::new(),
    };
    assert_eq!(
        Codex.render(&agent, &host(&[])),
        Ok(vec![
            file(
                "AGENTS.md",
                "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nReview pull requests.\n"
            ),
            file(".codex/config.toml", BARE_CONFIG),
            file(".agents/skills/code-review/SKILL.md", "# Code review\n"),
            file(".agents/skills/code-review/scripts/run.sh", "echo hi\n"),
            trust(),
        ])
    );
}

#[test]
fn writes_the_model_first_and_ends_agents_md_with_one_newline() {
    let agent = AgentSpec {
        model: Some("gpt-5.5".into()),
        role: "Review.\n\n\n".into(),
        ..base()
    };
    let resources = Codex.render(&agent, &host(&[])).unwrap();
    assert!(resources[0].content.ends_with("-->\n\nReview.\n"));
    assert!(resources[1].content.starts_with(
        "# Managed by Escadre. Edit escadre.yaml instead.\n\nmodel = \"gpt-5.5\"\napproval_policy = \"on-request\"\n"
    ));
}

#[test]
fn trusts_the_workspace_in_codex_home() {
    let trust = |env: &[(&str, &str)]| {
        let resources = Codex.render(&base(), &host(env)).unwrap();
        let last = resources.last().unwrap().clone();
        (last.id, last.label)
    };
    assert_eq!(
        trust(&[("CODEX_HOME", "/opt/codex")]),
        (
            "file:/opt/codex/config.toml#projects:/home/me/agents/reviewer".to_string(),
            "/opt/codex/config.toml (trust)".to_string()
        )
    );
    assert_eq!(
        trust(&[("CODEX_HOME", "/home/me/codex-home/")]),
        (
            "file:/home/me/codex-home/config.toml#projects:/home/me/agents/reviewer".to_string(),
            "~/codex-home/config.toml (trust)".to_string()
        )
    );
    assert_eq!(
        trust(&[("CODEX_HOME", "")]),
        (
            TRUST_ID.to_string(),
            "~/.codex/config.toml (trust)".to_string()
        )
    );
}

#[test]
fn normalizes_codex_home() {
    let resources = Codex
        .render(&base(), &host(&[("CODEX_HOME", "/opt//codex/.")]))
        .unwrap();
    let trust_id = &resources.last().unwrap().id;
    assert_eq!(
        trust_id,
        "file:/opt/codex/config.toml#projects:/home/me/agents/reviewer"
    );
}

#[test]
fn percent_encodes_the_workspace_in_the_trust_id() {
    let agent = AgentSpec {
        workspace: Some("/home/me/agents/code réviseur".into()),
        ..base()
    };
    let resources = Codex.render(&agent, &host(&[])).unwrap();
    assert_eq!(
        resources.last().unwrap().id,
        "file:/home/me/.codex/config.toml#projects:/home/me/agents/code%20r%C3%A9viseur"
    );
}

#[test]
fn adds_its_trust_table_to_your_config_and_takes_it_back() {
    let fs = MemoryFs::new();
    fs.set(CONFIG, "model = \"o3\"\n");
    Codex.write(&trust(), &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], format!("model = \"o3\"\n\n{TRUST}"));
    assert_eq!(Codex.read(TRUST_ID, &ctx(&fs)), Ok(Some(TRUST.into())));

    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], "model = \"o3\"\n");
    assert_eq!(
        fs.ops(),
        [format!("write {CONFIG}"), format!("write {CONFIG}")]
    );

    fs.delete(CONFIG);
    Codex.write(&trust(), &ctx(&fs)).unwrap();
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert!(fs.files().is_empty());
    assert_eq!(Codex.read(TRUST_ID, &ctx(&fs)), Ok(None));
}

#[test]
fn creates_a_config_that_ends_with_one_newline() {
    let fs = MemoryFs::new();
    Codex.write(&trust(), &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], TRUST);
}

#[test]
fn preserves_config_bytes_exactly_on_write_then_remove() {
    let fs = MemoryFs::new();
    let yours = r#"# My Codex setup
model = "o3"

# My projects
[projects."/other"]
trust_level = "untrusted"

[mcp_servers.github]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-github"]
"#;
    fs.set(CONFIG, yours);

    Codex.write(&trust(), &ctx(&fs)).unwrap();
    assert_eq!(
        fs.files()[CONFIG],
        r#"# My Codex setup
model = "o3"

# My projects
[projects."/other"]
trust_level = "untrusted"

[projects."/home/me/agents/reviewer"]
trust_level = "trusted"

[mcp_servers.github]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-github"]
"#
    );
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], yours);
}

#[test]
fn preserves_absence_of_final_newline() {
    let fs = MemoryFs::new();
    fs.set(CONFIG, "model = \"o3\"");
    Codex.write(&trust(), &ctx(&fs)).unwrap();
    assert_eq!(
        fs.files()[CONFIG],
        format!("model = \"o3\"\n\n{}", TRUST.trim_end())
    );
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], "model = \"o3\"");
}

#[test]
fn keeps_a_projects_header_you_wrote() {
    let fs = MemoryFs::new();
    let yours = "# mine\n[projects]\n";
    fs.set(CONFIG, yours);
    Codex.write(&trust(), &ctx(&fs)).unwrap();
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], yours);
}

#[test]
fn removing_absent_table_is_a_noop() {
    let fs = MemoryFs::new();
    let yours = "model = \"o3\"\n\n[projects.\"/other\"]\ntrust_level = \"trusted\"\n";
    fs.set(CONFIG, yours);
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], yours);
    assert_eq!(fs.ops(), Vec::<String>::new());
}

#[test]
fn survives_codex_adding_tables_after_escadres() {
    let fs = MemoryFs::new();
    fs.set(CONFIG, "model = \"o3\"\n");
    Codex.write(&trust(), &ctx(&fs)).unwrap();

    // What Codex does when you trust another directory at its prompt.
    let mut doc: toml_edit::DocumentMut = fs.files()[CONFIG].parse().unwrap();
    let mut other = toml_edit::Table::new();
    other.insert("trust_level", toml_edit::value("trusted"));
    doc["projects"]
        .as_table_mut()
        .unwrap()
        .insert("/other", toml_edit::Item::Table(other));
    let codex_wrote = doc.to_string();
    assert_eq!(
        codex_wrote,
        format!("model = \"o3\"\n\n{TRUST}\n[projects.\"/other\"]\ntrust_level = \"trusted\"\n")
    );
    fs.set(CONFIG, &codex_wrote);

    Codex.write(&trust(), &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], codex_wrote);
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(
        fs.files()[CONFIG],
        "model = \"o3\"\n\n[projects.\"/other\"]\ntrust_level = \"trusted\"\n"
    );
}

#[test]
fn keeps_your_comment_above_the_trust_table_when_it_goes() {
    let fs = MemoryFs::new();
    // A line you commented out at the end of your own table, right above Escadre's.
    let yours = "[tui]\nanimations = false\n# notifications = true\n";
    fs.set(CONFIG, &format!("{yours}\n{TRUST}"));
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], yours);

    // With a table Codex added after Escadre's, your comment stays above that one.
    fs.set(
        CONFIG,
        &format!(
            "model = \"o3\"\n\n# Trusted for review:\n{TRUST}\n[projects.\"/other\"]\ntrust_level = \"trusted\"\n"
        ),
    );
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(
        fs.files()[CONFIG],
        "model = \"o3\"\n\n# Trusted for review:\n\n[projects.\"/other\"]\ntrust_level = \"trusted\"\n"
    );
}

#[test]
fn keeps_your_keys_and_tables_under_the_trust_table() {
    let fs = MemoryFs::new();
    fs.set(CONFIG, &format!("model = \"o3\"\n\n{TRUST}notify = true\n"));
    // `plan` and `apply` refuse such an entry, so only a recorded one meets `remove`.
    let codes: Vec<String> = Codex
        .inspect(&base(), &ctx(&fs))
        .unwrap()
        .into_iter()
        .map(|d| d.code)
        .collect();
    assert_eq!(codes, ["codex/trust-conflict"]);
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(
        fs.files()[CONFIG],
        "model = \"o3\"\n\n[projects.\"/home/me/agents/reviewer\"]\nnotify = true\n"
    );

    fs.set(
        CONFIG,
        &format!(
            "model = \"o3\"\n\n{TRUST}\n[projects.\"/home/me/agents/reviewer\".tools]\nlint = true\n"
        ),
    );
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(
        fs.files()[CONFIG],
        "model = \"o3\"\n\n[projects.\"/home/me/agents/reviewer\"]\n\n[projects.\"/home/me/agents/reviewer\".tools]\nlint = true\n"
    );

    // A trust level you changed (at Codex's prompt, say) is yours too.
    let untrusted = TRUST.replace("\"trusted\"", "\"untrusted\"");
    fs.set(CONFIG, &untrusted);
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[CONFIG], untrusted);
}

#[test]
fn keeps_a_line_you_uncomment_later_out_of_the_trust_table() {
    let fs = MemoryFs::new();
    fs.set(
        CONFIG,
        "[tui]\nanimations = false\n# notifications = true\n",
    );
    Codex.write(&trust(), &ctx(&fs)).unwrap();
    let uncommented = fs.files()[CONFIG].replace("# notifications", "notifications");
    assert_eq!(
        uncommented,
        format!("[tui]\nanimations = false\nnotifications = true\n\n{TRUST}")
    );
    fs.set(CONFIG, &uncommented);
    assert_eq!(Codex.inspect(&base(), &ctx(&fs)), Ok(vec![]));
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(
        fs.files()[CONFIG],
        "[tui]\nanimations = false\nnotifications = true\n"
    );
}

#[test]
fn keeps_your_trailing_comments_above_the_trust_table() {
    for (yours, written) in [
        // Options you keep commented out at the end: uncomment one later and it's still yours.
        (
            "model = \"o3\"\n\n# [tui]\n# animations = false\n",
            format!("model = \"o3\"\n\n# [tui]\n# animations = false\n\n{TRUST}"),
        ),
        (
            "# Nothing set yet.\n",
            format!("# Nothing set yet.\n\n{TRUST}"),
        ),
        (
            "model = \"o3\"\n# no final newline",
            format!("model = \"o3\"\n# no final newline\n\n{}", TRUST.trim_end()),
        ),
        // Escadre's table goes before your last table, so your comments stay at the end.
        (
            "[projects.\"/other\"]\ntrust_level = \"trusted\"\n\n[tui]\nanimations = false\n# the end\n",
            format!(
                "[projects.\"/other\"]\ntrust_level = \"trusted\"\n\n{TRUST}\n[tui]\nanimations = false\n# the end\n"
            ),
        ),
    ] {
        let fs = MemoryFs::new();
        fs.set(CONFIG, yours);
        Codex.write(&trust(), &ctx(&fs)).unwrap();
        assert_eq!(fs.files()[CONFIG], written, "write {yours}");
        Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
        assert_eq!(fs.files()[CONFIG], yours, "remove {yours}");
    }
}

#[test]
fn never_quotes_your_config_in_a_parse_error() {
    let fs = MemoryFs::new();
    let yours =
        "model = \"o3\"\nhttp_headers = { Authorization = \"Bearer sk-live-SECRET\" broken }\n";
    fs.set(CONFIG, yours);
    let refused = Some(Error::Message(
        "~/.codex/config.toml isn't valid TOML (line 2, column 58)".into(),
    ));
    assert_eq!(Codex.read(TRUST_ID, &ctx(&fs)).err(), refused);
    assert_eq!(Codex.write(&trust(), &ctx(&fs)).err(), refused);
    assert_eq!(Codex.remove(TRUST_ID, &ctx(&fs)).err(), refused);
    assert_eq!(Codex.inspect(&base(), &ctx(&fs)), Ok(vec![]));
    assert_eq!(fs.files()[CONFIG], yours);
    assert_eq!(fs.ops(), Vec::<String>::new());
}

#[test]
fn refuses_a_config_with_windows_line_endings() {
    let fs = MemoryFs::new();
    let yours = "model = \"o3\"\r\nnotes = \"\"\"x\r\ny\"\"\"\r\n\r\n[projects.\"/other\"]\r\ntrust_level = \"trusted\"\r\n";
    fs.set(CONFIG, yours);
    let refused = Err(Error::from(windows_line_endings("~/.codex/config.toml")));
    assert_eq!(Codex.write(&trust(), &ctx(&fs)), refused);
    assert_eq!(Codex.remove(TRUST_ID, &ctx(&fs)), refused);
    assert_eq!(fs.files()[CONFIG], yours);
    assert_eq!(fs.ops(), Vec::<String>::new());

    // An error from `inspect` stops `plan` and `apply` before anything is written.
    assert_eq!(
        Codex.inspect(&base(), &ctx(&fs)),
        Ok(vec![for_reviewer(windows_line_endings(
            "~/.codex/config.toml"
        ))])
    );
    fs.set("/opt/codex/config.toml", yours);
    assert_eq!(
        Codex.inspect(&base(), &ctx_on(&fs, &[("CODEX_HOME", "/opt/codex")])),
        Ok(vec![for_reviewer(windows_line_endings(
            "/opt/codex/config.toml"
        ))])
    );
}

#[test]
fn refuses_projects_written_inline_or_with_dotted_keys() {
    let trusted = Some(TRUST.to_string());
    let refused = Err(Error::from(projects_inline("~/.codex/config.toml")));
    for (yours, read) in [
        (
            "projects = { \"/home/me/agents/reviewer\" = { trust_level = \"trusted\" } }\n",
            trusted.clone(),
        ),
        (
            "projects = { \"/other\" = { trust_level = \"trusted\" } }\n",
            None,
        ),
        (
            "[projects]\n\"/home/me/agents/reviewer\" = { trust_level = \"trusted\" }\n",
            trusted.clone(),
        ),
        (
            "projects.\"/home/me/agents/reviewer\".trust_level = \"trusted\"\n",
            trusted.clone(),
        ),
        ("projects.\"/other\".trust_level = \"trusted\"\n", None),
        (
            "[projects]\n\"/home/me/agents/reviewer\".trust_level = \"trusted\"\n",
            trusted.clone(),
        ),
    ] {
        let fs = MemoryFs::new();
        fs.set(CONFIG, yours);
        assert_eq!(Codex.read(TRUST_ID, &ctx(&fs)), Ok(read), "read {yours}");
        assert_eq!(Codex.write(&trust(), &ctx(&fs)), refused, "write {yours}");
        assert_eq!(Codex.remove(TRUST_ID, &ctx(&fs)), refused, "remove {yours}");
        assert_eq!(fs.files()[CONFIG], yours);
        assert_eq!(fs.ops(), Vec::<String>::new(), "ops {yours}");
        assert_eq!(
            Codex.inspect(&base(), &ctx(&fs)),
            Ok(vec![for_reviewer(projects_inline("~/.codex/config.toml"))]),
            "inspect {yours}"
        );
    }

    // Another workspace's entry written inline under your own `[projects]` is fine.
    let fs = MemoryFs::new();
    fs.set(
        CONFIG,
        "[projects]\n\"/other\" = { trust_level = \"trusted\" }\n",
    );
    assert_eq!(Codex.inspect(&base(), &ctx(&fs)), Ok(vec![]));
}

/// Records what `remove` passes as `prune_up_to`.
#[derive(Default)]
struct RecordingFs {
    removed: Mutex<Vec<(String, Option<String>)>>,
}

impl FileSystem for RecordingFs {
    fn read(&self, _path: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _path: &str, _content: &str) -> Result<()> {
        Ok(())
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.removed
            .lock()
            .unwrap()
            .push((path.into(), prune_up_to.map(String::from)));
        Ok(())
    }
}

#[test]
fn prunes_empty_directories_only_inside_the_workspace() {
    let fs = RecordingFs::default();
    let workspaces = [
        WS,
        "/home/me/.codex/agents/x",
        "/home/me/.agents/skills/bot",
    ];
    for ws in workspaces {
        for label in [
            "AGENTS.md",
            ".codex/config.toml",
            ".agents/skills/code-review/scripts/run.sh",
        ] {
            Codex
                .remove(&format!("file:{ws}/{label}"), &ctx(&fs))
                .unwrap();
        }
    }
    let removed = fs.removed.lock().unwrap().clone();
    let expected: Vec<(String, Option<String>)> = workspaces
        .iter()
        .flat_map(|ws| {
            [
                (format!("{ws}/AGENTS.md"), None),
                (format!("{ws}/.codex/config.toml"), Some(ws.to_string())),
                (
                    format!("{ws}/.agents/skills/code-review/scripts/run.sh"),
                    Some(ws.to_string()),
                ),
            ]
        })
        .collect();
    assert_eq!(removed, expected);
}

#[test]
fn refuses_foreign_ids() {
    let fs = MemoryFs::new();
    fs.set(CONFIG, "model = \"o3\"\n");
    let table = |suffix: &str| format!("file:{CONFIG}#projects:{suffix}");
    for id in [
        "mem:/x".to_string(),
        "file:/home/me/.ssh/id_ed25519".into(),
        "file:/home/me/CLAUDE.md".into(),
        "file:relative/AGENTS.md".into(),
        "file:/AGENTS.md".into(),
        "file:/w/../../x/AGENTS.md".into(),
        "file:/home/me/ws//AGENTS.md".into(),
        "file:/home/me/ws/./AGENTS.md".into(),
        "file:/home/me/ws/.agents/skills/review".into(),
        "file:/home/me/ws/.agents/skills/x/../../../../.ssh/id_ed25519".into(),
        format!("file:{CONFIG}#escadre:reviewer"),
        format!("file:{CONFIG}#other:/w"),
        "file:/home/me/.codex/other.toml#projects:/w".into(),
        "file:relative/config.toml#projects:/w".into(),
        table("relative"),
        table("/w/../x"),
        table("/home/me/agents/%2ftest"),
        table("%2Fw"),
        table("/w%41"),
        table("/w%+1"),
        table("/w%2"),
        table("/w x"),
        table("/réviseur"),
        table("/a#b"),
    ] {
        let refused = Some(Error::Message(format!("codex doesn't manage {id}")));
        let resource = Resource {
            channel: None,
            id: id.clone(),
            label: "x".into(),
            content: "x".into(),
            uploads: Vec::new(),
        };
        assert_eq!(Codex.read(&id, &ctx(&fs)).err(), refused, "read {id}");
        assert_eq!(
            Codex.write(&resource, &ctx(&fs)).err(),
            refused,
            "write {id}"
        );
        assert_eq!(Codex.remove(&id, &ctx(&fs)).err(), refused, "remove {id}");
        assert!(!Codex.owns(&id), "owns {id}");
    }
    assert_eq!(fs.ops(), Vec::<String>::new());
}

#[test]
fn owns_every_rendered_id() {
    for workspace in [
        WS,
        "/home/me/agents/code reviewer",
        "/home/me/agents/réviseur",
        "/home/me/agents/日本",
        "/home/me/agents/100%",
        "/home/me/agents/\"q\"",
    ] {
        let bare = AgentSpec {
            workspace: Some(workspace.into()),
            ..base()
        };
        let with_skills = AgentSpec {
            skills: vec![skill()],
            ..bare.clone()
        };
        for agent in [&bare, &with_skills] {
            for env in [vec![], vec![("CODEX_HOME", "/opt/codex")]] {
                for resource in Codex.render(agent, &host(&env)).unwrap() {
                    assert!(Codex.owns(&resource.id), "owns {}", resource.id);
                }
            }
        }
    }
}

#[test]
fn passes_the_conformance_suite() {
    let with_skills = AgentSpec {
        model: Some("gpt-5.5".into()),
        skills: vec![skill()],
        ..base()
    };
    let unusual = AgentSpec {
        workspace: Some("/home/test/agents/code \"réviseur\" 日本 100%".into()),
        ..with_skills.clone()
    };
    let mut env = IndexMap::new();
    env.insert("GITHUB_TOKEN".to_string(), "${GITHUB_TOKEN}".to_string());
    let with_tools = AgentSpec {
        tools: vec![
            ToolSpec::Stdio {
                name: "github".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                env,
            },
            ToolSpec::Http {
                name: "docs".into(),
                url: "https://mcp.example.com/mcp".into(),
                headers: IndexMap::new(),
            },
        ],
        rights: Rights {
            allow: vec![
                Right::Builtin(BuiltinRight::Shell),
                Right::Mcp {
                    tool: "github".into(),
                    name: "get_pull_request".into(),
                },
            ],
            ask: vec![],
            deny: vec![Right::Mcp {
                tool: "docs".into(),
                name: "*".into(),
            }],
        },
        ..base()
    };
    // `approval_policy = "never"`, without `approvals_reviewer` (M3 spec §3).
    let never = AgentSpec {
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::Shell)],
            ask: vec![],
            deny: vec![
                Right::Builtin(BuiltinRight::FilesWrite),
                Right::Builtin(BuiltinRight::WebFetch),
                Right::Builtin(BuiltinRight::WebSearch),
            ],
        },
        ..base()
    };
    // `workspace-write` with `network_access = true`.
    let writes = AgentSpec {
        rights: Rights {
            allow: vec![
                Right::Builtin(BuiltinRight::Shell),
                Right::Builtin(BuiltinRight::FilesWrite),
                Right::Builtin(BuiltinRight::WebFetch),
            ],
            ..Rights::default()
        },
        ..base()
    };
    conformance(
        &Codex,
        &[
            Case::new("bare agent", base()),
            Case::new("with skills", with_skills),
            Case::new("with tools", with_tools),
            Case::new("codex home elsewhere", base()).on(host(&[("CODEX_HOME", "/opt/codex")])),
            Case::new("workspace with spaces, quotes and non-ASCII", unusual),
            Case::new(
                "never asks: files.write, web.fetch and web.search denied",
                never,
            ),
            Case::new("writes and fetches", writes),
        ],
    );
}
