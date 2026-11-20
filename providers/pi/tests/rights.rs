//! What `pi` makes of an agent's rights (M8 spec §7.4, §7.7, §2.3): every cell of the rights
//! table, unlisted rights, and each per-tool right with its server's `<tool>.*`.

mod common;

use common::*;
use escadre_pi::Pi;
use escadre_provider::{AgentSpec, Diagnostic, Provider, Rights};

fn with_github(rights: Rights) -> AgentSpec {
    AgentSpec {
        tools: vec![github()],
        ..bare(rights)
    }
}

/// `right` in `list`, and everything else pi needs allowed (shell, edits, github's tools).
fn alone(list: &str, right: &str) -> AgentSpec {
    let allow: Vec<&str> = ["shell", "files.write", "github.*"]
        .into_iter()
        .filter(|r| *r != right)
        .collect();
    let rights = match list {
        "allow" => rights(&[allow, vec![right]].concat(), &[], &[]),
        "ask" => rights(&allow, &[right], &[]),
        _ => rights(&allow, &[], &[right]),
    };
    with_github(rights)
}

fn rights_path(list: Option<&str>) -> Vec<escadre_provider::PathSegment> {
    let mut segments = vec!["agents", "reviewer", "rights"];
    segments.extend(list);
    path(&segments)
}

fn unlisted(right: &str) -> Diagnostic {
    Diagnostic::error(
        "pi/unlisted",
        format!(
            "escadre.yaml doesn't list {right} for reviewer, and pi would run it without asking"
        ),
    )
    .with_fix(format!(
        "add {right} to allow, or move reviewer to a provider that can ask before it"
    ))
    .with_agent("reviewer")
    .with_path(rights_path(None))
}

fn unlisted_off(rights: &str) -> Diagnostic {
    Diagnostic::warning(
        "pi/unlisted-off",
        format!("pi can't ask, so Escadre turns off what escadre.yaml doesn't allow: {rights}"),
    )
    .with_fix("allow the tools reviewer needs")
    .with_agent("reviewer")
    .with_path(rights_path(None))
}

fn shell_bypass(rights: &str) -> Diagnostic {
    Diagnostic::warning(
        "pi/shell-bypass",
        format!(
            "reviewer can get around its {rights} rules through shell commands, which run without asking"
        ),
    )
    .with_fix("move reviewer to a provider that can deny shell or ask before it")
    .with_agent("reviewer")
    .with_path(rights_path(None))
}

