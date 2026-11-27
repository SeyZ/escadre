use std::collections::BTreeMap;
use std::sync::Mutex;

use escadre_claude_code::{ClaudeCode, to_permission_rule};
use escadre_provider::testing::{Case, MemoryFs, conformance};
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Diagnostic, Error, FileSystem, HostInfo, Provider,
    ProviderContext, Resource, Result, Right, Rights, SkillFile, SkillSpec, ToolSpec,
};
use indexmap::IndexMap;
use serde_json::json;

const WS: &str = "/home/me/agents/reviewer";

fn base() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "claude-code".into(),
        model: None,
        workspace: Some(WS.into()),
        role: "Review pull requests.".into(),
        skills: vec![],
        tools: vec![],
        rights: Rights::default(),
        budget: None,
        ..Default::default()
    }
}

fn json_file(value: serde_json::Value) -> String {
    serde_json::to_string_pretty(&value).unwrap() + "\n"
}

fn host() -> HostInfo {
    HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::new(),
    }
}

fn ctx<'a>(fs: &'a dyn FileSystem, env: &[(&str, &str)]) -> ProviderContext<'a> {
    let env: BTreeMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    ProviderContext {
        env_present: Default::default(),
        fs,
        home: "/home/me".into(),
        env,
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    }
}

fn mcp(tool: &str, name: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    }
}

#[test]
fn needs_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..base()
    };
    assert_eq!(
        ClaudeCode.check(&agent),
        vec![
            Diagnostic::error(
                "claude-code/needs-workspace",
                "claude-code needs a workspace"
            )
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
        ClaudeCode.check(&agent),
        vec![
            Diagnostic::error(
                "claude-code/no-budget",
                "claude-code has no spend limits Escadre can set, but budget is set"
            )
            .with_fix("remove budget, or move reviewer to a provider that supports it")
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into(), "budget".into()])
        ]
    );
}

#[test]
fn maps_rights_to_permission_rules() {
    let cases = [
        (Right::Builtin(BuiltinRight::Shell), "Bash"),
        (Right::Builtin(BuiltinRight::FilesRead), "Read"),
        (Right::Builtin(BuiltinRight::FilesWrite), "Edit"),
        (Right::Builtin(BuiltinRight::WebFetch), "WebFetch"),
        (Right::Builtin(BuiltinRight::WebSearch), "WebSearch"),
        (
            mcp("github", "get_pull_request"),
            "mcp__github__get_pull_request",
        ),
        (mcp("github", "*"), "mcp__github"),
    ];
    for (right, rule) in cases {
        assert_eq!(to_permission_rule(&right), rule);
    }
}

#[test]
fn renders_claude_md_and_a_locked_down_settings_file_for_a_bare_agent() {
    assert_eq!(
        ClaudeCode.render(&base(), &host()).unwrap(),
        vec![
            Resource { channel: None,
                id: format!("file:{WS}/CLAUDE.md"),
                label: "CLAUDE.md".into(),
                content: "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nReview pull requests.\n".into(),
                uploads: Vec::new(),
            },
            Resource { channel: None,
                id: format!("file:{WS}/.claude/settings.json"),
                label: ".claude/settings.json".into(),
                content: json_file(json!({ "permissions": { "defaultMode": "default" } })),
                uploads: Vec::new(),
            },
        ]
    );
}

#[test]
fn renders_the_same_files_on_every_host() {
    let elsewhere = HostInfo {
        home: "/Users/other".into(),
        env: BTreeMap::from([("CLAUDE_CONFIG_DIR".to_string(), "/opt/claude".to_string())]),
    };
    assert_eq!(
        ClaudeCode.render(&base(), &elsewhere),
        ClaudeCode.render(&base(), &host())
    );
}

#[test]
fn ends_claude_md_with_exactly_one_newline() {
    let agent = AgentSpec {
        role: "Review.\n\n\n".into(),
        ..base()
    };
    assert!(
        ClaudeCode.render(&agent, &host()).unwrap()[0]
            .content
            .ends_with("-->\n\nReview.\n")
    );
}

