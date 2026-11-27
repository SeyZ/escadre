//! The `opencode` provider (M8 spec §6.1 to §6.3, §6.6, §6.7): what it declares, the files it
//! renders in the agent's workspace, its `check` rows, and the ids it reads, writes and removes.

mod common;

use std::sync::Mutex;

use common::*;
use escadre_opencode::Opencode;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Budget, Capabilities, Diagnostic, Error, FileSystem, ListPaths, PathSegment,
    Provider, ProviderContext, Resource, Result, SkillFile, SkillSpec,
};

/// The `opencode.json` of the §6.3 example, byte for byte.
const EXAMPLE_JSON: &str = r#"{
  "$schema": "https://opencode.ai/config.json",
  "default_agent": "reviewer",
  "agent": {
    "reviewer": {
      "description": "Managed by Escadre. Edit escadre.yaml instead. Subagents are turned off, so they can't get around its rules.",
      "mode": "primary",
      "model": "anthropic/claude-sonnet-4-20250514"
    }
  },
  "permission": {
    "bash": "deny",
    "edit": "ask",
    "webfetch": "deny",
    "websearch": "deny",
    "codesearch": "deny",
    "task": "deny",
    "github_*": "ask",
    "github_get_pull_request": "allow",
    "github_add_issue_comment": "ask",
    "docs_*": "ask"
  },
  "mcp": {
    "github": {
      "type": "local",
      "command": [
        "npx",
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "environment": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "{env:GITHUB_TOKEN}"
      }
    },
    "docs": {
      "type": "remote",
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer {env:DOCS_TOKEN}"
      }
    }
  }
}
"#;

fn file(label: &str, content: &str) -> (String, String, String) {
    (format!("file:{W}/{label}"), label.into(), content.into())
}

fn ctx<'a>(fs: &'a dyn FileSystem) -> ProviderContext<'a> {
    ProviderContext {
        fs,
        home: "/home/me".into(),
        env: Default::default(),
        env_present: Default::default(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    }
}

fn error(code: &str, message: &str, fix: &str, path: Vec<PathSegment>) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(path)
}

#[test]
fn declares_its_name_environment_and_capabilities() {
    assert_eq!(Opencode.name(), "opencode");
    assert_eq!(
        Opencode.env(),
        ["OPENCODE_CONFIG", "OPENCODE_CONFIG_DIR", "XDG_CONFIG_HOME"]
    );
    assert_eq!(
        Opencode.env_presence(),
        [
            "OPENCODE_CONFIG_CONTENT",
            "OPENCODE_DISABLE_CLAUDE_CODE_PROMPT"
        ]
    );
    assert_eq!(
        Opencode.capabilities(),
        Capabilities {
            channels: None,
            list_paths: ListPaths::Required,
        }
    );
}

#[test]
fn renders_the_section_6_3_example_byte_for_byte() {
    assert_eq!(
        files(&example()),
        [
            file("AGENTS.md", AGENTS_MD),
            file("opencode.json", EXAMPLE_JSON),
            file(".opencode/skills/code-review/SKILL.md", SKILL_MD),
        ]
    );
}

#[test]
fn gives_no_diagnostic_for_the_section_6_3_example() {
    assert_eq!(Opencode.check(&example()), []);
}

#[test]
fn renders_a_minimal_agent_with_a_narrow_setting_for_every_unlisted_right() {
    let agent = AgentSpec {
        skills: vec![],
        sources: Default::default(),
        ..reviewer()
    };
    let expected = r#"{
  "$schema": "https://opencode.ai/config.json",
  "default_agent": "reviewer",
  "agent": {
    "reviewer": {
      "description": "Managed by Escadre. Edit escadre.yaml instead. Subagents are turned off, so they can't get around its rules.",
      "mode": "primary"
    }
  },
  "permission": {
    "bash": "ask",
    "edit": "ask",
    "webfetch": "ask",
    "websearch": "deny",
    "codesearch": "deny",
    "task": "deny"
  }
}
"#;
    assert_eq!(
        files(&agent),
        [
            file("AGENTS.md", AGENTS_MD),
            file("opencode.json", expected)
        ]
    );
    assert_eq!(Opencode.check(&agent), []);
}

