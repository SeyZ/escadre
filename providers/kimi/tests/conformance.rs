//! The conformance suite with the workspace rules (M8 spec §11): rules 1 to 6, 8 to 11 with the
//! suite's fake values, 12 with a variant per normal form row of §8.9, 13 (the list round trip,
//! with `paths = [W]`), 14 and 15, over §11's cases for `kimi`.

mod common;

use common::*;
use escadre_kimi::Kimi;
use escadre_provider::testing::{Case, conformance_workspace};
use escadre_provider::{AgentSpec, ToolSpec};

fn case(name: &str, agent: AgentSpec) -> Case {
    Case::new(name, agent).on(host())
}

/// A case whose files can't give the agent back by design: Escadre leaves a server it doesn't
/// allow out of `mcp.json` and removes it by pattern, and import refuses such a deny (DECISIONS
/// 103, as for cursor).
fn left_out(name: &str, agent: AgentSpec) -> Case {
    case(name, agent).unlisted()
}

/// `minimal()` with §2.8's `github` and `rights`.
fn on_github(allow: &[&str], deny: &[&str]) -> AgentSpec {
    with_tools(vec![github()], allow, &[], deny)
}

#[test]
fn passes_the_workspace_suite() {
    let mut example = case("the example of section 8.3", example())
        .with_variant(id(".kimi-code/.gitignore"), GITIGNORE);
    for variant in AGENT_FILE_VARIANTS {
        example = example.with_variant(id(".kimi-code/agents/reviewer.md"), variant);
    }
    for variant in MCP_JSON_VARIANTS {
        example = example.with_variant(id(".kimi-code/mcp.json"), variant);
    }
    let mut cases = vec![
        example,
        case("a minimal agent, every right unlisted", minimal()),
        left_out("the agent of section 2.8 with no rights", reviewer()),
    ];
    for right in [
        "shell",
        "files.read",
        "files.write",
        "web.fetch",
        "web.search",
    ] {
        cases.push(case(
            &format!("{right} allowed"),
            with_rights(&[right], &[], &[]),
        ));
        cases.push(case(
            &format!("{right} denied"),
            with_rights(&[], &[], &[right]),
        ));
    }
    let mcp = [
        ("github.* allowed", on_github(&["github.*"], &[])),
        ("github.* denied", on_github(&[], &["github.*"])),
        ("github.* unlisted", on_github(&[], &[])),
        (
            "github.get_pull_request allowed, github.* unlisted",
            on_github(&["github.get_pull_request"], &[]),
        ),
        (
            "github.merge_pull_request denied, github.* unlisted",
            on_github(&[], &["github.merge_pull_request"]),
        ),
        (
            "github.* allowed, github.merge_pull_request denied",
            on_github(&["github.*"], &["github.merge_pull_request"]),
        ),
        (
            "github.* allowed, github.get_pull_request allowed",
            on_github(&["github.*", "github.get_pull_request"], &[]),
        ),
        (
            "github.* denied, github.get_pull_request allowed",
            on_github(&["github.get_pull_request"], &["github.*"]),
        ),
        (
            "github.* denied, github.merge_pull_request denied",
            on_github(&[], &["github.*", "github.merge_pull_request"]),
        ),
        (
            "a server and a tool whose names hold dashes and underscores",
            with_tools(
                vec![stdio("my-server"), stdio("issue-tracker")],
                &["my-server.get_pull-request", "issue-tracker.*"],
                &[],
                &["my-server.merge__pull_request"],
            ),
        ),
    ];
    // Without an allowed tool, the server is left out of mcp.json.
    let unlisted = [
        "github.* denied",
        "github.* unlisted",
        "github.merge_pull_request denied, github.* unlisted",
        "github.* denied, github.merge_pull_request denied",
    ];
    cases.extend(
        mcp.into_iter()
            .map(|(name, agent)| match unlisted.contains(&name) {
                true => left_out(name, agent),
                false => case(name, agent),
            }),
    );
    let variables = vec![
        ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec!["-y".into()],
            env: map(&[
                ("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}"),
                ("GITHUB_API", "https://${GITHUB_HOST}/api/${GITHUB_VERSION}"),
            ]),
        },
        ToolSpec::Http {
            name: "docs".into(),
            url: "https://mcp.example.com/mcp".into(),
            headers: map(&[
                ("Authorization", "Bearer ${DOCS_TOKEN}"),
                ("X-Key", "${DOCS_KEY}"),
            ]),
        },
    ];
    cases.push(case(
        "variables in env and headers, whole and inside text",
        with_tools(variables, &["github.*", "docs.*"], &[], &[]),
    ));
    // R11, R23 (DECISIONS 87 (b)): a short literal comes back as text, never as a variable
    // `apply` couldn't fill.
    let literal = ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec![],
        env: map(&[
            ("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}"),
            ("LOG_LEVEL", "info"),
        ]),
    };
    cases.push(case(
        "a short literal env value beside a variable",
        with_tools(vec![literal], &["github.*"], &[], &[]),
    ));
    conformance_workspace(&Kimi, &cases);
}