#[test]
fn renders_settings_mcp_servers_and_skills() {
    let mut env = IndexMap::new();
    env.insert(
        "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
        "${GITHUB_TOKEN}".to_string(),
    );
    let agent = AgentSpec {
        model: Some("opus".into()),
        skills: vec![SkillSpec {
            name: "code-review".into(),
            files: vec![SkillFile {
                path: "SKILL.md".into(),
                content: "# Code review\n".into(),
            }],
        }],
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
                Right::Builtin(BuiltinRight::FilesRead),
                mcp("github", "get_pull_request"),
            ],
            ask: vec![mcp("github", "add_issue_comment")],
            deny: vec![Right::Builtin(BuiltinRight::Shell)],
        },
        ..base()
    };
    let resources = ClaudeCode.render(&agent, &host()).unwrap();
    let labels: Vec<&str> = resources.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "CLAUDE.md",
            ".claude/settings.json",
            ".mcp.json",
            ".claude/skills/code-review/SKILL.md"
        ]
    );
    assert!(resources.iter().all(|r| ClaudeCode.owns(&r.id)));
    assert_eq!(
        resources[1].content,
        json_file(json!({
            "model": "opus",
            "permissions": {
                "defaultMode": "default",
                "allow": ["Read", "mcp__github__get_pull_request"],
                "ask": ["mcp__github__add_issue_comment"],
                "deny": ["Bash"]
            },
            "enabledMcpjsonServers": ["github", "docs"]
        }))
    );
    assert_eq!(
        resources[2].content,
        json_file(json!({
            "mcpServers": {
                "github": {
                    "command": "npx",
                    "args": ["-y", "@modelcontextprotocol/server-github"],
                    "env": { "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}" }
                },
                "docs": { "type": "http", "url": "https://mcp.example.com/mcp" }
            }
        }))
    );
    assert_eq!(
        resources[3],
        Resource {
            channel: None,
            id: format!("file:{WS}/.claude/skills/code-review/SKILL.md"),
            label: ".claude/skills/code-review/SKILL.md".into(),
            content: "# Code review\n".into(),
            uploads: Vec::new(),
        }
    );
}

#[test]
fn is_quiet_on_a_clean_host() {
    assert_eq!(
        ClaudeCode.inspect(&base(), &ctx(&MemoryFs::new(), &[])),
        Ok(vec![])
    );
}

#[test]
fn warns_about_a_local_settings_file_in_the_workspace() {
    let fs = MemoryFs::new();
    fs.set(&format!("{WS}/.claude/settings.local.json"), "{}");
    assert_eq!(
        ClaudeCode.inspect(&base(), &ctx(&fs, &[])),
        Ok(vec![
            Diagnostic::warning(
                "claude-code/local-settings",
                ".claude/settings.local.json overrides what Escadre writes in this workspace"
            )
            .with_fix("delete it, or move its rules into escadre.yaml")
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into()])
        ])
    );
}

#[test]
fn warns_about_rights_granted_in_user_settings() {
    let fs = MemoryFs::new();
    fs.set(
        "/home/me/.claude/settings.json",
        &json_file(json!({ "permissions": { "allow": ["Bash", "WebFetch"], "ask": ["Bash"] } })),
    );
    assert_eq!(
        ClaudeCode.inspect(&base(), &ctx(&fs, &[])),
        Ok(vec![
            Diagnostic::warning(
                "claude-code/user-rights",
                "your user settings also allow: Bash, WebFetch"
            )
            .with_fix(
                "remove them from /home/me/.claude/settings.json, or deny them in escadre.yaml"
            )
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into()])
        ])
    );
}

#[test]
fn follows_claude_config_dir_and_ignores_unreadable_files() {
    let fs = MemoryFs::new();
    let env = [("CLAUDE_CONFIG_DIR", "/opt/claude")];
    fs.set(
        "/opt/claude/settings.json",
        r#"{ "permissions": { "ask": ["Read"], "allow": ["Edit", "Read"] } }"#,
    );
    let found = ClaudeCode.inspect(&base(), &ctx(&fs, &env)).unwrap();
    assert_eq!(
        found[0].message,
        "your user settings also allow: Read, Edit"
    );
    fs.set("/opt/claude/settings.json", "not json");
    assert_eq!(ClaudeCode.inspect(&base(), &ctx(&fs, &env)), Ok(vec![]));
}

/// Records every call, so the test sees what `remove` passes as `prune_up_to`.
#[derive(Default)]
struct RecordingFs {
    files: Mutex<BTreeMap<String, String>>,
    removed: Mutex<Vec<(String, Option<String>)>>,
}

