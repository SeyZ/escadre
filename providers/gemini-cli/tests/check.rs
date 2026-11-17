//! `check`'s rows for the workspace, budget, skills and role (M8 spec §4.6, §4.7, §2.7), each
//! on its own, with its exact message, fix and path.

mod common;

use common::*;
use escadre_gemini_cli::GeminiCli;
use escadre_provider::{AgentSpec, Budget, Diagnostic, PathSegment, Provider, Sources};

/// What every agent without rights and tools also gets.
fn builtins_unverified() -> Diagnostic {
    unverified("shell, web.fetch, web.search")
}

fn skill_row(message: &str, fix: &str) -> Diagnostic {
    let mut at = path(&["skills"]);
    at.push(PathSegment::Index(0));
    Diagnostic::error("gemini-cli/skill-front-matter", message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(at)
}

fn role_import(line: usize, file: &str, target: &str) -> Diagnostic {
    Diagnostic::warning(
        "gemini-cli/role-import",
        format!("gemini-cli reads line {line} of {file} as an import of {target}"),
    )
    .with_fix("reword that line if it isn't meant to pull in a file")
    .with_agent("reviewer")
    .with_path(path(&["role"]))
}

fn with_skill_md(content: &str) -> AgentSpec {
    AgentSpec {
        skills: vec![skill("code-review", &[("SKILL.md", content)])],
        ..no_tools()
    }
}

fn with_role(role: &str, role_line: usize) -> AgentSpec {
    let agent = no_tools();
    AgentSpec {
        role: role.into(),
        sources: Sources {
            role_line,
            ..agent.sources.clone()
        },
        ..agent
    }
}

#[test]
fn needs_a_workspace() {
    let agent = AgentSpec {
        workspace: None,
        ..no_tools()
    };
    assert_eq!(
        GeminiCli.check(&agent),
        [
            Diagnostic::error("gemini-cli/needs-workspace", "gemini-cli needs a workspace")
                .with_fix("add workspace: ./agents/reviewer")
                .with_agent("reviewer")
                .with_path(path(&[])),
            builtins_unverified(),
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
        ..no_tools()
    };
    assert_eq!(
        GeminiCli.check(&agent),
        [
            Diagnostic::error(
                "gemini-cli/no-budget",
                "gemini-cli has no spend limits Escadre can set, but budget is set"
            )
            .with_fix("remove budget, or move reviewer to a provider that supports it")
            .with_agent("reviewer")
            .with_path(path(&["budget"])),
            builtins_unverified(),
        ]
    );
}

#[test]
fn sets_any_model_without_a_diagnostic() {
    let agent = AgentSpec {
        model: Some("gemini-2.5-flash".into()),
        ..no_tools()
    };
    assert_eq!(GeminiCli.check(&agent), [builtins_unverified()]);
}

#[test]
fn needs_skill_front_matter() {
    assert_eq!(
        GeminiCli.check(&with_skill_md("# Code review\n")),
        [
            builtins_unverified(),
            skill_row(
                "./skills/code-review/SKILL.md has no front matter, and gemini-cli needs its name and description",
                "start it with front matter holding name: code-review and a description",
            ),
        ]
    );
}

#[test]
fn needs_a_name_and_a_description_in_skill_front_matter() {
    assert_eq!(
        GeminiCli.check(&with_skill_md("---\nname: code-review\n---\n")),
        [
            builtins_unverified(),
            skill_row(
                "./skills/code-review/SKILL.md has no description in its front matter, and gemini-cli needs one",
                "add description: <one line> to its front matter",
            ),
        ]
    );
    assert_eq!(
        GeminiCli.check(&with_skill_md(
            "---\ndescription: Review a pull request for bugs and missing tests.\n---\n"
        )),
        [
            builtins_unverified(),
            skill_row(
                "./skills/code-review/SKILL.md has no name in its front matter, and gemini-cli needs one",
                "add name: code-review to its front matter",
            ),
        ]
    );
}

#[test]
fn says_where_skill_front_matter_does_not_parse() {
    assert_eq!(
        GeminiCli.check(&with_skill_md(
            "---\nname: code-review\ndescription: [a\n---\n"
        )),
        [
            builtins_unverified(),
            skill_row(
                "can't read the front matter of ./skills/code-review/SKILL.md: line 4, column 1",
                "fix that line",
            ),
        ]
    );
}

#[test]
fn accepts_a_skill_named_unlike_its_folder() {
    assert_eq!(
        GeminiCli.check(&with_skill_md(
            "---\nname: review\ndescription: Review a pull request.\n---\n"
        )),
        [builtins_unverified()]
    );
}

#[test]
fn warns_about_each_role_line_gemini_cli_reads_as_an_import() {
    let role = "You review pull requests.\n\nFollow the house style:\n@./style.md\n  \t@docs/rules.md for the rest\n";
    assert_eq!(
        GeminiCli.check(&with_role(role, 1)),
        [
            builtins_unverified(),
            role_import(4, "./roles/reviewer.md", "./style.md"),
            role_import(5, "./roles/reviewer.md", "docs/rules.md"),
        ]
    );
}

#[test]
fn counts_role_lines_from_the_line_after_the_front_matter() {
    assert_eq!(
        GeminiCli.check(&with_role("Follow the house style.\n@./style.md\r\n", 4)),
        [
            builtins_unverified(),
            role_import(5, "./roles/reviewer.md", "./style.md"),
        ]
    );
}

#[test]
fn ignores_role_lines_without_an_import_at_their_start() {
    let role = "Mail me@example.com.\n@\n@ style.md\n`@./style.md`\n- @./style.md\n";
    assert_eq!(
        GeminiCli.check(&with_role(role, 1)),
        [builtins_unverified()]
    );
}

#[test]
fn names_the_role_file_as_escadre_yaml_writes_it() {
    let mut agent = with_role("@./style.md\n", 1);
    agent.sources.role = "./prompts/review.md".into();
    assert_eq!(
        GeminiCli.check(&agent),
        [
            builtins_unverified(),
            role_import(1, "./prompts/review.md", "./style.md"),
        ]
    );
}
