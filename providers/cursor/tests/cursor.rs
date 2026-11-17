//! The `cursor` provider (M8 spec §5): what one agent is, the files it renders in its workspace,
//! the §2.7 rows it checks, and how it reads, writes and removes those files.

use std::collections::BTreeMap;
use std::sync::Mutex;

use escadre_cursor::Cursor;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Capabilities, Diagnostic, Error, FileSystem, HostInfo,
    ListPaths, PathSegment, Provider, ProviderContext, Resource, Result, Right, Rights, SkillFile,
    SkillSpec, Sources, ToolSpec,
};
use indexmap::IndexMap;

const W: &str = "/home/me/agents/reviewer";

const SKILL_MD: &str = "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n\nRead the diff, then list the bugs and missing tests you find.\n";

/// §5.3's `.cursor/cli.json`.
const CLI_JSON: &str = r#"{
  "permissions": {
    "allow": [
      "WebFetch(*)",
      "Mcp(github:get_pull_request)"
    ],
    "deny": [
      "Mcp(github:merge_pull_request)"
    ]
  }
}
"#;

/// §5.3's `.cursor/mcp.json`.
const MCP_JSON: &str = r#"{
  "mcpServers": {
    "github": {
      "type": "stdio",
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${env:GITHUB_TOKEN}"
      }
    },
    "docs": {
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${env:DOCS_TOKEN}"
      }
    }
  }
}
"#;

/// `shell`, `files.read`, or `tool.name`.
fn right(text: &str) -> Right {
    BuiltinRight::from_name(text)
        .map(Right::Builtin)
        .unwrap_or_else(|| {
            let (tool, name) = text.split_once('.').unwrap();
            Right::Mcp {
                tool: tool.into(),
                name: name.into(),
            }
        })
}

fn rights(allow: &[&str], ask: &[&str], deny: &[&str]) -> Rights {
    let list = |texts: &[&str]| texts.iter().map(|t| right(t)).collect();
    Rights {
        allow: list(allow),
        ask: list(ask),
        deny: list(deny),
    }
}

fn github() -> ToolSpec {
    let mut env = IndexMap::new();
    env.insert(
        "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
        "${GITHUB_TOKEN}".to_string(),
    );
    ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
        env,
    }
}

fn docs() -> ToolSpec {
    let mut headers = IndexMap::new();
    headers.insert(
        "Authorization".to_string(),
        "Bearer ${DOCS_TOKEN}".to_string(),
    );
    ToolSpec::Http {
        name: "docs".into(),
        url: "https://mcp.example.com/mcp".into(),
        headers,
    }
}

fn skill(name: &str, files: &[(&str, &str)]) -> SkillSpec {
    SkillSpec {
        name: name.into(),
        files: files
            .iter()
            .map(|(path, content)| SkillFile {
                path: path.to_string(),
                content: content.to_string(),
            })
            .collect(),
    }
}

/// §2.8's `reviewer` on `cursor`, with §5.3's tools and rights.
fn reviewer() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "cursor".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        skills: vec![skill("code-review", &[("SKILL.md", SKILL_MD)])],
        tools: vec![github(), docs()],
        rights: rights(
            &["web.fetch", "github.get_pull_request"],
            &["github.add_issue_comment"],
            &["github.merge_pull_request"],
        ),
        sources: Sources {
            workspace: Some("~/agents/reviewer".into()),
            role: "./roles/reviewer.md".into(),
            role_line: 1,
            skills: vec!["./skills/code-review".into()],
        },
        ..AgentSpec::default()
    }
}

fn host() -> HostInfo {
    HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::new(),
    }
}

fn ctx(fs: &dyn FileSystem) -> ProviderContext<'_> {
    ProviderContext {
        fs,
        home: "/home/me".into(),
        env: BTreeMap::new(),
        env_present: Default::default(),
        http: None,
        account: None,
        system_root: "/sys-root".into(),
        state: None,
    }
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

fn at(rest: &[&str]) -> Vec<PathSegment> {
    ["agents", "reviewer"]
        .iter()
        .chain(rest)
        .map(|key| PathSegment::from(*key))
        .collect()
}

