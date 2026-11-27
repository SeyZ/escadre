//! The `pi` provider's agent, files and checks (M8 spec §7.1 to §7.3, §7.6, §7.7): §7.3's example
//! byte for byte, when each file is rendered, the model, budget and skill rows, and the ids it
//! owns.

mod common;

use std::sync::Mutex;

use common::*;
use escadre_pi::Pi;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Budget, Capabilities, Diagnostic, Error, FileSystem, ListPaths, Provider, Resource,
    Result, SkillFile, SkillSpec,
};

const SETTINGS: &str = r#"{
  "defaultProvider": "anthropic",
  "defaultModel": "claude-opus-4-6",
  "defaultTools": [
    "+bash",
    "+read",
    "+edit",
    "+write"
  ]
}
"#;

const MCP: &str = r#"{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}"
      },
      "toolExposure": {
        "merge_pull_request": "hidden"
      }
    },
    "docs": {
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${DOCS_TOKEN}"
      }
    }
  }
}
"#;

fn render(agent: &AgentSpec) -> Vec<Resource> {
    Pi.render(agent, &host()).unwrap()
}

/// `(label, id)` of each resource, in order.
fn names(resources: &[Resource]) -> Vec<(String, String)> {
    resources
        .iter()
        .map(|r| (r.label.clone(), r.id.clone()))
        .collect()
}

fn content<'a>(resources: &'a [Resource], label: &str) -> Option<&'a str> {
    resources
        .iter()
        .find(|r| r.label == label)
        .map(|r| r.content.as_str())
}

fn model_experimental() -> Diagnostic {
    Diagnostic::warning(
        "pi/experimental",
        "Escadre's pi support for model selection through defaultProvider and defaultModel is experimental",
    )
    .with_fix("check the model pi shows after apply")
    .with_agent("reviewer")
    .with_path(path(&["agents", "reviewer", "model"]))
}

#[test]
fn declares_its_name_its_home_variable_and_that_list_needs_paths() {
    assert_eq!(Pi.name(), "pi");
    assert_eq!(Pi.env(), ["PI_CODING_AGENT_DIR"]);
    assert!(Pi.env_presence().is_empty());
    assert_eq!(
        Pi.capabilities(),
        Capabilities {
            list_paths: ListPaths::Required,
            ..Capabilities::default()
        }
    );
    assert_eq!(Pi.capabilities().channels, None);
}

#[test]
fn renders_section_7_3_s_example_byte_for_byte() {
    let resources = render(&example());
    assert_eq!(
        names(&resources),
        [
            ("AGENTS.md", "file:/home/me/agents/reviewer/AGENTS.md"),
            (
                ".pi/settings.json",
                "file:/home/me/agents/reviewer/.pi/settings.json"
            ),
            (".pi/mcp.json", "file:/home/me/agents/reviewer/.pi/mcp.json"),
            (
                ".pi/skills/code-review/SKILL.md",
                "file:/home/me/agents/reviewer/.pi/skills/code-review/SKILL.md"
            ),
            (
                ".pi/skills/code-review/scripts/diff.sh",
                "file:/home/me/agents/reviewer/.pi/skills/code-review/scripts/diff.sh"
            ),
        ]
        .map(|(label, id)| (label.to_string(), id.to_string()))
    );
    assert_eq!(content(&resources, "AGENTS.md"), Some(AGENTS_MD));
    assert_eq!(content(&resources, ".pi/settings.json"), Some(SETTINGS));
    assert_eq!(content(&resources, ".pi/mcp.json"), Some(MCP));
    assert_eq!(
        content(&resources, ".pi/skills/code-review/SKILL.md"),
        Some(SKILL_MD)
    );
    assert_eq!(
        content(&resources, ".pi/skills/code-review/scripts/diff.sh"),
        Some("git diff main\n")
    );
}

#[test]
fn warns_twice_for_section_7_3_s_example_model_selection_and_a_variable_after_bearer() {
    assert_eq!(
        Pi.check(&example()),
        vec![
            model_experimental(),
            Diagnostic::warning(
                "pi/experimental",
                "Escadre's pi support for a variable after Bearer in a header (tools.docs.headers.Authorization) is experimental",
            )
            .with_fix("check that the server accepts reviewer's calls after apply")
            .with_agent("reviewer")
            .with_path(path(&["tools", "docs", "headers", "Authorization"])),
        ]
    );
}

#[test]
fn writes_the_role_in_agents_md_without_its_front_matter_and_with_one_newline() {
    let agent = AgentSpec {
        role: "You review pull requests.\n\n\n".into(),
        ..bare(runs(&[], &[], &[]))
    };
    assert_eq!(content(&render(&agent), "AGENTS.md"), Some(AGENTS_MD));
}

