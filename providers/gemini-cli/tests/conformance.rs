//! The conformance suite for `gemini-cli` (M8 spec §11): rules 1 to 6 and 12 to 15 on §2.8's
//! agent, a minimal agent, each non-error cell of §4.4 on its own, every allowed per-tool and
//! `<tool>.*` combination, and variables in every field that accepts them, with variants of
//! `GEMINI.md` and `.gemini/settings.json` for rule 12 (reordered keys, other indentation, no
//! trailing newline, header removed). Rule 13 lists each case back with `--path W`.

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

fn id(label: &str) -> String {
    format!("file:{W}/{label}")
}

#[test]
fn passes_conformance_in_its_workspace() {
    let read = builtin(BuiltinRight::FilesRead);
    let write = builtin(BuiltinRight::FilesWrite);
    let cases = [
        case("section 2.8's agent with section 4.3's rights", example())
            .with_variant(id("GEMINI.md"), "You review pull requests.")
            .with_variant(
                id("GEMINI.md"),
                "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n\n\n",
            )
            .with_variant(
                id(".gemini/settings.json"),
                "{\n    \"mcpServers\": {\n        \"github\": {\n            \"excludeTools\": [\"merge_pull_request\"],\n            \"env\": {\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${GITHUB_TOKEN}\"},\n            \"command\": \"npx\",\n            \"args\": [\"-y\", \"@modelcontextprotocol/server-github\"]\n        }\n    },\n    \"general\": {\"defaultApprovalMode\": \"default\"}\n}",
            ),
        case("a minimal agent", minimal()).with_variant(
            id(".gemini/settings.json"),
            r#"{"general":{"defaultApprovalMode":"default"}}"#,
        ),
        case(
            "a model written to model.name",
            AgentSpec {
                model: Some("gemini-2.5-pro".into()),
                ..reviewer()
            },
        )
        .with_variant(
            id(".gemini/settings.json"),
            "{\n\t\"mcpServers\": {\"github\": {\"args\": [\"-y\", \"@modelcontextprotocol/server-github\"], \"command\": \"npx\", \"env\": {\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${GITHUB_TOKEN}\"}}},\n\t\"general\": {\"defaultApprovalMode\": \"default\"},\n\t\"model\": {\"name\": \"gemini-2.5-pro\"}\n}\n",
        ),
        case(
            "files.read allowed, with nothing written",
            rights(no_tools(), std::slice::from_ref(&read), &[], &[]),
        ),
        case(
            "files.write allowed, in auto_edit mode",
            rights(no_tools(), std::slice::from_ref(&write), &[], &[]),
        )
        .with_variant(
            id(".gemini/settings.json"),
            "{ \"general\" : { \"defaultApprovalMode\" : \"auto_edit\" } }",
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
        )
        .with_variant(
            id(".gemini/settings.json"),
            r#"{"mcpServers": {"github": {"command": "npx", "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}"}, "args": ["-y", "@modelcontextprotocol/server-github"]}, "docs": {"httpUrl": "https://mcp.example.com/mcp"}}, "general": {"defaultApprovalMode": "default"}}"#,
        ),
        // Gemini CLI expands variables in env only, and import counts every literal header as a
        // secret (M7 spec §7.4), so the http server here has none.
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
                    http("docs", "https://mcp.example.com/mcp", &[]),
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
