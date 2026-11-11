use std::collections::BTreeMap;
use std::sync::Mutex;

use escadre_codex::Codex;
use escadre_provider::testing::{Case, MemoryFs, conformance};
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Diagnostic, Error, FileSystem, HostInfo, Provider,
    ProviderContext, Resource, Result, Right, Rights, SkillFile, SkillSpec,
};

const WS: &str = "/home/me/agents/reviewer";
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
    ProviderContext {
        fs,
        home: "/home/me".into(),
        env: BTreeMap::new(),
    }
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
                "codex has no spend limits, but budget is set"
            )
            .with_fix("remove budget, or move reviewer to a provider that supports it")
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into(), "budget".into()])
        ]
    );
}

#[test]
fn refuses_a_relative_codex_home() {
    let ctx_rel = ProviderContext {
        fs: &MemoryFs::new(),
        home: "/home/me".into(),
        env: vec![("CODEX_HOME".into(), "codex-home".into())]
            .into_iter()
            .collect(),
    };
    let ctx_abs = ProviderContext {
        fs: &MemoryFs::new(),
        home: "/home/me".into(),
        env: vec![("CODEX_HOME".into(), "/opt/codex".into())]
            .into_iter()
            .collect(),
    };
    assert_eq!(
        Codex.inspect(&base(), &ctx_rel),
        Ok(vec![
            Diagnostic::error(
                "codex/relative-home",
                "CODEX_HOME should be an absolute path (found codex-home)"
            )
            .with_fix("set CODEX_HOME to an absolute path, or unset it")
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into()])
        ])
    );
    assert_eq!(Codex.inspect(&base(), &ctx_abs), Ok(vec![]));
}

#[test]
fn renders_instructions_config_skills_and_trust() {
    let agent = AgentSpec {
        skills: vec![skill()],
        ..base()
    };
    let file = |label: &str, content: &str| Resource {
        id: format!("file:{WS}/{label}"),
        label: label.into(),
        content: content.into(),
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
            Resource {
                id: TRUST_ID.into(),
                label: "~/.codex/config.toml (trust)".into(),
                content: TRUST.into(),
            },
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
fn adds_its_trust_table_to_your_config_and_takes_it_back() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    fs.set(config, "model = \"o3\"\n");
    let trust = Resource {
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
    };
    Codex.write(&trust, &ctx(&fs)).unwrap();
    let written = &fs.files()[config];
    assert!(written.starts_with("model = \"o3\"\n"));
    assert!(written.contains("[projects.\"/home/me/agents/reviewer\"]"));
    assert!(written.contains("trust_level = \"trusted\""));

    assert_eq!(Codex.read(TRUST_ID, &ctx(&fs)), Ok(Some(TRUST.into())));

    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[config], "model = \"o3\"\n");
    assert_eq!(
        fs.ops(),
        [format!("write {config}"), format!("write {config}")]
    );

    fs.delete(config);
    Codex.write(&trust, &ctx(&fs)).unwrap();
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert!(fs.files().is_empty());
    assert_eq!(Codex.read(TRUST_ID, &ctx(&fs)), Ok(None));
}

#[test]
fn preserves_your_config_with_comments_and_other_tables() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    let user_config = r#"# My Codex config
model = "o3"

# Other project
[projects."/other"]
trust_level = "untrusted"

[mcp_servers.github]
command = "npx"
"#;
    fs.set(config, user_config);

    let trust = Resource {
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
    };

    Codex.write(&trust, &ctx(&fs)).unwrap();
    let written = &fs.files()[config];

    // Check that user content is preserved
    assert!(written.contains("# My Codex config"));
    assert!(written.contains("model = \"o3\""));
    assert!(written.contains("[projects.\"/other\"]"));
    assert!(written.contains("[mcp_servers.github]"));
    assert!(written.contains("command = \"npx\""));
    assert!(written.contains("[projects.\"/home/me/agents/reviewer\"]"));
    assert!(written.contains("trust_level = \"trusted\""));

    // Remove should restore original (minus our table)
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    let after_remove = &fs.files()[config];
    assert!(after_remove.contains("# My Codex config"));
    assert!(after_remove.contains("[projects.\"/other\"]"));
    assert!(!after_remove.contains("[projects.\"/home/me/agents/reviewer\"]"));
}