#[test]
fn leaves_out_permission_mcp_and_the_subagents_sentence_when_everything_is_allowed() {
    let agent = AgentSpec {
        rights: rights(&allowing_all_but(&[]), &[], &[]),
        ..reviewer()
    };
    assert_eq!(
        config(&agent),
        r#"{
  "$schema": "https://opencode.ai/config.json",
  "default_agent": "reviewer",
  "agent": {
    "reviewer": {
      "description": "Managed by Escadre. Edit escadre.yaml instead.",
      "mode": "primary"
    }
  }
}
"#
    );
}

#[test]
fn ends_agents_md_with_one_newline_and_copies_every_skill_file_as_is() {
    let lint = SkillSpec {
        name: "lint".into(),
        files: vec![
            SkillFile {
                path: "SKILL.md".into(),
                content: "---\nname: lint\ndescription: Lint the diff.\n---\n".into(),
            },
            SkillFile {
                path: "scripts/run.sh".into(),
                content: "echo lint".into(),
            },
        ],
    };
    let agent = AgentSpec {
        role: "You review pull requests.\n\n\n".into(),
        skills: vec![code_review(), lint],
        ..reviewer()
    };
    let rendered = files(&agent);
    assert_eq!(rendered[0], file("AGENTS.md", AGENTS_MD));
    assert_eq!(
        rendered[2..],
        [
            file(".opencode/skills/code-review/SKILL.md", SKILL_MD),
            file(
                ".opencode/skills/lint/SKILL.md",
                "---\nname: lint\ndescription: Lint the diff.\n---\n"
            ),
            file(".opencode/skills/lint/scripts/run.sh", "echo lint"),
        ]
    );
}

#[test]
fn says_opencode_needs_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..reviewer()
    };
    let expected = error(
        "opencode/needs-workspace",
        "opencode needs a workspace",
        "add workspace: ./agents/reviewer",
        at(&[]),
    );
    assert_eq!(Opencode.check(&agent), std::slice::from_ref(&expected));
    assert_eq!(Opencode.render(&agent, &host()), Err(Error::from(expected)));
}

#[test]
fn says_opencode_has_no_spend_limits() {
    let agent = AgentSpec {
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        ..reviewer()
    };
    assert_eq!(
        Opencode.check(&agent),
        [error(
            "opencode/no-budget",
            "opencode has no spend limits Escadre can set, but budget is set",
            "remove budget, or move reviewer to a provider that supports it",
            at(&["budget"]),
        )]
    );
}

#[test]
fn needs_a_model_like_provider_slash_model() {
    let agent = |model: &str| AgentSpec {
        model: Some(model.into()),
        ..reviewer()
    };
    assert_eq!(
        Opencode.check(&agent("sonnet")),
        [error(
            "opencode/model-format",
            "opencode needs a model like anthropic/claude-sonnet-4-20250514, not \"sonnet\"",
            "use provider/model",
            at(&["model"]),
        )]
    );
    for good in [
        "anthropic/claude-sonnet-4-20250514",
        "a/b",
        "openrouter/anthropic/claude-sonnet-4",
    ] {
        assert_eq!(Opencode.check(&agent(good)), [], "{good}");
    }
    for bad in [
        "/opus",
        "anthropic/",
        "anthropic /opus",
        "a/b c",
        "",
        "a\t/b",
        "a/b#c d",
        "a#b/c",
        "a/b#c#d",
        "a/b#",
        "a/#high",
    ] {
        let codes: Vec<String> = Opencode
            .check(&agent(bad))
            .into_iter()
            .map(|d| d.code)
            .collect();
        assert_eq!(codes, ["opencode/model-format"], "{bad:?}");
    }
    assert_eq!(
        Opencode.check(&agent("a\"b"))[0].message,
        "opencode needs a model like anthropic/claude-sonnet-4-20250514, not \"a\\\"b\""
    );
}

#[test]
fn warns_that_a_model_variant_works_on_opencode_2_only() {
    let agent = AgentSpec {
        model: Some("anthropic/claude-sonnet-5-5#high".into()),
        ..reviewer()
    };
    let found = Opencode.check(&agent);
    assert_eq!(
        found,
        [Diagnostic::warning(
            "opencode/experimental",
            "Escadre's opencode support for model variants (#…) is experimental"
        )
        .with_fix("it works on opencode 2.x; on 1.x, remove the #… from model")
        .with_agent("reviewer")
        .with_path(at(&["model"]))]
    );
    assert!(!format!("{found:?}").contains("high"));
}

