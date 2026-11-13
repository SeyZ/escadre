//! `check` (M6 spec §5.9): every row, its message, fix and path, in table order.

mod common;

use common::{SKILL_MD, mcp, path, researcher, skill, url_tool};
use escadre_claude_managed_agents::ClaudeManagedAgents;
use escadre_provider::{
    AgentSpec, Budget, BuiltinRight, Diagnostic, PathSegment, Provider, Right, Rights, SkillFile,
    ToolSpec,
};
use indexmap::IndexMap;

fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    ClaudeManagedAgents.check(agent)
}

fn error(code: &str, message: &str, fix: Option<&str>, at: &[&str]) -> Diagnostic {
    let d = Diagnostic::error(format!("claude-managed-agents/{code}"), message);
    let d = match fix {
        Some(fix) => d.with_fix(fix),
        None => d,
    };
    d.with_agent("researcher").with_path(path(at))
}

fn warning(code: &str, message: &str, fix: &str, at: &[&str]) -> Diagnostic {
    Diagnostic::warning(format!("claude-managed-agents/{code}"), message)
        .with_fix(fix)
        .with_agent("researcher")
        .with_path(path(at))
}

#[test]
fn warns_about_the_spec_example_in_check_order() {
    assert_eq!(
        check(&researcher()),
        [
            warning(
                "vault-credential",
                "claude-managed-agents takes tool credentials from a vault when a session starts, so Escadre doesn't send the Authorization header of tools.docs",
                "add a static_bearer credential for https://mcp.example.com/mcp to the vault your sessions use",
                &["tools", "docs", "headers", "Authorization"],
            ),
            warning(
                "experimental",
                "claude-managed-agents support for rights, which a session can override, is experimental",
                "start sessions with the agent's id and no agent_with_overrides, so they use its latest version",
                &["agents", "researcher", "rights"],
            ),
            warning(
                "experimental",
                "claude-managed-agents support for custom skills is experimental",
                "after apply, check that researcher lists cite-sources in the account",
                &["agents", "researcher", "skills"],
            ),
        ]
    );
}

/// `researcher` without rights, skills and tools: nothing to report.
fn bare() -> AgentSpec {
    AgentSpec {
        rights: Rights::default(),
        skills: vec![],
        tools: vec![],
        ..researcher()
    }
}

#[test]
fn accepts_a_bare_agent() {
    assert_eq!(check(&bare()), vec![]);
}

#[test]
fn needs_a_full_model_id_and_no_budget() {
    let model = |m: Option<&str>| {
        check(&AgentSpec {
            model: m.map(str::to_string),
            ..bare()
        })
    };
    assert_eq!(
        model(None),
        [error(
            "needs-model",
            "claude-managed-agents needs a model",
            Some("add model, e.g. model: claude-opus-5-5"),
            &["agents", "researcher"]
        )]
    );
    for bad in [
        "opus",
        "claude",
        "claude-",
        "Claude-opus-5",
        "claude-Opus",
        "claude-opus 5",
        "claude-_x",
        "anthropic/claude-opus-5",
    ] {
        assert_eq!(
            model(Some(bad)),
            [error(
                "model-format",
                &format!(
                    "claude-managed-agents needs a model id like claude-opus-5-5, not \"{bad}\""
                ),
                Some("use a full model id"),
                &["agents", "researcher", "model"]
            )],
            "{bad}"
        );
    }
    for good in [
        "claude-opus-5-5",
        "claude-sonnet-4.5",
        "claude-3-haiku-20240307",
        "claude-x",
    ] {
        assert_eq!(model(Some(good)), vec![], "{good}");
    }
    let budget = AgentSpec {
        budget: Some(Budget {
            amount: 50.0,
            currency: "usd".into(),
            period: "month".into(),
        }),
        workspace: Some("/w".into()),
        ..bare()
    };
    assert_eq!(
        check(&budget),
        [
            error(
                "no-budget",
                "claude-managed-agents has no spend limits per agent, but budget is set",
                Some("remove budget, or move researcher to a provider that supports it"),
                &["agents", "researcher", "budget"]
            ),
            warning(
                "no-workspace",
                "claude-managed-agents runs agents in a cloud sandbox, so workspace isn't used",
                "remove workspace from researcher",
                &["agents", "researcher", "workspace"]
            ),
        ]
    );
}

#[test]
fn counts_the_role_in_characters_after_its_trailing_newlines() {
    let role = |text: String| {
        check(&AgentSpec {
            role: text,
            ..bare()
        })
    };
    assert_eq!(role(format!("{}\n\n", "é".repeat(100_000))), vec![]);
    assert_eq!(
        role("é".repeat(123_456)),
        [error(
            "role-too-long",
            "the role of researcher has 123456 characters, claude-managed-agents accepts 100000",
            Some("shorten the role file of researcher"),
            &["agents", "researcher", "role"]
        )]
    );
}

