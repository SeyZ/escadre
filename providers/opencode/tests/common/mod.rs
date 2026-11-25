//! The agent of M8 spec §2.8 on `opencode`, its §6.3 example, and what the opencode tests read
//! back from a render.
#![allow(dead_code)]

use std::collections::BTreeMap;

use escadre_opencode::Opencode;
use escadre_provider::{
    AgentSpec, BuiltinRight, HostInfo, PathSegment, Provider, Resource, Right, Rights, SkillFile,
    SkillSpec, Sources, ToolSpec,
};

/// `~/agents/reviewer` with `home` `/home/me`.
pub const W: &str = "/home/me/agents/reviewer";

/// §2.8's instruction file.
pub const AGENTS_MD: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n";

/// `skills/code-review/SKILL.md`.
pub const SKILL_MD: &str = "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n\nRead the diff, then list the bugs and the missing tests.\n";

/// `name` as a right: a built-in, or `tool.name`.
pub fn right(name: &str) -> Right {
    BuiltinRight::from_name(name)
        .map(Right::Builtin)
        .unwrap_or_else(|| {
            let (tool, name) = name.split_once('.').unwrap();
            Right::Mcp {
                tool: tool.into(),
                name: name.into(),
            }
        })
}

pub fn rights(allow: &[&str], ask: &[&str], deny: &[&str]) -> Rights {
    let list = |names: &[&str]| names.iter().map(|n| right(n)).collect();
    Rights {
        allow: list(allow),
        ask: list(ask),
        deny: list(deny),
    }
}

/// §2.8's `github`.
pub fn github() -> ToolSpec {
    ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
        env: [(
            "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
            "${GITHUB_TOKEN}".to_string(),
        )]
        .into_iter()
        .collect(),
    }
}

/// §2.8's `docs`.
pub fn docs() -> ToolSpec {
    ToolSpec::Http {
        name: "docs".into(),
        url: "https://mcp.example.com/mcp".into(),
        headers: [(
            "Authorization".to_string(),
            "Bearer ${DOCS_TOKEN}".to_string(),
        )]
        .into_iter()
        .collect(),
    }
}

pub fn code_review() -> SkillSpec {
    SkillSpec {
        name: "code-review".into(),
        files: vec![SkillFile {
            path: "SKILL.md".into(),
            content: SKILL_MD.into(),
        }],
    }
}

/// §2.8's `reviewer` on `opencode`, with its skill and no model, tools or rights.
pub fn reviewer() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "opencode".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        skills: vec![code_review()],
        sources: Sources {
            workspace: Some("~/agents/reviewer".into()),
            role: "./roles/reviewer.md".into(),
            role_line: 1,
            skills: vec!["./skills/code-review".into()],
        },
        ..AgentSpec::default()
    }
}

/// The §6.3 example: model `anthropic/claude-sonnet-4-20250514`, tools `[github, docs]` and the
/// section's rights.
pub fn example() -> AgentSpec {
    AgentSpec {
        model: Some("anthropic/claude-sonnet-4-20250514".into()),
        tools: vec![github(), docs()],
        rights: rights(
            &["files.read", "github.get_pull_request"],
            &["files.write", "github.add_issue_comment"],
            &["shell", "web.fetch", "web.search"],
        ),
        ..reviewer()
    }
}

/// `base` allowed, then each right at its level: `allow`, `ask`, `deny`, or `unlisted` to leave
/// it out.
pub fn at_levels(base: &[&str], levels: &[(&str, &str)]) -> Rights {
    let mut lists: [Vec<&str>; 3] = [base.to_vec(), vec![], vec![]];
    for (right, level) in levels {
        match *level {
            "allow" => lists[0].push(right),
            "ask" => lists[1].push(right),
            "deny" => lists[2].push(right),
            _ => {}
        }
    }
    rights(&lists[0], &lists[1], &lists[2])
}

/// Every built-in allowed but those in `except`: what a rights row writes on its own.
pub fn allowing_all_but(except: &[&str]) -> Vec<&'static str> {
    [
        "shell",
        "files.read",
        "files.write",
        "web.fetch",
        "web.search",
    ]
    .into_iter()
    .filter(|r| !except.contains(r))
    .collect()
}

pub fn host() -> HostInfo {
    HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::new(),
    }
}

pub fn render(agent: &AgentSpec) -> Vec<Resource> {
    Opencode.render(agent, &host()).unwrap()
}

/// Each rendered resource as its id, label and content.
pub fn files(agent: &AgentSpec) -> Vec<(String, String, String)> {
    render(agent)
        .into_iter()
        .map(|r| (r.id, r.label, r.content))
        .collect()
}

