//! The conformance suite with rules 14 and 15 (M8 spec §11) over §11's cases for `opencode`,
//! with a variant per normal form row of §6.9 for rule 12, and `list` for rule 13. Rule 13 lists
//! each case back from its workspace, except those whose denied server §6.4 leaves out of `mcp`,
//! which can't come back by design (DECISIONS 103).

mod common;

use common::*;
use escadre_opencode::Opencode;
use escadre_provider::testing::{Case, conformance_workspace};
use escadre_provider::{AgentSpec, Rights, ToolSpec};

fn with(agent: AgentSpec, rights: Rights) -> AgentSpec {
    AgentSpec { rights, ..agent }
}

const LEVELS: [&str; 4] = ["allow", "ask", "deny", "unlisted"];

#[test]
fn passes_the_workspace_conformance_suite() {
    let mut cases = vec![
        Case::new("the section 6.3 example", example())
            .with_variant(id("AGENTS.md"), "You review pull requests.")
            .with_variant(id("opencode.json"), REORDERED)
            .with_variant(id("opencode.json"), COMMENTED),
        Case::new(
            "a minimal agent",
            AgentSpec {
                skills: vec![],
                sources: Default::default(),
                ..reviewer()
            },
        )
        .with_variant(id("AGENTS.md"), "You review pull requests.\n\n\n"),
    ];
    for right in [
        "shell",
        "files.read",
        "files.write",
        "web.fetch",
        "web.search",
    ] {
        for level in LEVELS {
            let rights = at_levels(&allowing_all_but(&[right]), &[(right, level)]);
            cases.push(Case::new(
                format!("{right} {level} on its own"),
                with(reviewer(), rights),
            ));
        }
    }
    let on_github = AgentSpec {
        tools: vec![github()],
        ..reviewer()
    };
    for level in LEVELS {
        let rights = at_levels(&allowing_all_but(&[]), &[("github.*", level)]);
        cases.push(Case::new(
            format!("github.* {level} on its own"),
            with(on_github.clone(), rights),
        ));
    }
    for server in LEVELS {
        for tool in ["allow", "ask", "deny"] {
            let rights = at_levels(
                &allowing_all_but(&[]),
                &[("github.*", server), ("github.get_pull_request", tool)],
            );
            cases.push(Case::new(
                format!("github.get_pull_request {tool} under github.* {server}"),
                with(on_github.clone(), rights),
            ));
        }
    }
    let variables = AgentSpec {
        tools: vec![
            ToolSpec::Stdio {
                name: "runner".into(),
                command: "${TOOLS}/bin/server".into(),
                args: vec!["--token".into(), "${API_TOKEN}".into()],
                env: [("URL".to_string(), "https://${HOST}/v1".to_string())]
                    .into_iter()
                    .collect(),
            },
            ToolSpec::Http {
                name: "search".into(),
                url: "https://${SEARCH_HOST}/mcp".into(),
                headers: [(
                    "Authorization".to_string(),
                    "Bearer ${SEARCH_TOKEN}".to_string(),
                )]
                .into_iter()
                .collect(),
            },
        ],
        ..reviewer()
    };
    cases.push(Case::new(
        "variables in a command, args, env, a url and headers",
        variables,
    ));
    // Where §6.4 leaves a denied server out of `mcp`, `opencode.json` no longer defines it, so
    // `list` refuses its rules (`tests/list.rs` pins that row) and rule 13 can't hold.
    let mut left_out = 0;
    let cases: Vec<Case> = cases
        .into_iter()
        .map(
            |case| match servers(&case.agent).len() == case.agent.tools.len() {
                true => case,
                false => {
                    left_out += 1;
                    case.unlisted()
                }
            },
        )
        .collect();
    assert_eq!(left_out, 2);
    conformance_workspace(&Opencode, &cases);
}
