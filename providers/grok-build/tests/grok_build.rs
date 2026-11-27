//! A `grok-build` agent and its files (M8 spec §9.1 to §9.3 and §9.6): what `check` and `render`
//! give for the §2.8 agent, and the ids `owns`, `read`, `write` and `remove` accept.

mod common;

use std::collections::BTreeMap;
use std::sync::Mutex;

use escadre_grok_build::GrokBuild;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Budget, Capabilities, Error, FileSystem, ListPaths, Provider, ProviderContext,
    Result, SkillFile, SkillSpec,
};

use common::*;

/// §9.3's example: tools `[github, docs]`, `files.read`, `web.search` and
/// `github.get_pull_request` allowed, `github.add_issue_comment` asked,
/// `github.merge_pull_request` denied.
const EXAMPLE_CONFIG: &str = r#"# Managed by Escadre. Edit escadre.yaml instead.

[permission]
allow = ["MCPTool(github__get_pull_request)"]
ask = ["MCPTool(github__add_issue_comment)"]
deny = ["MCPTool(github__merge_pull_request)"]

[mcp_servers.github]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-github"]
env = { GITHUB_PERSONAL_ACCESS_TOKEN = "${GITHUB_TOKEN}" }

[mcp_servers.docs]
url = "https://mcp.example.com/mcp"
headers = { Authorization = "Bearer ${DOCS_TOKEN}" }
"#;

const AGENTS_MD: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n";

fn ctx(fs: &dyn FileSystem) -> ProviderContext<'_> {
    ProviderContext {
        fs,
        home: "/home/me".into(),
        env: BTreeMap::new(),
        env_present: Default::default(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    }
}

#[test]
fn declares_its_name_environment_and_that_list_needs_paths() {
    assert_eq!(GrokBuild.name(), "grok-build");
    assert_eq!(GrokBuild.env(), ["GROK_HOME", "GROK_SANDBOX"]);
    assert_eq!(
        GrokBuild.env_presence(),
        ["GROK_CONFIG", "GROK_CONFIG_PATH"]
    );
    assert_eq!(
        GrokBuild.capabilities(),
        Capabilities {
            channels: None,
            list_paths: ListPaths::Required,
        }
    );
}

#[test]
fn renders_the_section_example_byte_for_byte() {
    assert_eq!(
        GrokBuild.render(&example(), &host()),
        Ok(vec![
            file("AGENTS.md", AGENTS_MD),
            file(".grok/config.toml", EXAMPLE_CONFIG),
            file(".grok/skills/code-review/SKILL.md", SKILL_MD),
        ])
    );
}

#[test]
fn validates_the_section_example_without_a_diagnostic() {
    assert_eq!(GrokBuild.check(&example()), vec![]);
}

#[test]
fn needs_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..example()
    };
    assert_eq!(
        GrokBuild.check(&agent),
        vec![error(
            "grok-build/needs-workspace",
            "grok-build needs a workspace",
            "add workspace: ./agents/reviewer",
            &[],
        )]
    );
}

#[test]
fn refuses_to_render_without_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..example()
    };
    assert_eq!(
        GrokBuild.render(&agent, &host()),
        Err(Error::from(error(
            "grok-build/needs-workspace",
            "grok-build needs a workspace",
            "add workspace: ./agents/reviewer",
            &[],
        )))
    );
}

#[test]
fn has_no_spend_limits_escadre_can_set() {
    let agent = AgentSpec {
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        ..example()
    };
    assert_eq!(
        GrokBuild.check(&agent),
        vec![error(
            "grok-build/no-budget",
            "grok-build has no spend limits Escadre can set, but budget is set",
            "remove budget, or move reviewer to a provider that supports it",
            &["budget"],
        )]
    );
}

#[test]
fn reads_its_model_from_your_own_settings() {
    let agent = AgentSpec {
        model: Some("grok-4".into()),
        ..example()
    };
    assert_eq!(
        GrokBuild.check(&agent),
        vec![error(
            "grok-build/no-model",
            "grok-build reads its model from your own settings, so Escadre can't set one for reviewer",
            "remove model, and pick it when you start grok, for example grok -m <model>",
            &["model"],
        )]
    );
}

