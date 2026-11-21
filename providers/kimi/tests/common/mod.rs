//! The agents, values and contexts the kimi tests share: M8 spec §2.8's example and §8.3's
//! rights.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use escadre_kimi::Kimi;
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, FileSystem, HostInfo, Provider, ProviderContext, Resource,
    Right, Rights, Secret, SkillFile, SkillSpec, Sources, ToolSpec,
};
use indexmap::IndexMap;

pub const HOME: &str = "/home/me";
pub const W: &str = "/home/me/agents/reviewer";

/// `skills/code-review/SKILL.md` of §2.8.
pub const SKILL_MD: &str = "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n\nRead the diff, then list the bugs and the missing tests.\n";

/// A right as `escadre.yaml` writes it.
pub fn right(text: &str) -> Right {
    match BuiltinRight::from_name(text) {
        Some(builtin) => Right::Builtin(builtin),
        None => {
            let (tool, name) = text.split_once('.').unwrap();
            Right::Mcp {
                tool: tool.into(),
                name: name.into(),
            }
        }
    }
}

pub fn rights(allow: &[&str], ask: &[&str], deny: &[&str]) -> Rights {
    let list = |texts: &[&str]| texts.iter().map(|t| right(t)).collect();
    Rights {
        allow: list(allow),
        ask: list(ask),
        deny: list(deny),
    }
}

pub fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// §2.8's `github`.
pub fn github() -> ToolSpec {
    ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
        env: map(&[("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}")]),
    }
}

/// §2.8's `docs`.
pub fn docs() -> ToolSpec {
    ToolSpec::Http {
        name: "docs".into(),
        url: "https://mcp.example.com/mcp".into(),
        headers: map(&[("Authorization", "Bearer ${DOCS_TOKEN}")]),
    }
}

/// A stdio tool named `name` running `cmd`, with nothing else.
pub fn stdio(name: &str) -> ToolSpec {
    ToolSpec::Stdio {
        name: name.into(),
        command: "cmd".into(),
        args: vec![],
        env: IndexMap::new(),
    }
}

pub fn skill_with(skill_md: &str) -> SkillSpec {
    SkillSpec {
        name: "code-review".into(),
        files: vec![SkillFile {
            path: "SKILL.md".into(),
            content: skill_md.into(),
        }],
    }
}

/// §2.8's `code-review`.
pub fn skill() -> SkillSpec {
    skill_with(SKILL_MD)
}

/// `reviewer` with its workspace and role, and nothing else: every built-in right unlisted.
pub fn minimal() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "kimi".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        sources: Sources {
            workspace: Some("~/agents/reviewer".into()),
            role: "./roles/reviewer.md".into(),
            role_line: 1,
            skills: vec![],
        },
        ..AgentSpec::default()
    }
}

/// `minimal()` with `rights`.
pub fn with_rights(allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    AgentSpec {
        rights: rights(allow, ask, deny),
        ..minimal()
    }
}

/// `minimal()` with `tools` and `rights`.
pub fn with_tools(tools: Vec<ToolSpec>, allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    AgentSpec {
        tools,
        ..with_rights(allow, ask, deny)
    }
}

/// §2.8's agent on `kimi`: tools `[github, docs]`, the skill, no rights.
pub fn reviewer() -> AgentSpec {
    AgentSpec {
        skills: vec![skill()],
        tools: vec![github(), docs()],
        sources: Sources {
            skills: vec!["./skills/code-review".into()],
            ..minimal().sources
        },
        ..minimal()
    }
}

/// §8.3's example: `reviewer()` with `allow: [files.write, github.*, docs.*]` and
/// `deny: [github.merge_pull_request]`.
pub fn example() -> AgentSpec {
    AgentSpec {
        rights: rights(
            &["files.write", "github.*", "docs.*"],
            &[],
            &["github.merge_pull_request"],
        ),
        ..reviewer()
    }
}