/// `cursor/unlisted-unverified` for `files.write, web.search`, which every agent that lists
/// neither gets.
fn unverified() -> Diagnostic {
    Diagnostic::warning(
        "cursor/unlisted-unverified",
        "cursor may not ask before files.write, web.search when escadre.yaml doesn't list them",
    )
    .with_fix("list them where cursor can enforce them, or check its behavior after apply")
    .with_agent("reviewer")
    .with_path(at(&["rights"]))
}

#[test]
fn declares_its_name_environment_and_capabilities() {
    assert_eq!(Cursor.name(), "cursor");
    assert_eq!(Cursor.env(), ["CURSOR_CONFIG_DIR", "XDG_CONFIG_HOME"]);
    assert!(Cursor.env_presence().is_empty());
    assert_eq!(
        Cursor.capabilities(),
        Capabilities {
            channels: None,
            list_paths: ListPaths::Required,
        }
    );
    assert!(Cursor.materializes(&reviewer()).is_empty());
}

#[test]
fn renders_the_example_s_files_byte_for_byte() {
    assert_eq!(
        Cursor.render(&reviewer(), &host()),
        Ok(vec![
            file(
                "AGENTS.md",
                "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n"
            ),
            file(".cursor/cli.json", CLI_JSON),
            file(".cursor/mcp.json", MCP_JSON),
            file(".cursor/skills/code-review/SKILL.md", SKILL_MD),
        ])
    );
}

#[test]
fn validate_warns_only_that_unlisted_files_write_and_web_search_may_not_ask() {
    assert_eq!(Cursor.check(&reviewer()), [unverified()]);
}

#[test]
fn needs_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..reviewer()
    };
    let needs = Diagnostic::error("cursor/needs-workspace", "cursor needs a workspace")
        .with_fix("add workspace: ./agents/reviewer")
        .with_agent("reviewer")
        .with_path(at(&[]));
    assert_eq!(Cursor.check(&agent), [needs.clone(), unverified()]);
    assert_eq!(Cursor.render(&agent, &host()), Err(Error::from(needs)));
}

#[test]
fn has_no_spend_limits_escadre_can_set() {
    let agent = AgentSpec {
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        ..reviewer()
    };
    assert_eq!(
        Cursor.check(&agent),
        [
            Diagnostic::error(
                "cursor/no-budget",
                "cursor has no spend limits Escadre can set, but budget is set"
            )
            .with_fix("remove budget, or move reviewer to a provider that supports it")
            .with_agent("reviewer")
            .with_path(at(&["budget"])),
            unverified(),
        ]
    );
}

#[test]
fn can_t_set_a_model_and_names_no_flag_in_its_fix() {
    let agent = AgentSpec {
        model: Some("gpt-5.6-sol".into()),
        ..reviewer()
    };
    assert_eq!(
        Cursor.check(&agent),
        [
            Diagnostic::error(
                "cursor/no-model",
                "cursor reads its model from your own settings, so Escadre can't set one for reviewer"
            )
            .with_fix("remove model, and pick it when you start agent")
            .with_agent("reviewer")
            .with_path(at(&["model"])),
            unverified(),
        ]
    );
}

