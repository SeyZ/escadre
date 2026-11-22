//! What Grok Build can enforce of an agent's rights (M8 spec §9.4, §9.7): each cell of the rights
//! table on its own, with its exact diagnostics and the `[permission]` rules it writes.

mod common;

use escadre_grok_build::GrokBuild;
use escadre_provider::{AgentSpec, Diagnostic, Provider};

use common::*;

/// `github`'s table while its server is on.
const GITHUB_ON: &str = "[mcp_servers.github]\ncommand = \"npx\"\nargs = [\"-y\", \"@modelcontextprotocol/server-github\"]\nenv = { GITHUB_PERSONAL_ACCESS_TOKEN = \"${GITHUB_TOKEN}\" }\n";

/// `github`'s table once `github.*` is denied.
const GITHUB_OFF: &str = "[mcp_servers.github]\ncommand = \"npx\"\nargs = [\"-y\", \"@modelcontextprotocol/server-github\"]\nenabled = false\n";

const DERIVED_FIX: &str =
    "check after apply that grok runs it without asking, or remove it from allow";
const ASKS_ON_ITS_OWN: &str = "remove it from ask; grok-build then asks on its own";
const DENY_FIX: &str = "remove it from deny, or move reviewer to a provider that can deny it";

/// What `check` gives for `agent`, and its `.grok/config.toml` after the header line and the
/// blank line (`None` when none is written).
fn checked(agent: &AgentSpec) -> (Vec<Diagnostic>, Option<String>) {
    let config = config(agent).map(|text| text.strip_prefix(HEADER).unwrap().to_string());
    (GrokBuild.check(agent), config)
}

/// `reviewer` with the one tool `github`.
fn on_github(allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    with_tools(agent(allow, ask, deny), vec![github()])
}

fn unlisted_web_search() -> Diagnostic {
    error(
        "grok-build/unlisted",
        "escadre.yaml doesn't list web.search for reviewer, and grok-build would run it without asking",
        "add web.search to allow, or move reviewer to a provider that can turn it off",
        &["rights"],
    )
}

fn experimental(right: &str, rule: &str) -> Diagnostic {
    warning(
        "grok-build/experimental",
        &format!("grok-build support for allowing {right} with a bare {rule} rule is experimental"),
        DERIVED_FIX,
        &["rights", "allow"],
    )
}

fn cant_allow(right: &str) -> Diagnostic {
    error(
        "grok-build/cant-allow",
        &format!("escadre can't allow {right} on grok-build yet"),
        "remove it from allow",
        &["rights", "allow"],
    )
}

fn cant_ask(right: &str, fix: &str) -> Diagnostic {
    error(
        "grok-build/cant-ask",
        &format!("escadre can't make grok-build ask before {right} yet"),
        fix,
        &["rights", "ask"],
    )
}

fn cant_deny(right: &str, fix: &str) -> Diagnostic {
    error(
        "grok-build/cant-deny",
        &format!("escadre can't deny {right} on grok-build yet"),
        fix,
        &["rights", "deny"],
    )
}

fn tool_override(right: &str, done: &str, server: &str, list: &str) -> Diagnostic {
    error(
        "grok-build/tool-override",
        &format!(
            "grok-build applies the strictest rule, so {right} can't be {done} while github.* is {server}"
        ),
        "list github's tools one by one instead of github.*",
        &["rights", list],
    )
}

/// `allow` with `web.search` too, unless `right` is `web.search`: an unlisted `web.search` is an
/// error of its own.
fn besides_web_search(right: &str) -> Vec<&str> {
    if right == "web.search" {
        Vec::new()
    } else {
        vec!["web.search"]
    }
}

#[test]
fn writes_nothing_for_the_built_ins_grok_build_handles_on_its_own() {
    // `files.read` and `web.search` allowed; `shell`, `files.read`, `files.write` and `web.fetch`
    // unlisted.
    for allow in [&["web.search"][..], &["files.read", "web.search"]] {
        assert_eq!(
            checked(&agent(allow, &[], &[])),
            (vec![], None),
            "{allow:?}"
        );
    }
}

#[test]
fn allows_shell_with_a_bare_bash_rule_and_warns_that_it_is_experimental() {
    assert_eq!(
        checked(&agent(&["shell", "web.search"], &[], &[])),
        (
            vec![experimental("shell", "Bash")],
            Some("[permission]\nallow = [\"Bash\"]\n".into())
        )
    );
}

#[test]
fn allows_files_write_with_a_bare_edit_rule_and_warns_that_it_is_experimental() {
    assert_eq!(
        checked(&agent(&["files.write", "web.search"], &[], &[])),
        (
            vec![experimental("files.write", "Edit")],
            Some("[permission]\nallow = [\"Edit\"]\n".into())
        )
    );
}

#[test]
fn cant_allow_web_fetch() {
    assert_eq!(
        checked(&agent(&["web.fetch", "web.search"], &[], &[])),
        (vec![cant_allow("web.fetch")], None)
    );
}