impl FileSystem for RecordingFs {
    fn read(&self, path: &str) -> Result<Option<String>> {
        Ok(self.files.lock().unwrap().get(path).cloned())
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.files
            .lock()
            .unwrap()
            .insert(path.into(), content.into());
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
fn reads_writes_and_removes_through_ctx_fs() {
    let fs = RecordingFs::default();
    let c = ctx(&fs, &[]);
    let resource = Resource {
        channel: None,
        id: format!("file:{WS}/CLAUDE.md"),
        label: "CLAUDE.md".into(),
        content: "x".into(),
        uploads: Vec::new(),
    };
    ClaudeCode.write(&resource, &c).unwrap();
    assert_eq!(ClaudeCode.read(&resource.id, &c), Ok(Some("x".into())));
    ClaudeCode.remove(&resource.id, &c).unwrap();
    ClaudeCode
        .remove(
            &format!("file:{WS}/.claude/skills/code-review/SKILL.md"),
            &c,
        )
        .unwrap();
    assert_eq!(
        *fs.removed.lock().unwrap(),
        vec![
            (format!("{WS}/CLAUDE.md"), None),
            (
                format!("{WS}/.claude/skills/code-review/SKILL.md"),
                Some(WS.to_string())
            ),
        ]
    );
}

#[test]
fn prunes_only_inside_a_workspace_that_sits_under_a_claude_directory() {
    let fs = RecordingFs::default();
    let c = ctx(&fs, &[]);
    let ws = "/home/me/.claude/agents/x";
    let skills_ws = "/home/me/.claude/skills/w";
    for id in [
        format!("file:{ws}/CLAUDE.md"),
        format!("file:{ws}/.mcp.json"),
        format!("file:{ws}/.claude/settings.json"),
        format!("file:{ws}/.claude/skills/review/SKILL.md"),
        format!("file:{skills_ws}/.claude/skills/review/scripts/run.sh"),
    ] {
        ClaudeCode.remove(&id, &c).unwrap();
    }
    let some = |w: &str| Some(w.to_string());
    assert_eq!(
        *fs.removed.lock().unwrap(),
        vec![
            (format!("{ws}/CLAUDE.md"), None),
            (format!("{ws}/.mcp.json"), None),
            (format!("{ws}/.claude/settings.json"), some(ws)),
            (format!("{ws}/.claude/skills/review/SKILL.md"), some(ws)),
            (
                format!("{skills_ws}/.claude/skills/review/scripts/run.sh"),
                some(skills_ws)
            ),
        ]
    );
}

#[test]
fn refuses_ids_it_doesnt_render() {
    let fs = RecordingFs::default();
    fs.write("/tmp/project/unrelated.txt", "mine\n").unwrap();
    let c = ctx(&fs, &[]);
    for id in [
        "mem:/x",
        "file:/tmp/project/unrelated.txt",
        "file:/home/me/.ssh/id_ed25519",
        "file:relative/CLAUDE.md",
        "file:/CLAUDE.md",
        "file:/home/me/ws//CLAUDE.md",
        "file:/home/me/ws/./CLAUDE.md",
        "file:/home/me/ws/.claude/settings.local.json",
        "file:/home/me/ws/.claude/skills/review",
        "file:/home/me/ws/.claude/skills/x/../../../../.ssh/id_ed25519",
    ] {
        let refused = Some(Error::Message(format!("claude-code doesn't manage {id}")));
        let resource = Resource {
            channel: None,
            id: id.into(),
            label: "x".into(),
            content: "x".into(),
            uploads: Vec::new(),
        };
        assert_eq!(ClaudeCode.read(id, &c).err(), refused, "read {id}");
        assert_eq!(ClaudeCode.write(&resource, &c).err(), refused, "write {id}");
        assert_eq!(ClaudeCode.remove(id, &c).err(), refused, "remove {id}");
        assert!(!ClaudeCode.owns(id), "owns {id}");
    }
    assert_eq!(fs.files.lock().unwrap().len(), 1);
    assert_eq!(*fs.removed.lock().unwrap(), vec![]);
}

#[test]
fn declares_the_environment_it_reads() {
    assert_eq!(ClaudeCode.env(), ["CLAUDE_CONFIG_DIR"]);
}

#[test]
fn passes_the_conformance_suite() {
    let mut env = IndexMap::new();
    env.insert("GITHUB_TOKEN".to_string(), "${GITHUB_TOKEN}".to_string());
    let everything = AgentSpec {
        model: Some("opus".into()),
        skills: vec![SkillSpec {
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
        }],
        tools: vec![ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec![],
            env,
        }],
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::FilesRead)],
            ask: vec![mcp("github", "*")],
            deny: vec![Right::Builtin(BuiltinRight::Shell)],
        },
        ..base()
    };
    let elsewhere = HostInfo {
        home: "/Users/me".into(),
        env: BTreeMap::from([("CLAUDE_CONFIG_DIR".to_string(), "/opt/claude".to_string())]),
    };
    conformance(
        &ClaudeCode,
        &[
            Case::new("bare agent", base()),
            Case::new("everything", everything),
            Case::new("another host", base()).on(elsewhere),
        ],
    );
}