/// The rendered `opencode.json`.
pub fn config(agent: &AgentSpec) -> String {
    render(agent)
        .into_iter()
        .find(|r| r.label == "opencode.json")
        .unwrap()
        .content
}

/// A top-level key of `opencode.json`, `Null` when it isn't there.
pub fn key(agent: &AgentSpec, key: &str) -> serde_json::Value {
    let config: serde_json::Value = serde_json::from_str(&config(agent)).unwrap();
    config.get(key).cloned().unwrap_or(serde_json::Value::Null)
}

/// `permission` as its keys and values, in file order; empty when it isn't written.
pub fn permission(agent: &AgentSpec) -> Vec<(String, String)> {
    match key(agent, "permission") {
        serde_json::Value::Null => Vec::new(),
        serde_json::Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| (k, v.as_str().unwrap().to_string()))
            .collect(),
        other => panic!("permission is {other}"),
    }
}

/// `(key, value)` pairs, for comparing with [`permission`].
pub fn pairs(expected: &[(&str, &str)]) -> Vec<(String, String)> {
    expected
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// The names of the servers in `mcp`, in file order.
pub fn servers(agent: &AgentSpec) -> Vec<String> {
    match key(agent, "mcp") {
        serde_json::Value::Null => Vec::new(),
        serde_json::Value::Object(map) => map.keys().cloned().collect(),
        other => panic!("mcp is {other}"),
    }
}

/// `["agents", "reviewer", ...rest]`.
pub fn at(rest: &[&str]) -> Vec<PathSegment> {
    ["agents", "reviewer"]
        .iter()
        .chain(rest)
        .map(|k| PathSegment::from(*k))
        .collect()
}

/// `id` of `W/<label>`.
pub fn id(label: &str) -> String {
    format!("file:{W}/{label}")
}

/// The §6.3 example's `opencode.json` with its keys reordered at every level (top level, agent
/// entry, servers), four-space indentation, arrays on one line and no final newline.
pub const REORDERED: &str = r#"{
    "mcp": {
        "github": {
            "environment": {
                "GITHUB_PERSONAL_ACCESS_TOKEN": "{env:GITHUB_TOKEN}"
            },
            "command": ["npx", "-y", "@modelcontextprotocol/server-github"],
            "type": "local"
        },
        "docs": {
            "headers": {"Authorization": "Bearer {env:DOCS_TOKEN}"},
            "url": "https://mcp.example.com/mcp",
            "type": "remote"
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
    "agent": {
        "reviewer": {
            "model": "anthropic/claude-sonnet-4-20250514",
            "mode": "primary",
            "description": "Managed by Escadre. Edit escadre.yaml instead. Subagents are turned off, so they can't get around its rules."
        }
    },
    "default_agent": "reviewer",
    "$schema": "https://opencode.ai/config.json"
}"#;

/// The same file with tabs, comments and trailing commas (JSON5), and its `permission` keys in
/// an order that changes no rule OpenCode applies: built-ins last and reversed, each server's
/// keys after its `<tool>_*`, levels mixed.
pub const COMMENTED: &str = "// Escadre's agent\n{\n\t\"$schema\": \"https://opencode.ai/config.json\",\n\t\"default_agent\": \"reviewer\",\n\t\"agent\": {\"reviewer\": {\"description\": \"Managed by Escadre. Edit escadre.yaml instead. Subagents are turned off, so they can't get around its rules.\", \"mode\": \"primary\", \"model\": \"anthropic/claude-sonnet-4-20250514\"}},\n\t\"permission\": {\n\t\t\"github_*\": \"ask\",\n\t\t\"docs_*\": \"ask\",\n\t\t\"github_add_issue_comment\": \"ask\", /* asked */\n\t\t\"task\": \"deny\",\n\t\t\"github_get_pull_request\": \"allow\",\n\t\t\"codesearch\": \"deny\",\n\t\t\"websearch\": \"deny\",\n\t\t\"webfetch\": \"deny\",\n\t\t\"edit\": \"ask\",\n\t\t\"bash\": \"deny\",\n\t},\n\t\"mcp\": {\n\t\t\"github\": {\"type\": \"local\", \"command\": [\"npx\", \"-y\", \"@modelcontextprotocol/server-github\"], \"environment\": {\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"{env:GITHUB_TOKEN}\"}},\n\t\t\"docs\": {\"type\": \"remote\", \"url\": \"https://mcp.example.com/mcp\", \"headers\": {\"Authorization\": \"Bearer {env:DOCS_TOKEN}\"},},\n\t},\n}\n";