#[test]
fn cant_ask_before_any_built_in_and_writes_no_rule_for_it() {
    for (right, fix) in [
        ("shell", ASKS_ON_ITS_OWN),
        ("files.read", "remove it from ask"),
        ("files.write", ASKS_ON_ITS_OWN),
        ("web.fetch", "remove it from ask"),
        (
            "web.search",
            "move web.search to allow, or move reviewer to a provider that can ask before it",
        ),
    ] {
        let agent = agent(&besides_web_search(right), &[right], &[]);
        assert_eq!(
            checked(&agent),
            (vec![cant_ask(right, fix)], None),
            "{right}"
        );
    }
}

#[test]
fn cant_deny_any_built_in_and_writes_no_rule_for_it() {
    for (right, fix) in [
        ("shell", DENY_FIX),
        ("files.read", DENY_FIX),
        ("files.write", DENY_FIX),
        ("web.fetch", DENY_FIX),
        (
            "web.search",
            "move reviewer to a provider that can turn web.search off",
        ),
    ] {
        let agent = agent(&besides_web_search(right), &[], &[right]);
        assert_eq!(
            checked(&agent),
            (vec![cant_deny(right, fix)], None),
            "{right}"
        );
    }
}

#[test]
fn rejects_web_search_left_unlisted() {
    assert_eq!(
        checked(&agent(&["files.read"], &[], &[])),
        (vec![unlisted_web_search()], None)
    );
}

#[test]
fn gives_an_agent_with_no_rights_only_the_unlisted_web_search_error() {
    let agent = with_tools(agent(&[], &[], &[]), vec![github(), docs()]);
    assert_eq!(
        checked(&agent),
        (
            vec![unlisted_web_search()],
            Some(format!(
                "{GITHUB_ON}\n[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp\"\nheaders = {{ Authorization = \"Bearer ${{DOCS_TOKEN}}\" }}\n"
            ))
        )
    );
}

#[test]
fn has_no_shell_bypass_warning() {
    let (diagnostics, _) = checked(&agent(&["shell", "web.search"], &[], &["files.write"]));
    assert_eq!(
        diagnostics,
        [
            experimental("shell", "Bash"),
            cant_deny("files.write", DENY_FIX)
        ]
    );
}

#[test]
fn writes_mcp_rights_as_mcptool_rules_in_their_list() {
    let on = |rules: &str| Some(format!("[permission]\n{rules}\n\n{GITHUB_ON}"));
    for (allow, ask, deny, expected) in [
        (
            &["web.search", "github.*"][..],
            &[][..],
            &[][..],
            on("allow = [\"MCPTool(github__*)\"]"),
        ),
        (
            &["web.search"],
            &["github.*"],
            &[],
            on("ask = [\"MCPTool(github__*)\"]"),
        ),
        (
            &["web.search"],
            &[],
            &["github.*"],
            Some(format!(
                "[permission]\ndeny = [\"MCPTool(github__*)\"]\n\n{GITHUB_OFF}"
            )),
        ),
        (&["web.search"], &[], &[], Some(GITHUB_ON.to_string())),
        (
            &["web.search", "github.get_pull_request"],
            &[],
            &[],
            on("allow = [\"MCPTool(github__get_pull_request)\"]"),
        ),
        (
            &["web.search"],
            &["github.get_pull_request"],
            &[],
            on("ask = [\"MCPTool(github__get_pull_request)\"]"),
        ),
        (
            &["web.search"],
            &[],
            &["github.get_pull_request"],
            on("deny = [\"MCPTool(github__get_pull_request)\"]"),
        ),
    ] {
        assert_eq!(
            checked(&on_github(allow, ask, deny)),
            (vec![], expected),
            "{allow:?} {ask:?} {deny:?}"
        );
    }
}

#[test]
fn combines_a_per_tool_right_with_its_servers_rule_when_it_is_at_least_as_strict() {
    let gpr = "github.get_pull_request";
    let on = |rules: &str| Some(format!("[permission]\n{rules}\n\n{GITHUB_ON}"));
    for (allow, ask, deny, expected) in [
        (
            &["web.search", "github.*", gpr][..],
            &[][..],
            &[][..],
            on("allow = [\"MCPTool(github__*)\", \"MCPTool(github__get_pull_request)\"]"),
        ),
        (
            &["web.search", "github.*"],
            &[gpr],
            &[],
            on("allow = [\"MCPTool(github__*)\"]\nask = [\"MCPTool(github__get_pull_request)\"]"),
        ),
        (
            &["web.search", "github.*"],
            &[],
            &[gpr],
            on("allow = [\"MCPTool(github__*)\"]\ndeny = [\"MCPTool(github__get_pull_request)\"]"),
        ),
        (
            &["web.search"],
            &["github.*", gpr],
            &[],
            on("ask = [\"MCPTool(github__*)\", \"MCPTool(github__get_pull_request)\"]"),
        ),
        (
            &["web.search"],
            &["github.*"],
            &[gpr],
            on("ask = [\"MCPTool(github__*)\"]\ndeny = [\"MCPTool(github__get_pull_request)\"]"),
        ),
        (
            &["web.search"],
            &[],
            &["github.*", gpr],
            Some(format!(
                "[permission]\ndeny = [\"MCPTool(github__*)\", \"MCPTool(github__get_pull_request)\"]\n\n{GITHUB_OFF}"
            )),
        ),
    ] {
        assert_eq!(
            checked(&on_github(allow, ask, deny)),
            (vec![], expected),
            "{allow:?} {ask:?} {deny:?}"
        );
    }
}

