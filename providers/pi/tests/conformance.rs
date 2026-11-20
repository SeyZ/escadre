//! The conformance suite, rules 1 to 6, 14 and 15 (M8 spec §11), over the cases §11 asks of
//! `pi`: §7.3's example, a minimal agent, each cell of §7.4 that isn't an error, every per-tool
//! and `<tool>.*` combination it allows, and variables in every field Pi expands them in.

mod common;

use common::*;
use escadre_pi::Pi;
use escadre_provider::testing::{Case, conformance_workspace};
use escadre_provider::{AgentSpec, HostInfo, Rights, ToolSpec};

fn case(name: &str, agent: AgentSpec) -> Case {
    Case::new(name, agent).on(host())
}

fn with_tools(tools: Vec<ToolSpec>, rights: Rights) -> AgentSpec {
    AgentSpec {
        tools,
        ..bare(rights)
    }
}

fn with_github(allow: &[&str], deny: &[&str]) -> AgentSpec {
    with_tools(vec![github()], runs(allow, &[], deny))
}

#[test]
fn passes_with_section_7_3_s_example_and_a_minimal_agent() {
    let starter = rights(&["files.read", "files.write", "shell"], &[], &[]);
    let elsewhere = HostInfo {
        env: [("PI_CODING_AGENT_DIR".to_string(), "/opt/pi".to_string())].into(),
        ..host()
    };
    conformance_workspace(
        &Pi,
        &[
            case("section 7.3's example", example()),
            case(
                "a minimal agent with the starter's rights, so web.fetch and web.search unlisted",
                bare(starter.clone()),
            ),
            Case::new("section 7.3's example with Pi's directory moved", example()).on(elsewhere),
            case(
                "a model, a role and a skill, no tools",
                AgentSpec {
                    model: Some("anthropic/claude-opus-4-6".into()),
                    skills: vec![code_review()],
                    ..bare(starter)
                },
            ),
        ],
    );
}

#[test]
fn passes_with_each_rights_cell_that_isn_t_an_error_on_its_own() {
    conformance_workspace(
        &Pi,
        &[
            case("shell allowed", bare(rights(&["shell"], &[], &[]))),
            case(
                "files.read allowed",
                bare(rights(&["files.read"], &[], &[])),
            ),
            case(
                "files.read unlisted",
                bare(rights(&["shell", "files.write"], &[], &[])),
            ),
            case(
                "files.write allowed",
                bare(rights(&["files.write"], &[], &[])),
            ),
            case("web.fetch denied", bare(rights(&[], &[], &["web.fetch"]))),
            case("web.search denied", bare(rights(&[], &[], &["web.search"]))),
            case("nothing listed", bare(Rights::default())),
            case("github.* allowed", with_github(&["github.*"], &[])),
            case("github.* denied", with_github(&[], &["github.*"])),
            case("github.* unlisted", with_github(&[], &[])),
            case("both servers unlisted with no rights at all", reviewer()),
        ],
    );
}

#[test]
fn passes_with_every_per_tool_and_server_combination_pi_allows() {
    conformance_workspace(
        &Pi,
        &[
            case(
                "a tool allowed on an allowed server",
                with_github(&["github.*", "github.get_pull_request"], &[]),
            ),
            case(
                "a tool denied on an allowed server",
                with_github(&["github.*"], &["github.merge_pull_request"]),
            ),
            case(
                "a tool allowed on a denied server",
                with_github(&["github.get_pull_request"], &["github.*"]),
            ),
            case(
                "a tool denied on a denied server",
                with_github(&[], &["github.*", "github.merge_pull_request"]),
            ),
            case(
                "a tool allowed on an unlisted server",
                with_github(&["github.get_pull_request"], &[]),
            ),
            case(
                "a tool denied on an unlisted server",
                with_github(&[], &["github.merge_pull_request"]),
            ),
            case(
                "tools allowed and denied on a denied server",
                with_github(
                    &["github.get_pull_request", "github.list_issues"],
                    &["github.*", "github.merge_pull_request"],
                ),
            ),
        ],
    );
}

#[test]
fn passes_with_variables_in_every_field_pi_expands() {
    let docs = |headers: &[(&str, &str)]| {
        with_tools(
            vec![http("docs", "https://mcp.example.com/mcp", headers)],
            runs(&["docs.*"], &[], &[]),
        )
    };
    conformance_workspace(
        &Pi,
        &[
            case(
                "a whole variable as an env value",
                with_tools(
                    vec![stdio(
                        "github",
                        "npx",
                        &["-y", "@modelcontextprotocol/server-github"],
                        &[("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}")],
                    )],
                    runs(&["github.*"], &[], &[]),
                ),
            ),
            case(
                "a whole variable as a header value",
                docs(&[("X-Key", "${DOCS_KEY}")]),
            ),
            case(
                "a variable after Bearer in a header",
                docs(&[("Authorization", "Bearer ${DOCS_TOKEN}")]),
            ),
        ],
    );
}