#[test]
fn survives_codex_adding_tables_after_escadres() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    fs.set(config, "model = \"o3\"\n");

    let trust = Resource {
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
    };

    Codex.write(&trust, &ctx(&fs)).unwrap();

    // Simulate Codex adding another table (what would happen with toml_edit append)
    let mut doc: toml_edit::DocumentMut = fs.files()[config].parse().unwrap();
    let projects = doc["projects"].as_table_mut().unwrap();
    let mut new_table = toml_edit::Table::new();
    new_table.insert("trust_level", toml_edit::value("trusted"));
    projects.insert("/other", toml_edit::Item::Table(new_table));
    fs.set(config, &doc.to_string());

    // Escadre rewrite should preserve the other table
    Codex.write(&trust, &ctx(&fs)).unwrap();
    let rewritten = &fs.files()[config];
    assert!(rewritten.contains("[projects.\"/home/me/agents/reviewer\"]"));
    assert!(rewritten.contains("[projects.\"/other\"]"));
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
    for ws in [
        WS,
        "/home/me/.codex/agents/x",
        "/home/me/.agents/skills/bot",
    ] {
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
    let expected: Vec<(String, Option<String>)> = [
        WS,
        "/home/me/.codex/agents/x",
        "/home/me/.agents/skills/bot",
    ]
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
    for id in [
        "file:/home/me/.ssh/id_ed25519",
        "file:/home/me/CLAUDE.md",
        "file:relative/x",
        "file:/w/../../x/AGENTS.md",
        "file:/home/me/.codex/config.toml#other:reviewer",
        "file:/home/me/.codex/other.toml#projects:/w",
        "mem:/x",
    ] {
        assert_eq!(
            Codex.read(id, &ctx(&MemoryFs::new())),
            Err(Error::Message(format!("codex doesn't manage {id}")))
        );
        assert!(!Codex.owns(id));
    }
}

#[test]
fn owns_every_rendered_id() {
    let with_skills = AgentSpec {
        skills: vec![skill()],
        ..base()
    };
    for agent in [&base(), &with_skills] {
        for env in [vec![], vec![("CODEX_HOME", "/opt/codex")]] {
            let resources = Codex.render(agent, &host(&env)).unwrap();
            for resource in resources {
                assert!(
                    Codex.owns(&resource.id),
                    "Codex should own rendered id: {}",
                    resource.id
                );
            }
        }
    }
}

#[test]
fn handles_workspace_paths_with_special_characters() {
    let agent = AgentSpec {
        workspace: Some("/home/me/agents/#test".into()),
        ..base()
    };
    let resources = Codex.render(&agent, &host(&[])).unwrap();
    let trust = resources.last().unwrap();
    assert_eq!(
        trust.id,
        "file:/home/me/.codex/config.toml#projects:/home/me/agents/%23test"
    );
    assert!(Codex.owns(&trust.id));

    // Write and read should work
    let fs = MemoryFs::new();
    Codex.write(trust, &ctx(&fs)).unwrap();
    assert_eq!(
        Codex.read(&trust.id, &ctx(&fs)),
        Ok(Some(
            "[projects.\"/home/me/agents/#test\"]\ntrust_level = \"trusted\"\n".into()
        ))
    );
}

#[test]
fn passes_the_conformance_suite() {
    let with_skills = AgentSpec {
        model: Some("gpt-5.5".into()),
        skills: vec![skill()],
        ..base()
    };
    conformance(
        &Codex,
        &[
            Case::new("bare agent", base()),
            Case::new("with skills", with_skills),
            Case::new("codex home elsewhere", base()).on(host(&[("CODEX_HOME", "/opt/codex")])),
        ],
    );
}

#[test]
fn preserves_config_bytes_exactly_on_write_then_remove() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    let realistic_config = r#"# My Codex setup
model = "o3"

# My projects
[projects."/other"]
trust_level = "untrusted"

[mcp_servers.github]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-github"]
"#;
    fs.set(config, realistic_config);

    let trust = Resource {
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
    };

    Codex.write(&trust, &ctx(&fs)).unwrap();
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();

    // Should match original exactly
    assert_eq!(fs.files()[config], realistic_config);
}

#[test]
fn preserves_crlf_line_endings() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    let crlf_config =
        "model = \"o3\"\r\n\r\n[projects.\"/other\"]\r\ntrust_level = \"untrusted\"\r\n";
    fs.set(config, crlf_config);

    let trust = Resource {
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
    };

    Codex.write(&trust, &ctx(&fs)).unwrap();
    let written = &fs.files()[config];
    // Should still have CRLF
    assert!(written.contains("\r\n"));
    assert!(!written.contains("\n\n")); // No bare LF

    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[config], crlf_config);
}

