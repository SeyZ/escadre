//! The kimi provider (M8 spec §8.1 to §8.3, §8.7's apply note): what it declares, §8.3's example
//! byte for byte, and how its files are written, read, removed and owned.

mod common;

use std::sync::Mutex;

use common::*;
use escadre_kimi::Kimi;
use escadre_provider::testing::{MemoryFs, Mode};
use escadre_provider::{
    AgentSpec, Capabilities, ChangeAction, Diagnostic, Error, FileSystem, ListPaths, Provider,
    Resource, Result,
};

/// §8.3's `W/.kimi-code/agents/reviewer.md`.
const AGENT_FILE: &str = r#"---
name: reviewer
description: "Managed by Escadre. Edit escadre.yaml instead."
tools: ["Read", "Grep", "Glob", "ReadMediaFile", "Write", "Edit", "mcp__github__*", "mcp__docs__*"]
disallowedTools: ["Bash", "FetchURL", "WebSearch", "mcp__github__merge*pull*request"]
subagents: []
---

You review pull requests.
"#;

/// §8.3's `W/.kimi-code/mcp.json` after `apply`.
const MCP_JSON: &str = r#"{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "ghp_example123"
      }
    },
    "docs": {
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer docs-example-456"
      }
    }
  }
}
"#;

const GITIGNORE: &str = "# Managed by Escadre. Edit escadre.yaml instead.\nmcp.json\n";

fn file(label: &str, content: &str) -> Resource {
    Resource {
        id: format!("file:{W}/{label}"),
        label: label.into(),
        content: content.into(),
        channel: None,
        uploads: Vec::new(),
    }
}

#[test]
fn declares_its_name_its_environment_and_that_list_needs_paths() {
    assert_eq!(Kimi.name(), "kimi");
    assert_eq!(Kimi.env(), ["KIMI_CODE_HOME"]);
    assert!(Kimi.env_presence().is_empty());
    assert_eq!(
        Kimi.capabilities(),
        Capabilities {
            channels: None,
            list_paths: ListPaths::Required,
        }
    );
}

#[test]
fn renders_section_8_3_s_agent_file_mcp_json_and_gitignore_byte_for_byte() {
    assert_eq!(
        render(&with_values(example())),
        vec![
            file(".kimi-code/agents/reviewer.md", AGENT_FILE),
            file(".kimi-code/mcp.json", MCP_JSON),
            file(".kimi-code/.gitignore", GITIGNORE),
            file(".kimi-code/skills/code-review/SKILL.md", SKILL_MD),
        ]
    );
}

#[test]
fn hashes_the_placeholder_render_which_holds_the_variables() {
    let placeholders = MCP_JSON
        .replace("ghp_example123", "${GITHUB_TOKEN}")
        .replace("docs-example-456", "${DOCS_TOKEN}");
    assert_eq!(
        content(&with_placeholders(example()), ".kimi-code/mcp.json").unwrap(),
        placeholders
    );
    // With no value at all (`check` and `materializes` time), the variables stay as written.
    assert_eq!(
        content(&example(), ".kimi-code/mcp.json").unwrap(),
        placeholders
    );
}

#[test]
fn materializes_the_variables_of_written_servers() {
    assert_eq!(
        Kimi.materializes(&example()),
        ["GITHUB_TOKEN", "DOCS_TOKEN"]
    );
}

#[test]
fn validate_warns_twice_for_section_8_3_s_example() {
    assert_eq!(
        Kimi.check(&example()),
        vec![reviewer_started(), project_skills()]
    );
}

#[test]
fn writes_neither_mcp_json_nor_gitignore_without_a_written_server() {
    let labels =
        |agent: &AgentSpec| -> Vec<String> { render(agent).into_iter().map(|r| r.label).collect() };
    assert_eq!(labels(&minimal()), [".kimi-code/agents/reviewer.md"]);
    // No rights: both servers are left out, the skill stays.
    assert_eq!(
        labels(&reviewer()),
        [
            ".kimi-code/agents/reviewer.md",
            ".kimi-code/skills/code-review/SKILL.md"
        ]
    );
}