#[test]
fn needs_each_skill_s_front_matter_to_hold_its_folder_s_name_and_a_description() {
    let check = |skill_md: Option<&str>| {
        let files: Vec<(&str, &str)> = skill_md
            .map(|text| ("SKILL.md", text))
            .into_iter()
            .collect();
        let agent = AgentSpec {
            skills: vec![skill("code-review", &files)],
            ..reviewer()
        };
        let mut found = Cursor.check(&agent);
        assert_eq!(found.pop(), Some(unverified()));
        found
    };
    let row = |message: &str, fix: &str| {
        Diagnostic::error("cursor/skill-front-matter", message)
            .with_fix(fix)
            .with_agent("reviewer")
            .with_path(vec![
                "agents".into(),
                "reviewer".into(),
                "skills".into(),
                PathSegment::Index(0),
            ])
    };
    assert_eq!(
        check(Some("# Code review\n")),
        [row(
            "./skills/code-review/SKILL.md has no front matter, and cursor needs its name and description",
            "start it with front matter holding name: code-review and a description"
        )]
    );
    assert_eq!(
        check(None),
        [row(
            "./skills/code-review/SKILL.md has no front matter, and cursor needs its name and description",
            "start it with front matter holding name: code-review and a description"
        )]
    );
    assert_eq!(
        check(Some("---\ndescription: Review a pull request.\n---\n")),
        [row(
            "./skills/code-review/SKILL.md has no name in its front matter, and cursor needs one",
            "add name: code-review to its front matter"
        )]
    );
    assert_eq!(
        check(Some("---\nname: code-review\n---\n")),
        [row(
            "./skills/code-review/SKILL.md has no description in its front matter, and cursor needs one",
            "add description: <one line> to its front matter"
        )]
    );
    assert_eq!(
        check(Some(
            "---\nname: review\ndescription: Review a pull request.\n---\n"
        )),
        [row(
            "./skills/code-review/SKILL.md is named \"review\", but cursor needs the folder's name, \"code-review\"",
            "set name: code-review"
        )]
    );
    assert_eq!(
        check(Some("---\nname: \"code-review\ndescription: x\n---\n")),
        [row(
            "can't read the front matter of ./skills/code-review/SKILL.md: line 2, column 7",
            "fix that line"
        )]
    );
    assert_eq!(check(Some(SKILL_MD)), []);
}

#[test]
fn copies_every_skill_file_as_it_is_under_cursor_skills() {
    let agent = AgentSpec {
        skills: vec![
            skill(
                "code-review",
                &[("SKILL.md", SKILL_MD), ("scripts/run.sh", "echo hi\n")],
            ),
            skill(
                "lint",
                &[(
                    "SKILL.md",
                    "---\nname: lint\ndescription: Lint the code.\n---\n",
                )],
            ),
        ],
        tools: vec![],
        rights: Rights::default(),
        ..reviewer()
    };
    let rendered: Vec<(String, String)> = Cursor
        .render(&agent, &host())
        .unwrap()
        .into_iter()
        .map(|r| (r.label, r.content))
        .collect();
    let empty = "{\n  \"permissions\": {\n    \"allow\": [],\n    \"deny\": []\n  }\n}\n";
    assert_eq!(
        rendered,
        [
            (
                "AGENTS.md".to_string(),
                "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n".to_string()
            ),
            (".cursor/cli.json".into(), empty.into()),
            (".cursor/skills/code-review/SKILL.md".into(), SKILL_MD.into()),
            (
                ".cursor/skills/code-review/scripts/run.sh".into(),
                "echo hi\n".into()
            ),
            (
                ".cursor/skills/lint/SKILL.md".into(),
                "---\nname: lint\ndescription: Lint the code.\n---\n".into()
            ),
        ]
    );
}

#[test]
fn ends_agents_md_with_exactly_one_newline() {
    for role in [
        "You review pull requests.",
        "You review pull requests.\n\n\n",
    ] {
        let agent = AgentSpec {
            role: role.into(),
            ..reviewer()
        };
        assert_eq!(
            Cursor.render(&agent, &host()).unwrap()[0].content,
            "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n"
        );
    }
}

