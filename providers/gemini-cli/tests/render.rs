//! What `gemini-cli` renders in the agent's workspace (M8 spec §4.1 to §4.3, §4.5, §2.2), §4.3's
//! example byte for byte, and the files it owns, reads, writes and removes.

mod common;

use std::sync::Mutex;

use common::*;
use escadre_gemini_cli::GeminiCli;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, BuiltinRight, Capabilities, Error, FileSystem, ListPaths, Provider, ProviderContext,
    Resource, Result,
};

fn render(agent: &AgentSpec) -> Vec<Resource> {
    GeminiCli.render(agent, &host()).unwrap()
}

/// The content of `W/.gemini/settings.json`.
fn settings_of(agent: &AgentSpec) -> String {
    let id = format!("file:{W}/.gemini/settings.json");
    render(agent)
        .into_iter()
        .find(|r| r.id == id)
        .unwrap()
        .content
}

fn file(label: &str, content: &str) -> Resource {
    Resource {
        id: format!("file:{W}/{label}"),
        label: label.into(),
        content: content.into(),
        channel: None,
        uploads: Vec::new(),
    }
}

fn ctx(fs: &dyn FileSystem) -> ProviderContext<'_> {
    ProviderContext {
        fs,
        home: HOME.into(),
        env: Default::default(),
        env_present: Default::default(),
        http: None,
        account: None,
        system_root: "/sys-root".into(),
        state: None,
    }
}

/// §4.3's `.gemini/settings.json`, exactly.
const EXAMPLE_SETTINGS: &str = r#"{
  "general": {
    "defaultApprovalMode": "default"
  },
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
      "excludeTools": [
        "merge_pull_request"
      ]
    }
  }
}
"#;

#[test]
fn declares_its_name_environment_and_that_list_needs_paths() {
    assert_eq!(GeminiCli.name(), "gemini-cli");
    assert_eq!(GeminiCli.env(), ["GEMINI_CLI_SYSTEM_SETTINGS_PATH"]);
    assert!(GeminiCli.env_presence().is_empty());
    assert_eq!(
        GeminiCli.capabilities(),
        Capabilities {
            list_paths: ListPaths::Required,
            ..Capabilities::default()
        }
    );
}

#[test]
fn renders_section_4_3_s_example_byte_for_byte() {
    assert_eq!(
        render(&example()),
        vec![
            file("GEMINI.md", GEMINI_MD),
            file(".gemini/settings.json", EXAMPLE_SETTINGS),
            file(".agents/skills/code-review/SKILL.md", SKILL_MD),
        ]
    );
}

#[test]
fn validates_section_4_3_s_example_with_exactly_its_warnings() {
    assert_eq!(
        GeminiCli.check(&example()),
        vec![
            files_read_experimental(),
            unverified("shell, web.fetch, web.search, github.*"),
            files_write_bypass(),
        ]
    );
}

#[test]
fn writes_the_model_first_then_the_approval_mode() {
    let agent = AgentSpec {
        model: Some("gemini-2.5-pro".into()),
        ..with_rights(no_tools(), &[builtin(BuiltinRight::FilesWrite)], &[], &[])
    };
    assert_eq!(
        settings_of(&agent),
        r#"{
  "model": {
    "name": "gemini-2.5-pro"
  },
  "general": {
    "defaultApprovalMode": "auto_edit"
  }
}
"#
    );
    assert_eq!(
        GeminiCli.check(&agent),
        [unverified("shell, web.fetch, web.search")]
    );
}

#[test]
fn always_writes_the_approval_mode_and_omits_mcp_servers_without_a_kept_tool() {
    assert_eq!(settings_of(&no_tools()), settings("default"));
    let denied = with_rights(reviewer(), &[], &[], &[mcp("github", "*")]);
    assert_eq!(settings_of(&denied), settings("default"));
}

#[test]
fn writes_servers_in_agent_order_with_only_their_non_empty_keys() {
    let agent = AgentSpec {
        tools: vec![
            stdio("lint", "lint-mcp", &[], &[]),
            http("docs", "https://mcp.example.com/mcp", &[]),
            http(
                "search",
                "https://search.example.com/mcp",
                &[("X-Team", "reviewers"), ("Accept", "application/json")],
            ),
        ],
        ..with_rights(
            reviewer(),
            &[],
            &[],
            &[mcp("search", "delete_index"), mcp("lint", "fix")],
        )
    };
    assert_eq!(
        settings_of(&agent),
        r#"{
  "general": {
    "defaultApprovalMode": "default"
  },
  "mcpServers": {
    "lint": {
      "command": "lint-mcp",
      "excludeTools": [
        "fix"
      ]
    },
    "docs": {
      "httpUrl": "https://mcp.example.com/mcp"
    },
    "search": {
      "httpUrl": "https://search.example.com/mcp",
      "headers": {
        "X-Team": "reviewers",
        "Accept": "application/json"
      },
      "excludeTools": [
        "delete_index"
      ]
    }
  }
}
"#
    );
}

#[test]
fn copies_every_skill_file_as_is_under_agents_skills() {
    let agent = AgentSpec {
        skills: vec![
            skill(
                "code-review",
                &[("SKILL.md", SKILL_MD), ("scripts/diff.sh", "git diff\n")],
            ),
            skill("triage", &[("SKILL.md", "---\nname: triage\n---\n")]),
        ],
        ..reviewer()
    };
    let labels: Vec<(String, String)> = render(&agent)
        .into_iter()
        .map(|r| (r.label, r.content))
        .skip(2)
        .collect();
    assert_eq!(
        labels,
        [
            (
                ".agents/skills/code-review/SKILL.md".into(),
                SKILL_MD.into()
            ),
            (
                ".agents/skills/code-review/scripts/diff.sh".into(),
                "git diff\n".into()
            ),
            (
                ".agents/skills/triage/SKILL.md".into(),
                "---\nname: triage\n---\n".into()
            ),
        ]
    );
}