/// `agent` with §8.3's values: `GITHUB_TOKEN=ghp_example123`, `DOCS_TOKEN=docs-example-456`.
pub fn with_values(agent: AgentSpec) -> AgentSpec {
    let values = [
        ("GITHUB_TOKEN", "ghp_example123"),
        ("DOCS_TOKEN", "docs-example-456"),
    ];
    AgentSpec {
        vars: values
            .iter()
            .map(|(k, v)| (k.to_string(), Secret::new(v.to_string())))
            .collect(),
        ..agent
    }
}

/// `agent` with a placeholder for each variable it materializes, as state hashes it.
pub fn with_placeholders(agent: AgentSpec) -> AgentSpec {
    let vars = Kimi
        .materializes(&agent)
        .iter()
        .map(|name| (name.clone(), Secret::placeholder(name)))
        .collect();
    AgentSpec { vars, ..agent }
}

pub fn host() -> HostInfo {
    HostInfo {
        home: HOME.into(),
        env: BTreeMap::new(),
    }
}

pub fn ctx(fs: &dyn FileSystem) -> ProviderContext<'_> {
    ProviderContext {
        fs,
        home: HOME.into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    }
}

pub fn render(agent: &AgentSpec) -> Vec<Resource> {
    Kimi.render(agent, &host()).unwrap()
}

/// The content of the rendered resource labeled `label`.
pub fn content(agent: &AgentSpec, label: &str) -> Option<String> {
    render(agent)
        .into_iter()
        .find(|r| r.label == label)
        .map(|r| r.content)
}

/// The agent file's `tools` and `disallowedTools`, read back from its flow lists.
pub fn lists(agent: &AgentSpec) -> [Vec<String>; 2] {
    let file = content(agent, &format!(".kimi-code/agents/{}.md", agent.name)).unwrap();
    let list = |key: &str| -> Vec<String> {
        let line = file
            .lines()
            .find_map(|line| line.strip_prefix(&format!("{key}: [")))
            .unwrap();
        let items = line.strip_suffix(']').unwrap();
        if items.is_empty() {
            return Vec::new();
        }
        items
            .split(", ")
            .map(|item| item.trim_matches('"').to_string())
            .collect()
    };
    [list("tools"), list("disallowedTools")]
}

/// The names of the servers `.kimi-code/mcp.json` starts, in its order.
pub fn servers(agent: &AgentSpec) -> Vec<String> {
    let Some(json) = content(agent, ".kimi-code/mcp.json") else {
        return Vec::new();
    };
    let value: serde_json::Value = serde_json::from_str(&json).unwrap();
    value["mcpServers"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

/// `["Read", "Grep", "Glob", "ReadMediaFile"]` with `more` after them.
pub fn reads_and(more: &[&str]) -> Vec<String> {
    ["Read", "Grep", "Glob", "ReadMediaFile"]
        .iter()
        .chain(more)
        .map(|s| s.to_string())
        .collect()
}

pub fn strings(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| s.to_string()).collect()
}

/// The warning every agent gets (§8.7): it starts through its agent file.
pub fn started(name: &str, workspace: &str) -> Diagnostic {
    Diagnostic::warning(
        "kimi/experimental",
        "kimi support for agents started with kimi --agent-file is experimental",
    )
    .with_fix(format!(
        "start {name} in {workspace} with kimi --agent-file .kimi-code/agents/{name}.md; plain kimi doesn't load its rights"
    ))
    .with_agent(name)
    .with_path(vec!["agents".into(), name.into()])
}

/// `started` for `reviewer` in `~/agents/reviewer`.
pub fn reviewer_started() -> Diagnostic {
    started("reviewer", "~/agents/reviewer")
}

/// The warning an agent with skills gets (§8.7).
pub fn project_skills() -> Diagnostic {
    Diagnostic::warning(
        "kimi/experimental",
        "kimi support for project skills in .kimi-code/skills is experimental",
    )
    .with_fix("check that kimi lists reviewer's skills after apply")
    .with_agent("reviewer")
    .with_path(vec!["agents".into(), "reviewer".into(), "skills".into()])
}