#[test]
fn cant_list_a_per_tool_right_less_strict_than_its_server() {
    let gpr = "github.get_pull_request";
    for (allow, ask, deny, expected) in [
        (
            &["web.search", gpr][..],
            &["github.*"][..],
            &[][..],
            tool_override(gpr, "allowed", "asked", "allow"),
        ),
        (
            &["web.search", gpr],
            &[],
            &["github.*"],
            tool_override(gpr, "allowed", "denied", "allow"),
        ),
        (
            &["web.search"],
            &[gpr],
            &["github.*"],
            tool_override(gpr, "asked", "denied", "ask"),
        ),
    ] {
        let (diagnostics, _) = checked(&on_github(allow, ask, deny));
        assert_eq!(diagnostics, [expected], "{allow:?} {ask:?} {deny:?}");
    }
}

#[test]
fn writes_built_ins_first_then_mcp_rules_in_rights_order() {
    let agent = with_tools(
        agent(
            &[
                "github.get_pull_request",
                "files.write",
                "docs.*",
                "web.search",
                "shell",
                "github.list_issues",
            ],
            &["github.add_issue_comment", "docs.search"],
            &["github.merge_pull_request"],
        ),
        vec![github(), docs()],
    );
    let (diagnostics, config) = checked(&agent);
    assert_eq!(
        diagnostics,
        [
            experimental("files.write", "Edit"),
            experimental("shell", "Bash")
        ]
    );
    assert_eq!(
        config.unwrap().split("\n\n").next(),
        Some(
            "[permission]\nallow = [\"Bash\", \"Edit\", \"MCPTool(github__get_pull_request)\", \"MCPTool(docs__*)\", \"MCPTool(github__list_issues)\"]\nask = [\"MCPTool(github__add_issue_comment)\", \"MCPTool(docs__search)\"]\ndeny = [\"MCPTool(github__merge_pull_request)\"]"
        )
    );
}

#[test]
fn reports_rights_in_list_order_then_the_unlisted_web_search() {
    let agent = on_github(
        &["web.fetch", "github.get_pull_request", "shell"],
        &["files.read", "github.*"],
        &["files.write"],
    );
    let (diagnostics, _) = checked(&agent);
    assert_eq!(
        diagnostics,
        [
            cant_allow("web.fetch"),
            tool_override("github.get_pull_request", "allowed", "asked", "allow"),
            experimental("shell", "Bash"),
            cant_ask("files.read", "remove it from ask"),
            cant_deny("files.write", DENY_FIX),
            unlisted_web_search(),
        ]
    );
}

fn long_tool_name(message: &str, fix: &str, list: &str) -> Diagnostic {
    error("grok-build/long-tool-name", message, fix, &["rights", list])
}

#[test]
fn cant_ask_or_deny_a_tool_grok_build_may_rename_unless_its_server_holds_the_rule() {
    // `github__` and 56 characters make 64; one more may be renamed.
    let fits = format!("github.{}", "a".repeat(56));
    let long = format!("github.{}", "b".repeat(57));
    let deny = |server: &str| {
        long_tool_name(
            &format!(
                "grok-build may rename MCP tool names longer than 64 characters, so Escadre can't deny {long} while github.* is {server}"
            ),
            "deny github.* if reviewer doesn't need it, or move reviewer to a provider that can deny it",
            "deny",
        )
    };
    let ask = long_tool_name(
        &format!(
            "grok-build may rename MCP tool names longer than 64 characters, so Escadre can't make it ask before {long} while github.* is allowed"
        ),
        "list github's tools one by one instead of github.*",
        "ask",
    );
    for (allow, asked, denied, expected) in [
        (vec!["web.search"], vec![], vec![fits.as_str()], vec![]),
        (
            vec!["web.search"],
            vec![],
            vec![long.as_str()],
            vec![deny("unlisted")],
        ),
        (
            vec!["web.search", "github.*"],
            vec![],
            vec![fits.as_str(), long.as_str()],
            vec![deny("allowed")],
        ),
        (
            vec!["web.search"],
            vec!["github.*"],
            vec![long.as_str()],
            vec![deny("asked")],
        ),
        (
            vec!["web.search"],
            vec![],
            vec!["github.*", long.as_str()],
            vec![],
        ),
        (
            vec!["web.search", "github.*"],
            vec![fits.as_str(), long.as_str()],
            vec![],
            vec![ask],
        ),
        (vec!["web.search"], vec![long.as_str()], vec![], vec![]),
        (
            vec!["web.search"],
            vec!["github.*", long.as_str()],
            vec![],
            vec![],
        ),
        (vec!["web.search", long.as_str()], vec![], vec![], vec![]),
    ] {
        let agent = on_github(&allow, &asked, &denied);
        assert_eq!(
            GrokBuild.check(&agent),
            expected,
            "{allow:?} {asked:?} {denied:?}"
        );
    }
}