#[test]
fn never_quotes_a_model_that_looks_like_a_secret() {
    let agent = AgentSpec {
        model: Some("ghp_abcdefghijklmnopqrstuvwxyz0123456789".into()),
        ..reviewer()
    };
    let found = Opencode.check(&agent);
    assert_eq!(
        found,
        [error(
            "opencode/model-format",
            "opencode needs a model like anthropic/claude-sonnet-4-20250514, not the one escadre.yaml sets (it looks like it holds a secret, so it isn't shown)",
            "use provider/model",
            at(&["model"]),
        )]
    );
    assert!(!format!("{found:?}").contains("ghp_"));
}

#[test]
fn refuses_the_names_of_opencode_s_built_in_agents() {
    for name in [
        "build",
        "plan",
        "general",
        "explore",
        "title",
        "summary",
        "compaction",
    ] {
        let agent = AgentSpec {
            name: name.into(),
            ..reviewer()
        };
        assert_eq!(
            Opencode.check(&agent),
            [Diagnostic::error(
                "opencode/reserved-name",
                format!("opencode already has an agent named {name}")
            )
            .with_fix("rename this agent")
            .with_agent(name)
            .with_path(vec!["agents".into(), name.into()])],
            "{name}"
        );
    }
    for name in ["builder", "planner", "reviewer"] {
        let agent = AgentSpec {
            name: name.into(),
            ..reviewer()
        };
        assert_eq!(Opencode.check(&agent), [], "{name}");
    }
}

/// `reviewer` with one skill whose `SKILL.md` is `skill_md`, in folder `code-review`.
fn with_skill_md(skill_md: &str) -> AgentSpec {
    AgentSpec {
        skills: vec![SkillSpec {
            name: "code-review".into(),
            files: vec![SkillFile {
                path: "SKILL.md".into(),
                content: skill_md.into(),
            }],
        }],
        ..reviewer()
    }
}

#[test]
fn gives_section_2_7_s_front_matter_rows_for_opencode() {
    let skill = at(&["skills"])
        .into_iter()
        .chain([PathSegment::Index(0)])
        .collect::<Vec<_>>();
    let row = |message: &str, fix: &str| {
        error("opencode/skill-front-matter", message, fix, skill.clone())
    };
    let cases = [
        (
            "Review a pull request.\n",
            vec![row(
                "./skills/code-review/SKILL.md has no front matter, and opencode needs its name and description",
                "start it with front matter holding name: code-review and a description",
            )],
        ),
        (
            "---\nname: code-review\n---\n",
            vec![row(
                "./skills/code-review/SKILL.md has no description in its front matter, and opencode needs one",
                "add description: <one line> to its front matter",
            )],
        ),
        (
            "---\ndescription: Review a pull request for bugs and missing tests.\n---\n",
            vec![row(
                "./skills/code-review/SKILL.md has no name in its front matter, and opencode needs one",
                "add name: code-review to its front matter",
            )],
        ),
        (
            "---\nname: review\ndescription: Review a pull request for bugs and missing tests.\n---\n",
            vec![row(
                "./skills/code-review/SKILL.md is named \"review\", but opencode needs the folder's name, \"code-review\"",
                "set name: code-review",
            )],
        ),
        (
            "---\nname: code-review: x\ndescription: Review a pull request.\n---\n",
            vec![row(
                "can't read the front matter of ./skills/code-review/SKILL.md: line 2, column 18",
                "fix that line",
            )],
        ),
    ];
    for (skill_md, expected) in cases {
        assert_eq!(
            Opencode.check(&with_skill_md(skill_md)),
            expected,
            "{skill_md}"
        );
    }
}