#[test]
fn takes_url_tools_without_variables_or_headers() {
    let stdio = ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec![],
        env: IndexMap::new(),
    };
    let long = format!("https://mcp.example.com/{}", "a".repeat(2077));
    let agent = AgentSpec {
        tools: vec![
            stdio,
            url_tool(
                "docs",
                "https://mcp.example.com/${TENANT}",
                &[
                    ("X-Team", "core"),
                    ("authorization", "Bearer ${DOCS_TOKEN}"),
                ],
            ),
            url_tool("long", &long, &[("Authorization", "Token ${X}")]),
            url_tool(
                "ok",
                "https://ok.example/mcp",
                &[("AUTHORIZATION", "Bearer ${OK_TOKEN}")],
            ),
        ],
        ..bare()
    };
    assert_eq!(
        check(&agent),
        [
            error(
                "stdio-tool",
                "claude-managed-agents connects to MCP servers by url, but tool github runs a command",
                Some(
                    "use a remote MCP server url, or move researcher to a provider that runs local servers"
                ),
                &["agents", "researcher", "tools", "0"]
            ),
            error(
                "variable",
                "claude-managed-agents doesn't expand variables in tools.docs.url",
                Some("write the url without variables"),
                &["tools", "docs", "url"]
            ),
            error(
                "url-too-long",
                "tools.long.url has 2101 characters, claude-managed-agents accepts 2048",
                None,
                &["tools", "long", "url"]
            ),
            error(
                "tool-headers",
                "claude-managed-agents can't send the X-Team header of tools.docs",
                Some("remove it from tools.docs, or give researcher a tool without it"),
                &["tools", "docs", "headers", "X-Team"]
            ),
            error(
                "tool-headers",
                "claude-managed-agents can't send the Authorization header of tools.long",
                Some("remove it from tools.long, or give researcher a tool without it"),
                &["tools", "long", "headers", "Authorization"]
            ),
            warning(
                "vault-credential",
                "claude-managed-agents takes tool credentials from a vault when a session starts, so Escadre doesn't send the authorization header of tools.docs",
                "add a static_bearer credential for https://mcp.example.com/${TENANT} to the vault your sessions use",
                &["tools", "docs", "headers", "authorization"]
            ),
            warning(
                "vault-credential",
                "claude-managed-agents takes tool credentials from a vault when a session starts, so Escadre doesn't send the AUTHORIZATION header of tools.ok",
                "add a static_bearer credential for https://ok.example/mcp to the vault your sessions use",
                &["tools", "ok", "headers", "AUTHORIZATION"]
            ),
        ]
    );
}

#[test]
fn ignores_tools_a_wildcard_deny_leaves_out() {
    let mut rights = Rights::default();
    rights.deny.push(mcp("github", "*"));
    let agent = AgentSpec {
        tools: vec![ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec![],
            env: IndexMap::new(),
        }],
        rights,
        ..bare()
    };
    let codes: Vec<String> = check(&agent).into_iter().map(|d| d.code).collect();
    assert_eq!(codes, ["claude-managed-agents/experimental"]);
}

#[test]
fn connects_to_twenty_servers_at_most() {
    let tools = |n: usize| -> Vec<ToolSpec> {
        (0..n)
            .map(|i| url_tool(&format!("t{i}"), &format!("https://t{i}.example/mcp"), &[]))
            .collect()
    };
    assert_eq!(
        check(&AgentSpec {
            tools: tools(20),
            ..bare()
        }),
        vec![]
    );
    assert_eq!(
        check(&AgentSpec {
            tools: tools(23),
            ..bare()
        }),
        [error(
            "too-many-tools",
            "claude-managed-agents agents can connect to 20 MCP servers, researcher has 23",
            Some("remove some tools from researcher"),
            &["agents", "researcher", "tools"]
        )]
    );
}

#[test]
fn refuses_a_tool_of_a_denied_server() {
    let agent = AgentSpec {
        tools: vec![url_tool("github", "https://gh.example/mcp", &[])],
        rights: Rights {
            allow: vec![mcp("github", "get_issue")],
            ask: vec![mcp("github", "create_issue")],
            deny: vec![mcp("github", "*")],
        },
        ..bare()
    };
    let found = check(&agent);
    assert_eq!(
        found[..2],
        [
            error(
                "denied-server-tool",
                "github.* is denied, so claude-managed-agents can't also allow github.get_issue",
                Some("remove github.get_issue, or move github.* out of deny"),
                &["agents", "researcher", "rights", "allow"]
            ),
            error(
                "denied-server-tool",
                "github.* is denied, so claude-managed-agents can't also ask before github.create_issue",
                Some("remove github.create_issue, or move github.* out of deny"),
                &["agents", "researcher", "rights", "ask"]
            ),
        ]
    );
    assert_eq!(found.len(), 3, "and the experimental warning");
}

