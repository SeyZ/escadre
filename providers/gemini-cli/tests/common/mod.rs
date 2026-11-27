//! The agent of M8 spec §2.8 on `gemini-cli`, and the diagnostics most tests expect.
#![allow(dead_code)]

use std::collections::BTreeMap;

use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, HostInfo, PathSegment, Right, Rights, SkillFile,
    SkillSpec, Sources, ToolSpec,
};
use indexmap::IndexMap;

pub const HOME: &str = "/home/me";
/// `~/agents/reviewer` on a host whose home is `/home/me`.
pub const W: &str = "/home/me/agents/reviewer";
pub const SKILL_MD: &str = "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n\nRead the diff, then list each bug and each missing test.\n";
/// The instruction file of every section (§2.8).
pub const GEMINI_MD: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n";

pub fn host() -> HostInfo {
    HostInfo {
        home: HOME.into(),
        env: BTreeMap::new(),
    }
}

pub fn builtin(right: BuiltinRight) -> Right {
    Right::Builtin(right)
}

pub fn mcp(tool: &str, name: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    }
}

pub fn map(entries: &[(&str, &str)]) -> IndexMap<String, String> {
    entries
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

/// §2.8's `docs`, which `gemini-cli` rejects for its header variable (§4.5).
pub fn docs() -> ToolSpec {
    http(
        "docs",
        "https://mcp.example.com/mcp",
        &[("Authorization", "Bearer ${DOCS_TOKEN}")],
    )
}

pub fn skill(name: &str, files: &[(&str, &str)]) -> SkillSpec {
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

/// §2.8's agent on `gemini-cli`, keeping `github` (§4.3), with no rights.
pub fn reviewer() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "gemini-cli".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        skills: vec![skill("code-review", &[("SKILL.md", SKILL_MD)])],
        tools: vec![github()],
        sources: Sources {
            workspace: Some("~/agents/reviewer".into()),
            role: "./roles/reviewer.md".into(),
            role_line: 1,
            skills: vec!["./skills/code-review".into()],
        },
        ..AgentSpec::default()
    }
}

/// `reviewer` without tools, so only the built-in rights are unlisted.
pub fn no_tools() -> AgentSpec {
    AgentSpec {
        tools: Vec::new(),
        ..reviewer()
    }
}

/// §4.3's rights: `allow: [files.read]`, `ask: [files.write]`, `deny: [github.merge_pull_request]`.
pub fn example() -> AgentSpec {
    AgentSpec {
        rights: Rights {
            allow: vec![builtin(BuiltinRight::FilesRead)],
            ask: vec![builtin(BuiltinRight::FilesWrite)],
            deny: vec![mcp("github", "merge_pull_request")],
        },
        ..reviewer()
    }
}

pub fn with_rights(agent: AgentSpec, allow: &[Right], ask: &[Right], deny: &[Right]) -> AgentSpec {
    AgentSpec {
        rights: Rights {
            allow: allow.to_vec(),
            ask: ask.to_vec(),
            deny: deny.to_vec(),
        },
        ..agent
    }
}

/// `["agents", "reviewer", ...rest]`.
pub fn path(rest: &[&str]) -> Vec<PathSegment> {
    ["agents", "reviewer"]
        .iter()
        .chain(rest)
        .map(|key| PathSegment::from(*key))
        .collect()
}

/// `gemini-cli/unlisted-unverified`, naming `rights`.
pub fn unverified(rights: &str) -> Diagnostic {
    Diagnostic::warning(
        "gemini-cli/unlisted-unverified",
        format!("gemini-cli may not ask before {rights} when escadre.yaml doesn't list them"),
    )
    .with_fix("list them where gemini-cli can enforce them, or check its behavior after apply")
    .with_agent("reviewer")
    .with_path(path(&["rights"]))
}

/// `gemini-cli/experimental` for an allowed `files.read`.
pub fn files_read_experimental() -> Diagnostic {
    Diagnostic::warning(
        "gemini-cli/experimental",
        "Escadre's gemini-cli support for allowing files.read, which relies on Gemini CLI's built-in policy, is experimental",
    )
    .with_fix("check that reviewer reads files without asking after apply, or remove files.read from allow")
    .with_agent("reviewer")
    .with_path(path(&["rights", "allow"]))
}

/// `gemini-cli/shell-bypass` for an asked `files.write`. Neither level of `shell` works on
/// `gemini-cli`, so the fix moves the agent instead, as on `pi`.
pub fn files_write_bypass() -> Diagnostic {
    Diagnostic::warning(
        "gemini-cli/shell-bypass",
        "reviewer can get around its files.write rules through shell commands, which run without asking",
    )
    .with_fix("move reviewer to a provider that can deny shell or ask before it")
    .with_agent("reviewer")
    .with_path(path(&["rights"]))
}

/// The `.gemini/settings.json` of an agent with no model and no kept tool.
pub fn settings(mode: &str) -> String {
    format!("{{\n  \"general\": {{\n    \"defaultApprovalMode\": \"{mode}\"\n  }}\n}}\n")
}