#[test]
fn reports_the_workspace_then_the_budget_then_the_model() {
    let agent = AgentSpec {
        workspace: None,
        model: Some("grok-4".into()),
        budget: Some(Budget {
            amount: 5.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        ..example()
    };
    let codes: Vec<String> = GrokBuild
        .check(&agent)
        .into_iter()
        .map(|d| d.code)
        .collect();
    assert_eq!(
        codes,
        [
            "grok-build/needs-workspace",
            "grok-build/no-budget",
            "grok-build/no-model"
        ]
    );
}

#[test]
fn writes_only_agents_md_when_there_is_no_rule_and_no_tool() {
    let minimal = agent(&["files.read", "web.search"], &[], &[]);
    assert_eq!(GrokBuild.check(&minimal), vec![]);
    assert_eq!(
        GrokBuild.render(&minimal, &host()),
        Ok(vec![file("AGENTS.md", AGENTS_MD)])
    );
}

#[test]
fn writes_the_config_for_one_rule_or_one_tool() {
    let rule = agent(&["shell", "web.search"], &[], &[]);
    assert_eq!(
        config(&rule).as_deref(),
        Some(
            "# Managed by Escadre. Edit escadre.yaml instead.\n\n[permission]\nallow = [\"Bash\"]\n"
        )
    );
    let tool = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![http("docs", "https://mcp.example.com/mcp", &[])],
    );
    assert_eq!(
        config(&tool).as_deref(),
        Some(
            "# Managed by Escadre. Edit escadre.yaml instead.\n\n[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp\"\n"
        )
    );
}

#[test]
fn ends_agents_md_with_exactly_one_newline() {
    let agent = AgentSpec {
        role: "You review pull requests.\n\n\n".into(),
        ..agent(&["web.search"], &[], &[])
    };
    let resources = GrokBuild.render(&agent, &host()).unwrap();
    assert_eq!(resources[0].content, AGENTS_MD);
}

#[test]
fn copies_skills_as_they_are_without_checking_their_front_matter() {
    let skills = vec![
        SkillSpec {
            name: "lint".into(),
            files: vec![
                SkillFile {
                    path: "SKILL.md".into(),
                    content: "Run the linter.".into(),
                },
                SkillFile {
                    path: "scripts/lint.sh".into(),
                    content: "cargo clippy\n".into(),
                },
            ],
        },
        code_review(),
    ];
    let agent = AgentSpec {
        skills,
        ..agent(&["web.search"], &[], &[])
    };
    assert_eq!(GrokBuild.check(&agent), vec![]);
    assert_eq!(
        GrokBuild.render(&agent, &host()),
        Ok(vec![
            file("AGENTS.md", AGENTS_MD),
            file(".grok/skills/lint/SKILL.md", "Run the linter."),
            file(".grok/skills/lint/scripts/lint.sh", "cargo clippy\n"),
            file(".grok/skills/code-review/SKILL.md", SKILL_MD),
        ])
    );
}

#[test]
fn owns_every_shape_it_writes() {
    for id in [
        "file:/home/me/agents/reviewer/AGENTS.md",
        "file:/home/me/agents/reviewer/.grok/config.toml",
        "file:/home/me/agents/reviewer/.grok/skills/code-review/SKILL.md",
        "file:/home/me/agents/reviewer/.grok/skills/code-review/scripts/run.sh",
    ] {
        assert!(GrokBuild.owns(id), "{id}");
    }
}

#[test]
fn owns_no_id_outside_a_workspace_or_of_another_shape() {
    for id in [
        "/home/me/agents/reviewer/AGENTS.md",
        "file:AGENTS.md",
        "file:/AGENTS.md",
        "file:/home/me/agents/reviewer/../AGENTS.md",
        "file:/home/me/agents/./reviewer/AGENTS.md",
        "file://home/me/agents/reviewer/AGENTS.md",
        "file:/home/me/agents/reviewer/agents.md",
        "file:/home/me/agents/reviewer/CLAUDE.md",
        "file:/home/me/agents/reviewer/.grok/config.json",
        "file:/home/me/agents/reviewer/.grok/agents/reviewer.md",
        "file:/home/me/agents/reviewer/.grok/skills/SKILL.md",
        "file:/home/me/agents/reviewer/.grok/skills/code-review",
        "file:/home/me/agents/reviewer/.agents/skills/code-review/SKILL.md",
        "file:/home/me/agents/reviewer/.codex/config.toml",
        "file:/home/me/.codex/config.toml#escadre:reviewer",
        "api://ANTHROPIC_API_KEY/agents/reviewer",
    ] {
        assert!(!GrokBuild.owns(id), "{id}");
    }
}

#[test]
fn reads_back_what_it_writes_and_removes_it() {
    let fs = MemoryFs::new();
    let resources = GrokBuild.render(&example(), &host()).unwrap();
    for resource in &resources {
        GrokBuild.write(resource, &ctx(&fs)).unwrap();
    }
    assert_eq!(
        fs.files().keys().cloned().collect::<Vec<_>>(),
        [
            format!("{W}/.grok/config.toml"),
            format!("{W}/.grok/skills/code-review/SKILL.md"),
            format!("{W}/AGENTS.md"),
        ]
    );
    for resource in &resources {
        assert_eq!(
            GrokBuild.read(&resource.id, &ctx(&fs)),
            Ok(Some(resource.content.clone()))
        );
        GrokBuild.remove(&resource.id, &ctx(&fs)).unwrap();
        assert_eq!(GrokBuild.read(&resource.id, &ctx(&fs)), Ok(None));
    }
    assert!(fs.files().is_empty());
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
    for label in [
        "AGENTS.md",
        ".grok/config.toml",
        ".grok/skills/code-review/SKILL.md",
        ".grok/skills/code-review/scripts/run.sh",
    ] {
        GrokBuild
            .remove(&format!("file:{W}/{label}"), &ctx(&fs))
            .unwrap();
    }
    let w = Some(W.to_string());
    assert_eq!(
        fs.removed.lock().unwrap().clone(),
        [
            (format!("{W}/AGENTS.md"), None),
            (format!("{W}/.grok/config.toml"), w.clone()),
            (format!("{W}/.grok/skills/code-review/SKILL.md"), w.clone()),
            (format!("{W}/.grok/skills/code-review/scripts/run.sh"), w),
        ]
    );
}

#[test]
fn refuses_ids_it_does_not_manage() {
    let fs = MemoryFs::new();
    let id = "file:/home/me/.grok/config.toml#escadre:reviewer";
    let refused = Err(Error::Message(format!("grok-build doesn't manage {id}")));
    assert_eq!(GrokBuild.read(id, &ctx(&fs)), refused);
    let mut resource = file("AGENTS.md", AGENTS_MD);
    resource.id = id.into();
    assert_eq!(
        GrokBuild.write(&resource, &ctx(&fs)),
        refused.clone().map(|_| ())
    );
    assert_eq!(GrokBuild.remove(id, &ctx(&fs)), refused.map(|_| ()));
    assert!(fs.ops().is_empty());
}