#[test]
fn checks_skills_as_the_skills_api_does() {
    let front = |body: &str| skill("x", body);
    let mut big = skill("big", SKILL_MD);
    big.files.push(SkillFile {
        path: "data.bin".into(),
        content: "a".repeat(31_200_000),
    });
    let mut quoted = skill("odd", SKILL_MD);
    quoted.files.push(SkillFile {
        path: "a\"b.md".into(),
        content: String::new(),
    });
    let long = skill(&"l".repeat(227), SKILL_MD);
    let agent = AgentSpec {
        skills: vec![
            front("# no front matter\n"),
            front("---\nname: Code Review\ndescription: \"<b>bold</b>\"\n---\n"),
            front("---\nname: claude-helper\ndescription: ''\n---\n"),
            big,
            long,
            quoted,
            skill("fine", SKILL_MD),
        ],
        rights: Rights {
            deny: vec![Right::Builtin(BuiltinRight::FilesRead)],
            ..Rights::default()
        },
        ..bare()
    };
    let skill_error = |code: &str, message: &str, fix: Option<&str>, i: &str| {
        error(code, message, fix, &["agents", "researcher", "skills", i])
    };
    let rename = "skill name \"{}\" in x/SKILL.md should use lowercase letters, digits and hyphens, at most 64, without \"anthropic\" or \"claude\"";
    assert_eq!(
        check(&agent)[1..],
        [
            skill_error(
                "skill-front-matter",
                "x/SKILL.md needs front matter with a name and a description",
                Some("start it with ---, then name: and description: lines, then ---"),
                "0"
            ),
            skill_error(
                "skill-name",
                &rename.replace("{}", "Code Review"),
                Some("rename it in the front matter"),
                "1"
            ),
            skill_error(
                "skill-name",
                &rename.replace("{}", "claude-helper"),
                Some("rename it in the front matter"),
                "2"
            ),
            skill_error(
                "skill-description",
                "the description in x/SKILL.md should have 1 to 1024 characters and no XML tags",
                None,
                "1"
            ),
            skill_error(
                "skill-description",
                "the description in x/SKILL.md should have 1 to 1024 characters and no XML tags",
                None,
                "2"
            ),
            skill_error(
                "skill-size",
                "big holds 31.2 MB, claude-managed-agents accepts skills under 30 MB",
                None,
                "3"
            ),
            skill_error(
                "skill-label",
                "the skill folder name of lllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllllll is too long for claude-managed-agents (its label would have 270 characters, 255 at most)",
                Some("shorten the folder name"),
                "4"
            ),
            skill_error(
                "skill-path",
                "odd has a file name claude-managed-agents can't upload: a\"b.md",
                Some("rename that file"),
                "5"
            ),
            error(
                "skills-need-read",
                "claude-managed-agents loads skills with the read tool, so researcher can't have skills while files.read is denied",
                Some("allow or ask before files.read, or remove skills from researcher"),
                &["agents", "researcher", "rights", "deny"]
            ),
            warning(
                "experimental",
                "claude-managed-agents support for custom skills is experimental",
                "after apply, check that researcher lists x in the account",
                &["agents", "researcher", "skills"]
            ),
        ]
    );
}

#[test]
fn refuses_a_skill_folder_name_it_cant_upload() {
    // The uploaded file name is `<skill>/<path>`, so the folder name counts.
    let agent = AgentSpec {
        skills: vec![
            skill("a\"b", SKILL_MD),
            skill("line\nbreak", SKILL_MD),
            skill("back\\slash", SKILL_MD),
        ],
        ..bare()
    };
    let paths: Vec<(String, Vec<PathSegment>)> = check(&agent)
        .into_iter()
        .filter(|d| d.code == "claude-managed-agents/skill-path")
        .map(|d| (d.message, d.path))
        .collect();
    let at = |i: &str| path(&["agents", "researcher", "skills", i]);
    assert_eq!(
        paths,
        [
            (
                "a\"b has a file name claude-managed-agents can't upload: a\"b/SKILL.md".into(),
                at("0")
            ),
            (
                "line\nbreak has a file name claude-managed-agents can't upload: line\nbreak/SKILL.md"
                    .into(),
                at("1")
            ),
            (
                "back\\slash has a file name claude-managed-agents can't upload: back\\slash/SKILL.md"
                    .into(),
                at("2")
            ),
        ]
    );
}