#[test]
fn ends_the_instruction_file_with_exactly_one_newline() {
    for role in [
        "You review pull requests.",
        "You review pull requests.\n\n\n",
    ] {
        let agent = AgentSpec {
            role: role.into(),
            ..reviewer()
        };
        assert_eq!(render(&agent)[0], file("GEMINI.md", GEMINI_MD));
    }
}

#[test]
fn fails_to_render_without_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..reviewer()
    };
    let error = GeminiCli.render(&agent, &host()).unwrap_err();
    assert_eq!(error.to_string(), "gemini-cli needs a workspace");
}

#[test]
fn owns_its_three_shapes_and_nothing_else() {
    for id in [
        "file:/home/me/agents/reviewer/GEMINI.md",
        "file:/home/me/agents/reviewer/.gemini/settings.json",
        "file:/home/me/agents/reviewer/.agents/skills/code-review/SKILL.md",
        "file:/home/me/agents/reviewer/.agents/skills/code-review/scripts/diff.sh",
        "file:/srv/agents/other/GEMINI.md",
    ] {
        assert!(GeminiCli.owns(id), "{id}");
    }
    for id in [
        // Outside a workspace, or not a normal absolute path.
        "/home/me/agents/reviewer/GEMINI.md",
        "file:GEMINI.md",
        "file:/GEMINI.md",
        "file:agents/reviewer/GEMINI.md",
        "file:/home/me/agents/reviewer/../../.bashrc/GEMINI.md",
        "file:/home/me/agents/reviewer/.agents/skills/../../../.bashrc",
        "file:/home/me/agents//reviewer/.gemini/settings.json",
        "file:/home/me/.codex/config.toml#escadre:reviewer",
        // Other shapes.
        "file:/home/me/agents/reviewer/AGENTS.md",
        "file:/home/me/agents/reviewer/gemini.md",
        "file:/home/me/agents/reviewer/.gemini/settings.json.bak",
        "file:/home/me/agents/reviewer/.gemini/skills/code-review/SKILL.md",
        "file:/home/me/agents/reviewer/.gemini/policies/escadre.toml",
        "file:/home/me/agents/reviewer/.agents/skills/code-review",
        "file:/home/me/agents/reviewer/.codex/config.toml",
        "ssh://box/home/me/agents/reviewer/GEMINI.md",
    ] {
        assert!(!GeminiCli.owns(id), "{id}");
    }
}

#[test]
fn writes_reads_and_removes_its_files_through_the_file_system() {
    let fs = MemoryFs::new();
    let ctx = ctx(&fs);
    let resources = render(&example());
    for resource in &resources {
        GeminiCli.write(resource, &ctx).unwrap();
    }
    for resource in &resources {
        assert_eq!(
            GeminiCli.read(&resource.id, &ctx).unwrap().as_deref(),
            Some(resource.content.as_str())
        );
    }
    for resource in &resources {
        GeminiCli.remove(&resource.id, &ctx).unwrap();
    }
    assert!(fs.files().is_empty());
    assert_eq!(
        fs.ops(),
        [
            "write /home/me/agents/reviewer/GEMINI.md",
            "write /home/me/agents/reviewer/.gemini/settings.json",
            "write /home/me/agents/reviewer/.agents/skills/code-review/SKILL.md",
            "remove /home/me/agents/reviewer/GEMINI.md",
            "remove /home/me/agents/reviewer/.gemini/settings.json",
            "remove /home/me/agents/reviewer/.agents/skills/code-review/SKILL.md",
        ]
    );
}

/// Records what `remove` passes as `prune_up_to`.
#[derive(Default)]
struct Pruning {
    removed: Mutex<Vec<(String, Option<String>)>>,
}

impl FileSystem for Pruning {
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
fn prunes_up_to_the_workspace_below_its_dot_directories_only() {
    let fs = Pruning::default();
    let ctx = ctx(&fs);
    for resource in render(&example()) {
        GeminiCli.remove(&resource.id, &ctx).unwrap();
    }
    assert_eq!(
        *fs.removed.lock().unwrap(),
        [
            ("/home/me/agents/reviewer/GEMINI.md".to_string(), None),
            (
                "/home/me/agents/reviewer/.gemini/settings.json".to_string(),
                Some(W.to_string())
            ),
            (
                "/home/me/agents/reviewer/.agents/skills/code-review/SKILL.md".to_string(),
                Some(W.to_string())
            ),
        ]
    );
}

#[test]
fn refuses_to_read_write_or_remove_an_id_it_does_not_own() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.gemini/settings.json.bak", "{}\n");
    let ctx = ctx(&fs);
    for id in [
        "file:/home/me/.gemini/settings.json.bak",
        "file:/home/me/agents/reviewer/AGENTS.md",
        "file:/home/me/agents/reviewer/.agents/skills/../../../../.gemini/settings.json.bak",
    ] {
        let refused = Error::Message(format!("gemini-cli doesn't manage {id}"));
        assert_eq!(GeminiCli.read(id, &ctx), Err(refused.clone()));
        let resource = Resource {
            id: id.into(),
            label: "x".into(),
            content: "x".into(),
            channel: None,
            uploads: Vec::new(),
        };
        assert_eq!(GeminiCli.write(&resource, &ctx), Err(refused.clone()));
        assert_eq!(GeminiCli.remove(id, &ctx), Err(refused));
    }
    assert!(fs.ops().is_empty());
    assert_eq!(
        fs.files().keys().collect::<Vec<_>>(),
        ["/home/me/.gemini/settings.json.bak"]
    );
}
