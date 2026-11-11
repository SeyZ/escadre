use std::collections::BTreeMap;
use std::sync::Mutex;

use escadre_codex::Codex;
use escadre_provider::testing::{Case, MemoryFs, conformance};
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Diagnostic, Error, FileSystem, HostInfo, Provider,
    ProviderContext, Resource, Result, Right, Rights, SkillFile, SkillSpec,
};

const WS: &str = "/home/me/agents/reviewer";
const TRUST_ID: &str = "file:/home/me/.codex/config.toml#escadre:reviewer";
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
            "file:/opt/codex/config.toml#escadre:reviewer".to_string(),
            "/opt/codex/config.toml (trust)".to_string()
        )
    );
    assert_eq!(
        trust(&[("CODEX_HOME", "/home/me/codex-home/")]),
        (
            "file:/home/me/codex-home/config.toml#escadre:reviewer".to_string(),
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
fn adds_its_trust_block_to_your_config_and_takes_it_back() {
    let fs = MemoryFs::new();
    let config = "/home/me/.codex/config.toml";
    fs.set(config, "model = \"o3\"\n");
    let trust = Resource {
        id: TRUST_ID.into(),
        label: "~/.codex/config.toml (trust)".into(),
        content: TRUST.into(),
    };
    Codex.write(&trust, &ctx(&fs)).unwrap();
    assert_eq!(
        fs.files()[config],
        format!("model = \"o3\"\n\n# BEGIN escadre:reviewer\n{TRUST}# END escadre:reviewer\n")
    );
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
fn reports_a_trust_block_without_an_end_line() {
    let fs = MemoryFs::new();
    fs.set(
        "/home/me/.codex/config.toml",
        "# BEGIN escadre:reviewer\n[projects.\"/x\"]\n",
    );
    assert_eq!(
        Codex.read(TRUST_ID, &ctx(&fs)),
        Err(Error::Message(
            "reviewer block in this file has no END line".into()
        ))
    );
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
    for ws in [WS, "/home/me/.codex/agents/x"] {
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
    let expected: Vec<(String, Option<String>)> = [WS, "/home/me/.codex/agents/x"]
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
    assert_eq!(
        Codex.read("mem:/x", &ctx(&fs)),
        Err(Error::Message("codex doesn't manage mem:/x".into()))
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