#[test]
fn gives_check_rows_in_the_order_of_section_6_7() {
    let agent = AgentSpec {
        name: "plan".into(),
        workspace: None,
        model: Some("sonnet".into()),
        budget: Some(Budget {
            amount: 5.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        tools: vec![escadre_provider::ToolSpec::Stdio {
            name: "doom".into(),
            command: "{env:BIN}".into(),
            args: vec![],
            env: Default::default(),
        }],
        rights: rights(&["shell"], &["files.write"], &[]),
        ..with_skill_md("no front matter\n")
    };
    let codes: Vec<String> = Opencode.check(&agent).into_iter().map(|d| d.code).collect();
    assert_eq!(
        codes,
        [
            "opencode/needs-workspace",
            "opencode/no-budget",
            "opencode/skill-front-matter",
            "opencode/shell-bypass",
            "opencode/model-format",
            "opencode/reserved-name",
            "opencode/tool-name",
            "opencode/substitution",
        ]
    );
}

#[test]
fn owns_its_three_shapes_of_files_and_nothing_else() {
    for label in [
        "AGENTS.md",
        "opencode.json",
        ".opencode/skills/code-review/SKILL.md",
        ".opencode/skills/code-review/scripts/run.sh",
    ] {
        let id = format!("file:{W}/{label}");
        assert!(Opencode.owns(&id), "{id}");
    }
    for id in [
        format!("file:{W}/opencode.jsonc"),
        format!("file:{W}/CLAUDE.md"),
        format!("file:{W}/.opencode/skills/SKILL.md"),
        format!("file:{W}/.opencode/skill/code-review/SKILL.md"),
        format!("file:{W}/.agents/skills/code-review/SKILL.md"),
        format!("file:{W}/../AGENTS.md"),
        format!("file:{W}/.opencode/skills/../../../.bashrc"),
        format!("file:{W}//AGENTS.md"),
        format!("{W}/AGENTS.md"),
        "file:agents/reviewer/AGENTS.md".into(),
        "file:/AGENTS.md".into(),
        "file:/home/me/.codex/config.toml#escadre:reviewer".into(),
        "api://ANTHROPIC_API_KEY/agents/reviewer".into(),
    ] {
        assert!(!Opencode.owns(&id), "{id}");
    }
}

#[test]
fn writes_reads_and_removes_its_files_through_the_file_system() {
    let fs = MemoryFs::new();
    let rendered = render(&example());
    for resource in &rendered {
        Opencode.write(resource, &ctx(&fs)).unwrap();
    }
    for resource in &rendered {
        assert_eq!(
            Opencode.read(&resource.id, &ctx(&fs)),
            Ok(Some(resource.content.clone()))
        );
    }
    assert_eq!(
        fs.files().keys().cloned().collect::<Vec<_>>(),
        [
            format!("{W}/.opencode/skills/code-review/SKILL.md"),
            format!("{W}/AGENTS.md"),
            format!("{W}/opencode.json"),
        ]
    );
    for resource in &rendered {
        Opencode.remove(&resource.id, &ctx(&fs)).unwrap();
        Opencode.remove(&resource.id, &ctx(&fs)).unwrap();
    }
    assert!(fs.files().is_empty());
    assert_eq!(Opencode.read(&rendered[1].id, &ctx(&fs)), Ok(None));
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
fn prunes_up_to_the_workspace_under_opencode_and_not_at_its_root() {
    let fs = RecordingFs::default();
    for label in [
        "AGENTS.md",
        "opencode.json",
        ".opencode/skills/code-review/scripts/run.sh",
    ] {
        Opencode
            .remove(&format!("file:{W}/{label}"), &ctx(&fs))
            .unwrap();
    }
    assert_eq!(
        *fs.removed.lock().unwrap(),
        [
            (format!("{W}/AGENTS.md"), None),
            (format!("{W}/opencode.json"), None),
            (
                format!("{W}/.opencode/skills/code-review/scripts/run.sh"),
                Some(W.to_string())
            ),
        ]
    );
}

#[test]
fn refuses_to_read_write_or_remove_an_id_it_doesn_t_own() {
    let fs = MemoryFs::new();
    let id = format!("file:{W}/opencode.jsonc");
    let refused = Error::Message(format!("opencode doesn't manage {id}"));
    let resource = Resource {
        id: id.clone(),
        label: "opencode.jsonc".into(),
        content: "{}\n".into(),
        channel: None,
        uploads: Vec::new(),
    };
    assert_eq!(Opencode.read(&id, &ctx(&fs)), Err(refused.clone()));
    assert_eq!(Opencode.write(&resource, &ctx(&fs)), Err(refused.clone()));
    assert_eq!(Opencode.remove(&id, &ctx(&fs)), Err(refused));
    assert!(fs.ops().is_empty());
}