#[test]
fn copies_every_skill_file_as_is() {
    let mut code_review = skill();
    code_review.files.push(escadre_provider::SkillFile {
        path: "scripts/run.sh".into(),
        content: "echo hi\n".into(),
    });
    let mut lint = skill_with("---\nname: lint\ndescription: Lint.\n---\n");
    lint.name = "lint".into();
    let agent = AgentSpec {
        skills: vec![code_review, lint],
        ..minimal()
    };
    let skills: Vec<(String, String)> = render(&agent)
        .into_iter()
        .skip(1)
        .map(|r| (r.id, r.content))
        .collect();
    assert_eq!(
        skills,
        [
            (
                format!("file:{W}/.kimi-code/skills/code-review/SKILL.md"),
                SKILL_MD.to_string()
            ),
            (
                format!("file:{W}/.kimi-code/skills/code-review/scripts/run.sh"),
                "echo hi\n".to_string()
            ),
            (
                format!("file:{W}/.kimi-code/skills/lint/SKILL.md"),
                "---\nname: lint\ndescription: Lint.\n---\n".to_string()
            ),
        ]
    );
}

#[test]
fn ends_the_role_with_exactly_one_newline() {
    for role in [
        "You review pull requests.",
        "You review pull requests.\n\n\n",
    ] {
        let agent = AgentSpec {
            role: role.into(),
            ..minimal()
        };
        let text = content(&agent, ".kimi-code/agents/reviewer.md").unwrap();
        assert!(
            text.ends_with("---\n\nYou review pull requests.\n"),
            "{text}"
        );
    }
}

#[test]
fn needs_a_workspace_to_render() {
    let agent = AgentSpec {
        workspace: None,
        ..minimal()
    };
    let Err(Error::Diagnostic(d)) = Kimi.render(&agent, &host()) else {
        panic!("render without a workspace");
    };
    assert_eq!(d.code, "kimi/needs-workspace");
    assert_eq!(d.message, "kimi needs a workspace");
}