#[test]
fn preserves_absence_of_final_newline() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    let no_newline = "model = \"o3\"";
    fs.set(config, no_newline);

    let trust = Resource {
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
    };

    Codex.write(&trust, &ctx(&fs)).unwrap();
    let written = &fs.files()[config];
    assert!(!written.ends_with('\n'), "should not add final newline");

    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();
    assert_eq!(fs.files()[config], no_newline);
}

#[test]
fn removing_absent_table_is_a_noop() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    let original = "model = \"o3\"\r\n\r\n[projects.\"/other\"]\r\ntrust_level = \"trusted\"\r\n";
    fs.set(config, original);

    // Remove a table that doesn't exist
    Codex.remove(TRUST_ID, &ctx(&fs)).unwrap();

    // Should be unchanged, including no filesystem ops
    assert_eq!(fs.files()[config], original);
    assert!(fs.ops().is_empty(), "should not write when nothing removed");
}

#[test]
fn refuses_inline_projects_root() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    fs.set(
        config,
        "projects = { \"/w\" = { trust_level = \"trusted\" } }\n",
    );

    let trust = Resource {
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
    };

    assert_eq!(
        Codex.write(&trust, &ctx(&fs)),
        Err(Error::from(Diagnostic::error(
            "codex/trust-inline",
            "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely"
        )
        .with_fix("rewrite it with [projects.\"<W>\"] tables")))
    );

    assert_eq!(
        Codex.read(TRUST_ID, &ctx(&fs)),
        Err(Error::from(Diagnostic::error(
            "codex/trust-inline",
            "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely"
        )
        .with_fix("rewrite it with [projects.\"<W>\"] tables")))
    );
}

#[test]
fn refuses_inline_workspace_entry() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    fs.set(
        config,
        "[projects]\n\"/home/me/agents/reviewer\" = { trust_level = \"trusted\" }\n",
    );

    let trust = Resource {
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
    };

    assert_eq!(
        Codex.write(&trust, &ctx(&fs)),
        Err(Error::from(Diagnostic::error(
            "codex/trust-inline",
            "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely"
        )
        .with_fix("rewrite it with [projects.\"<W>\"] tables")))
    );

    // Read should also detect and error
    assert_eq!(
        Codex.read(TRUST_ID, &ctx(&fs)),
        Err(Error::from(Diagnostic::error(
            "codex/trust-inline",
            "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely"
        )
        .with_fix("rewrite it with [projects.\"<W>\"] tables")))
    );
}

#[test]
fn handles_workspace_containing_hash_projects() {
    // Workspace path containing "#projects:" should still work
    let agent = AgentSpec {
        workspace: Some("/home/me/agents/#projects:test".into()),
        ..base()
    };
    let resources = Codex.render(&agent, &host(&[])).unwrap();
    let trust = resources.last().unwrap();

    // Should use the LAST # to split
    assert_eq!(
        trust.id,
        "file:/home/me/.codex/config.toml#projects:/home/me/agents/%23projects%3Atest"
    );
    assert!(Codex.owns(&trust.id));

    // Write and read should work
    let fs = MemoryFs::new();
    Codex.write(trust, &ctx(&fs)).unwrap();
    assert_eq!(
        Codex.read(&trust.id, &ctx(&fs)),
        Ok(Some(
            "[projects.\"/home/me/agents/#projects:test\"]\ntrust_level = \"trusted\"\n".into()
        ))
    );
}

#[test]
fn refuses_non_canonical_encoding() {
    // Lowercase hex should be refused
    assert!(!Codex.owns("file:/home/me/.codex/config.toml#projects:/home/me/agents/%2ftest"));

    // Raw `/` in encoded part is non-canonical if it should have been encoded
    assert!(!Codex.owns("file:/home/me/.codex/config.toml#projects:/w#x"));

    // But proper encoding should work
    assert!(Codex.owns("file:/home/me/.codex/config.toml#projects:/home/me/agents/test"));
}

#[test]
fn refuses_skill_file_without_path() {
    // A skill directory without a file path should be refused
    assert!(!Codex.owns("file:/home/me/agents/reviewer/.agents/skills/foo"));
}
