//! The conformance suite with the workspace rules (M8 spec §11): rules 1 to 6, 8 to 10 with the
//! suite's fake values, 13 and 14, over §11's cases for `kimi`.

mod common;

use common::*;
use escadre_kimi::Kimi;
use escadre_provider::testing::{Case, conformance_workspace};
use escadre_provider::{AgentSpec, ToolSpec};

fn case(name: &str, agent: AgentSpec) -> Case {
    Case::new(name, agent).on(host())
}

/// `minimal()` with §2.8's `github` and `rights`.
fn on_github(allow: &[&str], deny: &[&str]) -> AgentSpec {
    with_tools(vec![github()], allow, &[], deny)
}

#[test]
fn passes_the_workspace_suite() {
    let mut cases = vec![
        case("the example of section 8.3", example()),
        case("a minimal agent, every right unlisted", minimal()),
        case("the agent of section 2.8 with no rights", reviewer()),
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
    cases.extend(mcp.into_iter().map(|(name, agent)| case(name, agent)));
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
    conformance_workspace(&Kimi, &cases);
}