#[test]
fn owns_exactly_the_files_it_writes_in_a_workspace() {
    for label in [
        "AGENTS.md",
        ".cursor/cli.json",
        ".cursor/mcp.json",
        ".cursor/skills/code-review/SKILL.md",
        ".cursor/skills/code-review/scripts/run.sh",
    ] {
        assert!(Cursor.owns(&format!("file:{W}/{label}")), "{label}");
    }
    for id in [
        format!("{W}/AGENTS.md"),
        "file:agents/reviewer/AGENTS.md".into(),
        "file:/AGENTS.md".into(),
        format!("file:{W}/../AGENTS.md"),
        format!("file:{W}/./.cursor/cli.json"),
        format!("file:{W}//.cursor/mcp.json"),
        format!("file:{W}/.cursor/skills/../../../.bashrc"),
        format!("file:{W}/.cursor/skills/code-review"),
        format!("file:{W}/.cursor/skills/SKILL.md"),
        format!("file:{W}/.cursor/rules/style.mdc"),
        format!("file:{W}/.cursor/hooks.json"),
        format!("file:{W}/.cursor/agents/helper.md"),
        format!("file:{W}/.agents/skills/code-review/SKILL.md"),
        format!("file:{W}/.codex/config.toml"),
        format!("file:{W}/CLAUDE.md"),
        format!("file:{W}/AGENTS.md.bak"),
        "file:/home/me/.cursor/cli-config.json".into(),
        "file:/home/me/.codex/config.toml#escadre:reviewer".into(),
        "mem:/home/me/agents/reviewer/AGENTS.md".into(),
    ] {
        assert!(!Cursor.owns(&id), "{id}");
    }
}

#[test]
fn writes_reads_back_and_removes_each_file_it_renders() {
    let fs = MemoryFs::new();
    let resources = Cursor.render(&reviewer(), &host()).unwrap();
    for resource in &resources {
        Cursor.write(resource, &ctx(&fs)).unwrap();
        assert_eq!(
            Cursor.read(&resource.id, &ctx(&fs)),
            Ok(Some(resource.content.clone()))
        );
    }
    assert_eq!(
        fs.files().into_iter().collect::<Vec<_>>(),
        [
            (format!("{W}/.cursor/cli.json"), CLI_JSON.to_string()),
            (format!("{W}/.cursor/mcp.json"), MCP_JSON.to_string()),
            (
                format!("{W}/.cursor/skills/code-review/SKILL.md"),
                SKILL_MD.to_string()
            ),
            (
                format!("{W}/AGENTS.md"),
                "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n".to_string()
            ),
        ]
    );
    for resource in &resources {
        Cursor.remove(&resource.id, &ctx(&fs)).unwrap();
        assert_eq!(Cursor.read(&resource.id, &ctx(&fs)), Ok(None));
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
fn prunes_empty_directories_up_to_the_workspace_only_under_cursor() {
    let fs = RecordingFs::default();
    // A workspace whose own path holds `.cursor/skills` prunes no higher than itself.
    for w in [W, "/home/me/.cursor/skills/x/agent"] {
        for label in [
            "AGENTS.md",
            ".cursor/cli.json",
            ".cursor/mcp.json",
            ".cursor/skills/code-review/scripts/run.sh",
        ] {
            Cursor
                .remove(&format!("file:{w}/{label}"), &ctx(&fs))
                .unwrap();
        }
    }
    let expected: Vec<(String, Option<String>)> = [W, "/home/me/.cursor/skills/x/agent"]
        .iter()
        .flat_map(|w| {
            [
                (format!("{w}/AGENTS.md"), None),
                (format!("{w}/.cursor/cli.json"), Some(w.to_string())),
                (format!("{w}/.cursor/mcp.json"), Some(w.to_string())),
                (
                    format!("{w}/.cursor/skills/code-review/scripts/run.sh"),
                    Some(w.to_string()),
                ),
            ]
        })
        .collect();
    assert_eq!(fs.removed.lock().unwrap().clone(), expected);
}

#[test]
fn refuses_ids_it_doesn_t_manage() {
    let fs = MemoryFs::new();
    let id = "file:/home/me/.cursor/cli-config.json";
    let refused = Err(Error::Message(format!("cursor doesn't manage {id}")));
    assert_eq!(Cursor.read(id, &ctx(&fs)), refused.clone().map(|()| None));
    assert_eq!(
        Cursor.write(
            &Resource {
                id: id.into(),
                label: "~/.cursor/cli-config.json".into(),
                content: "{}\n".into(),
                channel: None,
                uploads: Vec::new(),
            },
            &ctx(&fs)
        ),
        refused
    );
    assert_eq!(Cursor.remove(id, &ctx(&fs)), refused);
    assert!(fs.ops().is_empty());
}
