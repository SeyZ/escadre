//! The agent of M8 spec §2.8 on `pi`, and helpers the `pi` tests share.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use escadre_pi::Pi;
use escadre_provider::{
    AgentSpec, BuiltinRight, FileSystem, HostInfo, PathSegment, Provider, ProviderContext, Right,
    Rights, SkillFile, SkillSpec, Sources, ToolSpec,
};
use indexmap::IndexMap;
use serde_json::Value;

pub const HOME: &str = "/home/me";
pub const W: &str = "/home/me/agents/reviewer";
pub const AGENTS_MD: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n";
pub const SKILL_MD: &str = "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n\nRead the diff, then the tests.\n";

/// A right as `escadre.yaml` writes it: `shell`, `github.*`, `github.merge_pull_request`.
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

pub fn code_review() -> SkillSpec {
    SkillSpec {
        name: "code-review".into(),
        files: vec![
            SkillFile {
                path: "SKILL.md".into(),
                content: SKILL_MD.into(),
            },
            SkillFile {
                path: "scripts/diff.sh".into(),
                content: "git diff main\n".into(),
            },
        ],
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

pub fn stdio(name: &str, command: &str, args: &[&str], env: &[(&str, &str)]) -> ToolSpec {
    ToolSpec::Stdio {
        name: name.into(),
        command: command.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        env: pairs(env),
    }
}

pub fn http(name: &str, url: &str, headers: &[(&str, &str)]) -> ToolSpec {
    ToolSpec::Http {
        name: name.into(),
        url: url.into(),
        headers: pairs(headers),
    }
}

fn pairs(entries: &[(&str, &str)]) -> IndexMap<String, String> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// §2.8's `reviewer` on `pi`, with both tools and no rights.
pub fn reviewer() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "pi".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        skills: vec![code_review()],
        tools: vec![github(), docs()],
        sources: Sources {
            workspace: Some("~/agents/reviewer".into()),
            role: "./roles/reviewer.md".into(),
            role_line: 1,
            skills: vec!["./skills/code-review".into()],
        },
        ..AgentSpec::default()
    }
}

/// §7.3's example: `reviewer` with model `anthropic/claude-opus-4-6` and its rights.
pub fn example() -> AgentSpec {
    AgentSpec {
        model: Some("anthropic/claude-opus-4-6".into()),
        rights: rights(
            &["files.read", "files.write", "shell", "github.*", "docs.*"],
            &[],
            &["github.merge_pull_request"],
        ),
        ..reviewer()
    }
}

/// `reviewer` with no tools, no skills and `rights`.
pub fn bare(rights: Rights) -> AgentSpec {
    AgentSpec {
        skills: vec![],
        tools: vec![],
        rights,
        ..reviewer()
    }
}

/// The rights pi needs to run without an error: shell and edits allowed, as its starter does.
pub fn runs(allow: &[&str], ask: &[&str], deny: &[&str]) -> Rights {
    let mut all = vec!["shell", "files.write"];
    all.extend(allow);
    rights(&all, ask, deny)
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

pub fn path(segments: &[&str]) -> Vec<PathSegment> {
    segments.iter().map(|s| PathSegment::from(*s)).collect()
}

/// The content of the rendered resource `label`, parsed.
pub fn rendered(agent: &AgentSpec, label: &str) -> Option<Value> {
    Pi.render(agent, &host())
        .unwrap()
        .into_iter()
        .find(|r| r.label == label)
        .map(|r| serde_json::from_str(&r.content).unwrap())
}

/// The server `name` of the rendered `.pi/mcp.json`, as compact JSON in file order.
pub fn server(agent: &AgentSpec, name: &str) -> String {
    rendered(agent, ".pi/mcp.json").unwrap()["mcpServers"][name].to_string()
}

/// `defaultTools` of the rendered `.pi/settings.json`, as compact JSON; `null` without one.
pub fn default_tools(agent: &AgentSpec) -> String {
    rendered(agent, ".pi/settings.json")
        .map_or(Value::Null, |settings| settings["defaultTools"].clone())
        .to_string()
}