#[test]
fn writes_mcp_json_with_mode_600_and_the_other_files_as_usual() {
    let fs = MemoryFs::new();
    let resources = render(&with_values(example()));
    for resource in &resources {
        Kimi.write(resource, &ctx(&fs)).unwrap();
    }
    let mode = |label: &str| fs.mode(&format!("{W}/{label}"));
    assert_eq!(mode(".kimi-code/mcp.json"), Some(Mode::Private));
    for label in [
        ".kimi-code/agents/reviewer.md",
        ".kimi-code/.gitignore",
        ".kimi-code/skills/code-review/SKILL.md",
    ] {
        assert_eq!(mode(label), Some(Mode::Default), "{label}");
    }
    for resource in &resources {
        assert_eq!(
            Kimi.read(&resource.id, &ctx(&fs)).unwrap().as_deref(),
            Some(resource.content.as_str())
        );
    }
    assert_eq!(
        fs.ops(),
        resources
            .iter()
            .map(|r| format!("write {}", r.id.strip_prefix("file:").unwrap()))
            .collect::<Vec<_>>()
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
fn removes_its_files_pruning_empty_directories_up_to_the_workspace() {
    let fs = RecordingFs::default();
    let resources = render(&example());
    for resource in &resources {
        Kimi.remove(&resource.id, &ctx(&fs)).unwrap();
    }
    assert_eq!(
        *fs.removed.lock().unwrap(),
        resources
            .iter()
            .map(|r| (
                r.id.strip_prefix("file:").unwrap().to_string(),
                Some(W.to_string())
            ))
            .collect::<Vec<_>>()
    );
}

#[test]
fn owns_exactly_the_shapes_it_writes_under_a_workspace() {
    for path in [
        ".kimi-code/agents/reviewer.md",
        ".kimi-code/agents/other.md",
        ".kimi-code/mcp.json",
        ".kimi-code/.gitignore",
        ".kimi-code/skills/code-review/SKILL.md",
        ".kimi-code/skills/code-review/scripts/run.sh",
    ] {
        assert!(Kimi.owns(&format!("file:{W}/{path}")), "{path}");
    }
    for id in [
        // Outside the workspace, or not a normal absolute path.
        format!("file:{W}/../other/.kimi-code/mcp.json"),
        format!("file:{W}/.kimi-code/skills/x/../../../../.bashrc"),
        format!("file:{W}/./.kimi-code/mcp.json"),
        format!("file:{W}//.kimi-code/mcp.json"),
        "file:agents/reviewer/.kimi-code/mcp.json".to_string(),
        "file:/.kimi-code/mcp.json".to_string(),
        format!("{W}/.kimi-code/mcp.json"),
        // Another shape, or another provider's.
        format!("file:{W}/AGENTS.md"),
        format!("file:{W}/.mcp.json"),
        format!("file:{W}/.kimi-code/config.toml"),
        format!("file:{W}/.kimi-code/AGENTS.md"),
        format!("file:{W}/.kimi-code/agents/.md"),
        format!("file:{W}/.kimi-code/agents/reviewer.txt"),
        format!("file:{W}/.kimi-code/agents/team/reviewer.md"),
        format!("file:{W}/.kimi-code/skills/SKILL.md"),
        format!("file:{W}/.agents/skills/code-review/SKILL.md"),
        "file:/home/me/.codex/config.toml#escadre:reviewer".to_string(),
    ] {
        assert!(!Kimi.owns(&id), "{id}");
    }
}

#[test]
fn refuses_to_touch_ids_it_does_not_own() {
    let fs = MemoryFs::new();
    let id = format!("file:{W}/AGENTS.md");
    let refused = Err(Error::Message(format!("kimi doesn't manage {id}")));
    assert_eq!(Kimi.read(&id, &ctx(&fs)), refused);
    assert_eq!(Kimi.remove(&id, &ctx(&fs)), refused.clone().map(|_| ()));
    assert_eq!(
        Kimi.write(&file("AGENTS.md", "x"), &ctx(&fs)),
        refused.map(|_| ())
    );
    assert!(fs.ops().is_empty());
}

#[test]
fn says_how_to_start_the_agent_after_a_create_or_an_update() {
    let fs = MemoryFs::new();
    let note = |action| Kimi.apply_note("reviewer", action, &ctx(&fs)).unwrap();
    let start = "start it in its workspace with kimi --agent-file .kimi-code/agents/reviewer.md";
    assert_eq!(note(ChangeAction::Create).as_deref(), Some(start));
    assert_eq!(note(ChangeAction::Update).as_deref(), Some(start));
    assert_eq!(note(ChangeAction::Destroy), None);
    assert!(fs.ops().is_empty());
}

#[test]
fn names_the_agent_in_every_check_diagnostic() {
    let failing = AgentSpec {
        workspace: None,
        ..example()
    };
    for agent in [example(), failing] {
        let found: Vec<Diagnostic> = Kimi.check(&agent);
        assert!(!found.is_empty());
        assert!(found.iter().all(|d| d.agent.as_deref() == Some("reviewer")));
    }
}

#[test]
fn quotes_an_agent_name_yaml_would_read_as_something_else() {
    for (name, written) in [
        ("yes", "name: \"yes\"\n"),
        ("null", "name: \"null\"\n"),
        ("true", "name: \"true\"\n"),
        ("off", "name: \"off\"\n"),
        ("no", "name: \"no\"\n"),
        ("on", "name: \"on\"\n"),
        ("false", "name: \"false\"\n"),
        ("y", "name: \"y\"\n"),
        ("n", "name: \"n\"\n"),
        ("yes-bot", "name: yes-bot\n"),
        ("n2", "name: n2\n"),
    ] {
        let agent = AgentSpec {
            name: name.into(),
            ..minimal()
        };
        let text = content(&agent, &format!(".kimi-code/agents/{name}.md")).unwrap();
        assert!(text.starts_with(&format!("---\n{written}")), "{text}");
    }
}