#[test]
fn renders_only_agents_md_without_a_model_an_allowed_built_in_tool_a_tool_or_a_skill() {
    for rights in [rights(&[], &[], &[]), rights(&[], &[], &["web.fetch"])] {
        assert_eq!(
            names(&render(&bare(rights))),
            [(
                "AGENTS.md".to_string(),
                "file:/home/me/agents/reviewer/AGENTS.md".to_string()
            )]
        );
    }
}

#[test]
fn renders_settings_with_only_the_model_when_no_built_in_tool_is_allowed() {
    let agent = AgentSpec {
        model: Some("anthropic/claude-opus-4-6".into()),
        ..bare(rights(&[], &[], &[]))
    };
    assert_eq!(
        content(&render(&agent), ".pi/settings.json"),
        Some(
            "{\n  \"defaultProvider\": \"anthropic\",\n  \"defaultModel\": \"claude-opus-4-6\"\n}\n"
        )
    );
}

#[test]
fn renders_settings_with_only_default_tools_without_a_model() {
    assert_eq!(
        content(&render(&bare(runs(&[], &[], &[]))), ".pi/settings.json"),
        Some("{\n  \"defaultTools\": [\n    \"+bash\",\n    \"+edit\",\n    \"+write\"\n  ]\n}\n")
    );
}

#[test]
fn renders_mcp_json_only_with_at_least_one_tool() {
    let without = render(&bare(runs(&[], &[], &[])));
    assert_eq!(content(&without, ".pi/mcp.json"), None);
    let with = render(&AgentSpec {
        tools: vec![docs()],
        ..bare(runs(&["docs.*"], &[], &[]))
    });
    assert_eq!(
        content(&with, ".pi/mcp.json"),
        Some(
            "{\n  \"mcpServers\": {\n    \"docs\": {\n      \"url\": \"https://mcp.example.com/mcp\",\n      \"headers\": {\n        \"Authorization\": \"Bearer ${DOCS_TOKEN}\"\n      }\n    }\n  }\n}\n"
        )
    );
}

#[test]
fn copies_every_file_of_every_skill_as_is_under_pi_skills() {
    let lint = SkillSpec {
        name: "lint".into(),
        files: vec![SkillFile {
            path: "SKILL.md".into(),
            content: "---\nname: lint\ndescription: Lint.\n---\n".into(),
        }],
    };
    let agent = AgentSpec {
        skills: vec![code_review(), lint],
        ..bare(runs(&[], &[], &[]))
    };
    let labels: Vec<String> = render(&agent).into_iter().map(|r| r.label).collect();
    assert_eq!(
        labels,
        [
            "AGENTS.md",
            ".pi/settings.json",
            ".pi/skills/code-review/SKILL.md",
            ".pi/skills/code-review/scripts/diff.sh",
            ".pi/skills/lint/SKILL.md",
        ]
    );
}

#[test]
fn needs_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..bare(runs(&[], &[], &[]))
    };
    let expected = Diagnostic::error("pi/needs-workspace", "pi needs a workspace")
        .with_fix("add workspace: ./agents/reviewer")
        .with_agent("reviewer")
        .with_path(path(&["agents", "reviewer"]));
    assert_eq!(Pi.check(&agent), vec![expected.clone()]);
    assert_eq!(Pi.render(&agent, &host()), Err(Error::from(expected)));
}

#[test]
fn has_no_spend_limits() {
    let agent = AgentSpec {
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        ..bare(runs(&[], &[], &[]))
    };
    assert_eq!(
        Pi.check(&agent),
        vec![
            Diagnostic::error(
                "pi/no-budget",
                "pi has no spend limits Escadre can set, but budget is set"
            )
            .with_fix("remove budget, or move reviewer to a provider that supports it")
            .with_agent("reviewer")
            .with_path(path(&["agents", "reviewer", "budget"]))
        ]
    );
}

#[test]
fn needs_a_model_like_provider_slash_model() {
    for model in ["opus", "anthropic/", "/claude-opus-4-6"] {
        let agent = AgentSpec {
            model: Some(model.into()),
            ..bare(runs(&[], &[], &[]))
        };
        assert_eq!(
            Pi.check(&agent),
            vec![
                Diagnostic::error(
                    "pi/model-format",
                    format!("pi needs a model like anthropic/claude-opus-4-6, not \"{model}\""),
                )
                .with_fix("use provider/model")
                .with_agent("reviewer")
                .with_path(path(&["agents", "reviewer", "model"]))
            ],
            "{model}"
        );
        assert_eq!(
            content(&render(&agent), ".pi/settings.json"),
            Some(
                "{\n  \"defaultTools\": [\n    \"+bash\",\n    \"+edit\",\n    \"+write\"\n  ]\n}\n"
            ),
            "{model}"
        );
    }
}

