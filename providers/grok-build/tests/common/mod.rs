//! What the `grok-build` tests share: the agent of M8 spec §2.8 and small builders.
#![allow(dead_code)]

use escadre_grok_build::GrokBuild;
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, HostInfo, PathSegment, Provider, Resource, Right, Rights,
    SkillFile, SkillSpec, ToolSpec,
};
use indexmap::IndexMap;

/// `~/agents/reviewer` with `home` `/home/me`.
pub const W: &str = "/home/me/agents/reviewer";

/// The first two lines of `.grok/config.toml`.
pub const HEADER: &str = "# Managed by Escadre. Edit escadre.yaml instead.\n\n";

/// `skills/code-review/SKILL.md`.
pub const SKILL_MD: &str = "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n\nRead the diff, then list each bug and each missing test.\n";

/// `example()`'s `AGENTS.md` as you might write it by hand: no header, no trailing newline.
pub const ROLE_VARIANT: &str = "You review pull requests.";

/// `example()`'s `.grok/config.toml` (M8 spec §9.3) as you might write it by hand: no header,
/// tables and keys in another order, other quoting, indentation and comments, dotted keys and
/// a sub-table, and no trailing newline.
pub const CONFIG_VARIANT: &str = r#"# reviewer's servers
[mcp_servers.github]
  args = [
    '-y',
    "@modelcontextprotocol/server-github",
  ]
  command = 'npx'   # from npm

  [mcp_servers.github.env]
  GITHUB_PERSONAL_ACCESS_TOKEN = "${GITHUB_TOKEN}"

[permission]
deny = [ "MCPTool(github__merge_pull_request)" ]
ask=["MCPTool(github__add_issue_comment)"]
allow = ["MCPTool(github__get_pull_request)",]

[mcp_servers.docs]
headers.Authorization = "Bearer ${DOCS_TOKEN}"
url = "https://mcp.example.com/mcp""#;

/// `name` as a right: a built-in, or `<tool>.<name>`.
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

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

pub fn stdio(name: &str, command: &str, args: &[&str], env: &[(&str, &str)]) -> ToolSpec {
    ToolSpec::Stdio {
        name: name.into(),
        command: command.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        env: map(env),
    }
}

pub fn http(name: &str, url: &str, headers: &[(&str, &str)]) -> ToolSpec {
    ToolSpec::Http {
        name: name.into(),
        url: url.into(),
        headers: map(headers),
    }
}

/// §2.8's `github`.
pub fn github() -> ToolSpec {
    stdio(
        "github",
        "npx",
        &["-y", "@modelcontextprotocol/server-github"],
        &[("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}")],
    )
}

/// §2.8's `docs`.
pub fn docs() -> ToolSpec {
    http(
        "docs",
        "https://mcp.example.com/mcp",
        &[("Authorization", "Bearer ${DOCS_TOKEN}")],
    )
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

/// `reviewer` in `W`, with no skill and no tool.
pub fn agent(allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "grok-build".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        rights: rights(allow, ask, deny),
        ..Default::default()
    }
}

/// `agent` with `tools`.
pub fn with_tools(mut agent: AgentSpec, tools: Vec<ToolSpec>) -> AgentSpec {
    agent.tools = tools;
    agent
}

/// The §2.8 agent with §9.3's tools and rights.
pub fn example() -> AgentSpec {
    AgentSpec {
        skills: vec![code_review()],
        tools: vec![github(), docs()],
        ..agent(
            &["files.read", "web.search", "github.get_pull_request"],
            &["github.add_issue_comment"],
            &["github.merge_pull_request"],
        )
    }
}

pub fn host() -> HostInfo {
    HostInfo {
        home: "/home/me".into(),
        env: Default::default(),
    }
}

/// The resource `file:W/<label>`.
pub fn file(label: &str, content: &str) -> Resource {
    Resource {
        channel: None,
        id: format!("file:{W}/{label}"),
        label: label.into(),
        content: content.into(),
        uploads: Vec::new(),
    }
}

/// `.grok/config.toml` as `render` writes it for `agent`, `None` when it writes none.
pub fn config(agent: &AgentSpec) -> Option<String> {
    GrokBuild
        .render(agent, &host())
        .unwrap()
        .into_iter()
        .find(|r| r.label == ".grok/config.toml")
        .map(|r| r.content)
}

/// `["agents", "reviewer", ...rest]`.
pub fn at(rest: &[&str]) -> Vec<PathSegment> {
    ["agents", "reviewer"]
        .iter()
        .chain(rest)
        .map(|key| PathSegment::from(*key))
        .collect()
}

/// An error about `reviewer` at `["agents", "reviewer", ...rest]`.
pub fn error(code: &str, message: &str, fix: &str, rest: &[&str]) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(at(rest))
}

/// A warning about `reviewer` at `["agents", "reviewer", ...rest]`.
pub fn warning(code: &str, message: &str, fix: &str, rest: &[&str]) -> Diagnostic {
    Diagnostic::warning(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(at(rest))
}