#[test]
fn turns_allowed_built_ins_into_plus_entries_in_shell_files_read_files_write_order() {
    let all = bare(rights(&["files.write", "files.read", "shell"], &[], &[]));
    assert_eq!(default_tools(&all), r#"["+bash","+read","+edit","+write"]"#);
    assert_eq!(Pi.check(&all), vec![]);
    for (right, entries) in [
        ("shell", r#"["+bash"]"#),
        ("files.read", r#"["+read"]"#),
        ("files.write", r#"["+edit","+write"]"#),
    ] {
        assert_eq!(default_tools(&bare(rights(&[right], &[], &[]))), entries);
    }
}

#[test]
fn never_asks_before_any_right() {
    for right in [
        "shell",
        "files.read",
        "files.write",
        "web.fetch",
        "web.search",
        "github.*",
        "github.get_pull_request",
    ] {
        assert_eq!(
            Pi.check(&alone("ask", right)),
            vec![
                Diagnostic::error(
                    "pi/cant-ask",
                    format!("pi never asks before a tool runs, so it can't ask before {right}"),
                )
                .with_fix(format!("move {right} to allow, or remove it"))
                .with_agent("reviewer")
                .with_path(rights_path(Some("ask")))
            ],
            "{right}"
        );
    }
}

#[test]
fn renders_an_asked_right_as_narrow_as_it_can() {
    assert_eq!(
        default_tools(&alone("ask", "shell")),
        r#"["+edit","+write"]"#
    );
    assert_eq!(
        server(&alone("ask", "github.*"), "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"enabled":false}"#
    );
    assert_eq!(
        server(&alone("ask", "github.get_pull_request"), "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"},"toolExposure":{"get_pull_request":"hidden"}}"#
    );
}

#[test]
fn cant_deny_a_built_in_tool_since_pi_skips_its_settings_until_you_trust_the_workspace() {
    for right in ["shell", "files.read", "files.write"] {
        let agent = alone("deny", right);
        assert_eq!(
            Pi.check(&agent),
            vec![
                Diagnostic::error(
                    "pi/cant-deny",
                    format!(
                        "pi turns tools off only in .pi/settings.json, which it skips until you trust the workspace, so escadre can't deny {right} on pi"
                    ),
                )
                .with_fix("remove it from deny, or move reviewer to a provider that can deny it")
                .with_agent("reviewer")
                .with_path(rights_path(Some("deny")))
            ],
            "{right}"
        );
        assert!(!default_tools(&agent).contains('-'), "{right}");
    }
}

#[test]
fn refuses_unlisted_shell_and_files_write_which_pi_runs_without_asking() {
    assert_eq!(
        Pi.check(&bare(rights(&["files.write"], &[], &[]))),
        vec![unlisted("shell")]
    );
    assert_eq!(
        Pi.check(&bare(rights(&["shell"], &[], &[]))),
        vec![unlisted("files.write")]
    );
    assert_eq!(
        Pi.check(&bare(rights(&["files.read"], &[], &[]))),
        vec![unlisted("shell"), unlisted("files.write")]
    );
}

#[test]
fn has_no_built_in_tool_for_the_web() {
    for right in ["web.fetch", "web.search"] {
        let agent = alone("allow", right);
        assert_eq!(
            Pi.check(&agent),
            vec![
                Diagnostic::error("pi/no-tool", format!("pi has no built-in tool for {right}"))
                    .with_fix(format!(
                        "remove {right} from allow, or give reviewer an MCP server that does it"
                    ))
                    .with_agent("reviewer")
                    .with_path(rights_path(Some("allow")))
            ],
            "{right}"
        );
        assert_eq!(default_tools(&agent), r#"["+bash","+edit","+write"]"#);
    }
}

#[test]
fn writes_nothing_for_a_web_deny_and_warns_that_shell_gets_around_it() {
    for right in ["web.fetch", "web.search"] {
        let agent = alone("deny", right);
        assert_eq!(Pi.check(&agent), vec![shell_bypass(right)], "{right}");
        assert_eq!(default_tools(&agent), r#"["+bash","+edit","+write"]"#);
    }
    assert_eq!(
        Pi.check(&bare(runs(&[], &[], &["web.search", "web.fetch"]))),
        vec![shell_bypass("web.fetch, web.search")]
    );
}

#[test]
fn warns_about_shell_getting_around_a_web_deny_whatever_shell_s_level() {
    assert_eq!(
        Pi.check(&bare(rights(&["files.write"], &[], &["web.fetch"]))),
        vec![unlisted("shell"), shell_bypass("web.fetch")]
    );
    let denied = Pi.check(&bare(rights(
        &["files.write"],
        &[],
        &["shell", "web.fetch"],
    )));
    assert_eq!(
        denied.iter().map(|d| d.code.as_str()).collect::<Vec<_>>(),
        ["pi/cant-deny", "pi/shell-bypass"]
    );
    assert_eq!(denied[1], shell_bypass("web.fetch"));
}

#[test]
fn leaves_unlisted_files_read_and_web_rights_alone() {
    let agent = bare(runs(&[], &[], &[]));
    assert_eq!(Pi.check(&agent), vec![]);
    assert_eq!(default_tools(&agent), r#"["+bash","+edit","+write"]"#);
}

#[test]
fn gives_an_agent_with_no_rights_exactly_the_unlisted_diagnostics_of_its_table() {
    let agent = reviewer();
    assert_eq!(
        Pi.check(&agent),
        vec![
            unlisted("shell"),
            unlisted("files.write"),
            unlisted_off("github.*, docs.*"),
        ]
    );
    assert_eq!(rendered(&agent, ".pi/settings.json"), None);
    assert_eq!(
        server(&agent, "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"enabled":false}"#
    );
    assert_eq!(
        server(&agent, "docs"),
        r#"{"url":"https://mcp.example.com/mcp","enabled":false}"#
    );
}

#[test]
fn writes_nothing_for_an_allowed_server_or_an_allowed_tool_on_it() {
    for agent in [
        with_github(runs(&["github.*"], &[], &[])),
        with_github(runs(&["github.*", "github.get_pull_request"], &[], &[])),
    ] {
        assert_eq!(Pi.check(&agent), vec![]);
        assert_eq!(
            server(&agent, "github"),
            r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"}}"#
        );
    }
}

#[test]
fn hides_a_denied_tool_of_an_allowed_server() {
    let agent = with_github(runs(&["github.*"], &[], &["github.merge_pull_request"]));
    assert_eq!(Pi.check(&agent), vec![]);
    assert_eq!(
        server(&agent, "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"},"toolExposure":{"merge_pull_request":"hidden"}}"#
    );
}

#[test]
fn keeps_a_denied_server_s_entry_without_connecting_to_it() {
    let agent = with_github(runs(&[], &[], &["github.*"]));
    assert_eq!(Pi.check(&agent), vec![]);
    assert_eq!(
        server(&agent, "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"enabled":false}"#
    );
}

#[test]
fn turns_off_an_unlisted_server_and_says_so() {
    let agent = with_github(runs(&[], &[], &[]));
    assert_eq!(Pi.check(&agent), vec![unlisted_off("github.*")]);
    assert_eq!(
        server(&agent, "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"enabled":false}"#
    );
}

#[test]
fn hides_a_denied_server_and_brings_its_allowed_tools_back_to_codemode() {
    let agent = with_github(runs(&["github.get_pull_request"], &[], &["github.*"]));
    assert_eq!(Pi.check(&agent), vec![]);
    assert_eq!(
        server(&agent, "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"},"exposure":"hidden","toolExposure":{"get_pull_request":"codemode"}}"#
    );
}

#[test]
fn hides_an_unlisted_server_with_allowed_tools_and_says_the_rest_is_off() {
    let agent = with_github(runs(&["github.get_pull_request"], &[], &[]));
    assert_eq!(Pi.check(&agent), vec![unlisted_off("github.*")]);
    assert_eq!(
        server(&agent, "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"},"exposure":"hidden","toolExposure":{"get_pull_request":"codemode"}}"#
    );
}

#[test]
fn hides_a_denied_tool_on_a_server_that_is_off_or_hidden_in_rights_order() {
    let off = with_github(runs(&[], &[], &["github.*", "github.merge_pull_request"]));
    assert_eq!(Pi.check(&off), vec![]);
    assert_eq!(
        server(&off, "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"enabled":false,"toolExposure":{"merge_pull_request":"hidden"}}"#
    );
    let hidden = with_github(runs(
        &["github.list_issues", "github.get_pull_request"],
        &[],
        &["github.merge_pull_request", "github.*"],
    ));
    assert_eq!(Pi.check(&hidden), vec![]);
    assert_eq!(
        server(&hidden, "github"),
        r#"{"command":"npx","args":["-y","@modelcontextprotocol/server-github"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"},"exposure":"hidden","toolExposure":{"list_issues":"codemode","get_pull_request":"codemode","merge_pull_request":"hidden"}}"#
    );
}

#[test]
fn names_every_unlisted_server_once_in_tool_order() {
    let agent = AgentSpec {
        tools: vec![github(), http("docs", "https://mcp.example.com/mcp", &[])],
        ..bare(runs(&["github.get_pull_request", "docs.search"], &[], &[]))
    };
    assert_eq!(Pi.check(&agent), vec![unlisted_off("github.*, docs.*")]);
}