#[test]
fn writes_the_part_before_the_first_slash_as_default_provider_and_warns_it_is_experimental() {
    let agent = AgentSpec {
        model: Some("openrouter/anthropic/claude-opus-4-6".into()),
        ..bare(rights(&[], &[], &[]))
    };
    assert_eq!(
        content(&render(&agent), ".pi/settings.json"),
        Some(
            "{\n  \"defaultProvider\": \"openrouter\",\n  \"defaultModel\": \"anthropic/claude-opus-4-6\"\n}\n"
        )
    );
    let agent = AgentSpec {
        rights: runs(&[], &[], &[]),
        ..agent
    };
    assert_eq!(Pi.check(&agent), vec![model_experimental()]);
}

fn with_skill_md(content: &str) -> AgentSpec {
    AgentSpec {
        skills: vec![SkillSpec {
            name: "code-review".into(),
            files: vec![SkillFile {
                path: "SKILL.md".into(),
                content: content.into(),
            }],
        }],
        ..bare(runs(&[], &[], &[]))
    }
}

fn front_matter_error(message: &str, fix: &str) -> Diagnostic {
    Diagnostic::error("pi/skill-front-matter", message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(vec![
            "agents".into(),
            "reviewer".into(),
            "skills".into(),
            0.into(),
        ])
}

#[test]
fn needs_front_matter_with_a_name_and_a_description_in_every_skill() {
    assert_eq!(
        Pi.check(&with_skill_md("# Code review\n")),
        vec![front_matter_error(
            "./skills/code-review/SKILL.md has no front matter, and pi needs its name and description",
            "start it with front matter holding name: code-review and a description",
        )]
    );
    assert_eq!(
        Pi.check(&with_skill_md("---\nname: code-review\n---\n")),
        vec![front_matter_error(
            "./skills/code-review/SKILL.md has no description in its front matter, and pi needs one",
            "add description: <one line> to its front matter",
        )]
    );
    assert_eq!(
        Pi.check(&with_skill_md("---\ndescription: Review.\n---\n")),
        vec![front_matter_error(
            "./skills/code-review/SKILL.md has no name in its front matter, and pi needs one",
            "add name: code-review to its front matter",
        )]
    );
    assert_eq!(
        Pi.check(&with_skill_md(
            "---\nname: \"code-review\ndescription: x\n---\n"
        )),
        vec![front_matter_error(
            "can't read the front matter of ./skills/code-review/SKILL.md: line 2, column 7",
            "fix that line",
        )]
    );
}

#[test]
fn accepts_a_skill_named_unlike_its_folder() {
    assert_eq!(
        Pi.check(&with_skill_md(
            "---\nname: review\ndescription: Review.\n---\n"
        )),
        vec![]
    );
}

#[test]
fn owns_the_ids_of_its_four_shapes_and_nothing_else() {
    for id in [
        "file:/home/me/agents/reviewer/AGENTS.md",
        "file:/home/me/agents/reviewer/.pi/settings.json",
        "file:/home/me/agents/reviewer/.pi/mcp.json",
        "file:/home/me/agents/reviewer/.pi/skills/code-review/SKILL.md",
        "file:/home/me/agents/reviewer/.pi/skills/code-review/scripts/diff.sh",
    ] {
        assert!(Pi.owns(id), "{id}");
    }
    for id in [
        // Pi's own files and trust store, outside any workspace.
        "file:/home/me/.pi/agent/settings.json",
        "file:/home/me/.pi/agent/mcp.json",
        "file:/home/me/.pi/agent/trust.json",
        // Another shape, in the workspace.
        "file:/home/me/agents/reviewer/CLAUDE.md",
        "file:/home/me/agents/reviewer/.pi/trust.json",
        "file:/home/me/agents/reviewer/.pi/extensions/guard.ts",
        "file:/home/me/agents/reviewer/.pi/skills/SKILL.md",
        "file:/home/me/agents/reviewer/.agents/skills/code-review/SKILL.md",
        "file:/home/me/agents/reviewer/.codex/config.toml",
        "file:/home/me/.codex/config.toml#escadre:reviewer",
        // Paths that leave the workspace, or aren't file ids.
        "file:/home/me/agents/reviewer/.pi/skills/code-review/../../../../.bashrc",
        "file:/home/me/agents/reviewer/../AGENTS.md",
        "file:/home/me/agents//reviewer/AGENTS.md",
        "file:agents/reviewer/AGENTS.md",
        "file:/AGENTS.md",
        "/home/me/agents/reviewer/AGENTS.md",
    ] {
        assert!(!Pi.owns(id), "{id}");
    }
}

#[test]
fn reads_writes_and_removes_its_files_through_the_file_system() {
    let fs = MemoryFs::new();
    let ctx = ctx(&fs);
    for resource in render(&example()) {
        Pi.write(&resource, &ctx).unwrap();
        assert_eq!(
            Pi.read(&resource.id, &ctx).unwrap().as_deref(),
            Some(resource.content.as_str())
        );
        Pi.remove(&resource.id, &ctx).unwrap();
        assert_eq!(Pi.read(&resource.id, &ctx).unwrap(), None);
    }
    assert_eq!(
        fs.ops().first().map(String::as_str),
        Some("write /home/me/agents/reviewer/AGENTS.md")
    );
}

#[test]
fn refuses_an_id_it_does_not_manage() {
    let fs = MemoryFs::new();
    let ctx = ctx(&fs);
    let id = "file:/home/me/.pi/agent/settings.json";
    let refusal = Err(Error::Message(format!("pi doesn't manage {id}")));
    assert_eq!(Pi.read(id, &ctx), refusal);
    let resource = Resource {
        id: id.into(),
        label: "settings.json".into(),
        content: "{}\n".into(),
        channel: None,
        uploads: vec![],
    };
    assert_eq!(Pi.write(&resource, &ctx), refusal.clone().map(|_| ()));
    assert_eq!(Pi.remove(id, &ctx), refusal.map(|_| ()));
    assert!(fs.ops().is_empty());
}

/// Records each `remove` with how far it prunes.
#[derive(Default)]
struct Pruning(Mutex<Vec<(String, Option<String>)>>);

impl FileSystem for Pruning {
    fn read(&self, _path: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _path: &str, _content: &str) -> Result<()> {
        Ok(())
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.0
            .lock()
            .unwrap()
            .push((path.into(), prune_up_to.map(String::from)));
        Ok(())
    }
}

#[test]
fn prunes_up_to_the_workspace_below_pi_and_not_for_agents_md() {
    let fs = Pruning::default();
    let ctx = ctx(&fs);
    for resource in render(&example()) {
        Pi.remove(&resource.id, &ctx).unwrap();
    }
    let w = Some(W.to_string());
    assert_eq!(
        *fs.0.lock().unwrap(),
        [
            ("/home/me/agents/reviewer/AGENTS.md".to_string(), None),
            (
                "/home/me/agents/reviewer/.pi/settings.json".to_string(),
                w.clone()
            ),
            (
                "/home/me/agents/reviewer/.pi/mcp.json".to_string(),
                w.clone()
            ),
            (
                "/home/me/agents/reviewer/.pi/skills/code-review/SKILL.md".to_string(),
                w.clone()
            ),
            (
                "/home/me/agents/reviewer/.pi/skills/code-review/scripts/diff.sh".to_string(),
                w
            ),
        ]
    );
}

#[test]
fn refuses_a_model_with_whitespace_in_either_part() {
    for model in [
        "anthropic/claude opus",
        "anthropic /claude-opus-4-6",
        " anthropic/claude-opus-4-6",
        "anthropic/claude-opus-4-6 ",
    ] {
        let agent = AgentSpec {
            model: Some(model.into()),
            ..bare(rights(&[], &[], &[]))
        };
        assert_eq!(
            Pi.check(&agent),
            vec![
                Diagnostic::error(
                    "pi/model-format",
                    format!("pi needs a model like anthropic/claude-opus-4-6, not \"{model}\""),
                )
                .with_fix("use provider/model")
                .with_agent("reviewer")
                .with_path(path(&["agents", "reviewer", "model"])),
                Diagnostic::error(
                    "pi/unlisted",
                    "escadre.yaml doesn't list shell for reviewer, and pi would run it without asking"
                )
                .with_fix("add shell to allow, or move reviewer to a provider that can ask before it")
                .with_agent("reviewer")
                .with_path(path(&["agents", "reviewer", "rights"])),
                Diagnostic::error(
                    "pi/unlisted",
                    "escadre.yaml doesn't list files.write for reviewer, and pi would run it without asking"
                )
                .with_fix(
                    "add files.write to allow, or move reviewer to a provider that can ask before it"
                )
                .with_agent("reviewer")
                .with_path(path(&["agents", "reviewer", "rights"])),
            ],
            "{model}"
        );
        assert_eq!(
            content(&render(&agent), ".pi/settings.json"),
            None,
            "{model}"
        );
    }
}

#[test]
fn never_quotes_a_model_that_looks_like_a_secret() {
    let agent = AgentSpec {
        model: Some("ghp_abcdefghijklmnopqrstuvwxyz0123456789".into()),
        ..bare(runs(&[], &[], &[]))
    };
    let found = Pi.check(&agent);
    assert_eq!(
        found,
        vec![
            Diagnostic::error(
                "pi/model-format",
                "pi needs a model like anthropic/claude-opus-4-6, not the one escadre.yaml sets (it looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("use provider/model")
            .with_agent("reviewer")
            .with_path(path(&["agents", "reviewer", "model"]))
        ]
    );
    assert!(!format!("{found:?}").contains("ghp_"));
}
