//! The conformance suite for `gemini-cli` (M8 spec §11): rules 1 to 6, 14 and 15 on §2.8's
//! agent, a minimal agent, each non-error cell of §4.4 on its own, every allowed per-tool and
//! `<tool>.*` combination, and variables in every field that accepts them.

mod common;

use common::*;
use escadre_gemini_cli::GeminiCli;
use escadre_provider::testing::{Case, conformance_workspace};
use escadre_provider::{AgentSpec, BuiltinRight, Provider, Right, Rights, Sources};

fn case(name: &str, agent: AgentSpec) -> Case {
    assert!(
        GeminiCli.check(&agent).iter().all(|d| !d.is_error()),
        "{name} must pass check"
    );
    Case::new(name, agent).on(host())
}

fn rights(agent: AgentSpec, allow: &[Right], ask: &[Right], deny: &[Right]) -> AgentSpec {
    with_rights(agent, allow, ask, deny)
}

fn minimal() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "gemini-cli".into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        rights: Rights::default(),
        sources: Sources::default(),
        ..AgentSpec::default()
    }
}

#[test]
fn passes_conformance_in_its_workspace() {
    let read = builtin(BuiltinRight::FilesRead);
    let write = builtin(BuiltinRight::FilesWrite);
    let cases = [
        case("section 2.8's agent with section 4.3's rights", example()),
        case("a minimal agent", minimal()),
        case(
            "a model written to model.name",
            AgentSpec {
                model: Some("gemini-2.5-pro".into()),
                ..reviewer()
            },
        ),
        case(
            "files.read allowed, with nothing written",
            rights(no_tools(), std::slice::from_ref(&read), &[], &[]),
        ),
        case(
            "files.write allowed, in auto_edit mode",
            rights(no_tools(), std::slice::from_ref(&write), &[], &[]),
        ),
        case(
            "files.write asked, in default mode",
            rights(no_tools(), &[], std::slice::from_ref(&write), &[]),
        ),
        case("every built-in unlisted, in default mode", no_tools()),
        case(
            "a tool denied by name under an unlisted server",
            rights(reviewer(), &[], &[], &[mcp("github", "merge_pull_request")]),
        ),
        case(
            "a whole server denied and left out",
            rights(reviewer(), &[], &[], &[mcp("github", "*")]),
        ),
        case(
            "a tool denied by name under a denied server",
            rights(
                reviewer(),
                &[],
                &[],
                &[mcp("github", "*"), mcp("github", "merge_pull_request")],
            ),
        ),
        case(
            "a server and its tools unlisted",
            AgentSpec {
                tools: vec![github(), http("docs", "https://mcp.example.com/mcp", &[])],
                ..reviewer()
            },
        ),
        case(
            "variables in env values, whole and inside text",
            AgentSpec {
                tools: vec![
                    stdio(
                        "github",
                        "npx",
                        &["-y", "@modelcontextprotocol/server-github"],
                        &[
                            ("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}"),
                            ("GITHUB_API_URL", "https://${GITHUB_HOST}/api/v3"),
                        ],
                    ),
                    http(
                        "docs",
                        "https://mcp.example.com/mcp",
                        &[("X-Team", "reviewers")],
                    ),
                ],
                ..rights(
                    reviewer(),
                    &[],
                    std::slice::from_ref(&write),
                    &[mcp("docs", "delete_page")],
                )
            },
        ),
        case(
            "skills with nested files",
            AgentSpec {
                skills: vec![
                    skill(
                        "code-review",
                        &[("SKILL.md", SKILL_MD), ("scripts/diff.sh", "git diff\n")],
                    ),
                    skill(
                        "triage",
                        &[(
                            "SKILL.md",
                            "---\nname: triage\ndescription: Label new issues.\n---\n",
                        )],
                    ),
                ],
                ..reviewer()
            },
        ),
    ];
    conformance_workspace(&GeminiCli, &cases);
}
