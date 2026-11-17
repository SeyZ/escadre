//! Every cell of M8 spec §4.4's rights table, the unlisted column included, and every per-tool
//! and `<tool>.*` combination, each on its own: its exact diagnostics and what it writes.

mod common;

use common::*;
use escadre_gemini_cli::GeminiCli;
use escadre_provider::kit::rights::text;
use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, Provider, Right};

const SHELL: BuiltinRight = BuiltinRight::Shell;
const READ: BuiltinRight = BuiltinRight::FilesRead;
const WRITE: BuiltinRight = BuiltinRight::FilesWrite;
const FETCH: BuiltinRight = BuiltinRight::WebFetch;
const SEARCH: BuiltinRight = BuiltinRight::WebSearch;

fn cant_allow(right: &str) -> Diagnostic {
    Diagnostic::error(
        "gemini-cli/cant-allow",
        format!("escadre can't allow {right} on gemini-cli yet"),
    )
    .with_fix("remove it from allow; gemini-cli then uses its default approval mode")
    .with_agent("reviewer")
    .with_path(path(&["rights", "allow"]))
}

fn cant_ask(right: &str) -> Diagnostic {
    Diagnostic::error(
        "gemini-cli/cant-ask",
        format!("escadre can't make gemini-cli ask before {right} yet"),
    )
    .with_fix("remove it from ask; gemini-cli then uses its default approval mode")
    .with_agent("reviewer")
    .with_path(path(&["rights", "ask"]))
}

fn cant_deny(right: &str) -> Diagnostic {
    Diagnostic::error(
        "gemini-cli/cant-deny",
        format!("escadre can't deny {right} on gemini-cli yet"),
    )
    .with_fix("remove it from deny, or move reviewer to a provider that can deny it")
    .with_agent("reviewer")
    .with_path(path(&["rights", "deny"]))
}

/// The built-ins `unlisted-unverified` names when `right` is the only one listed.
fn unverified_but(right: BuiltinRight) -> Diagnostic {
    let rest: Vec<&str> = [SHELL, FETCH, SEARCH]
        .into_iter()
        .filter(|b| *b != right)
        .map(BuiltinRight::as_str)
        .collect();
    unverified(&rest.join(", "))
}

fn settings_of(agent: &AgentSpec) -> String {
    GeminiCli.render(agent, &host()).unwrap()[1].content.clone()
}

/// `.gemini/settings.json` with `github` written as §2.8 defines it, then `tail` (its last keys,
/// each line indented, with a leading `,\n`), in default mode.
fn with_github(tail: &str) -> String {
    format!(
        r#"{{
  "general": {{
    "defaultApprovalMode": "default"
  }},
  "mcpServers": {{
    "github": {{
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {{
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${{GITHUB_TOKEN}}"
      }}{tail}
    }}
  }}
}}
"#
    )
}

#[test]
fn rejects_allowing_shell_web_fetch_and_web_search() {
    for right in [SHELL, FETCH, SEARCH] {
        let agent = with_rights(no_tools(), &[builtin(right)], &[], &[]);
        assert_eq!(
            GeminiCli.check(&agent),
            [cant_allow(right.as_str()), unverified_but(right)],
            "{}",
            right.as_str()
        );
    }
}

#[test]
fn rejects_asking_before_shell_files_read_web_fetch_and_web_search() {
    for right in [SHELL, READ, FETCH, SEARCH] {
        let agent = with_rights(no_tools(), &[], &[builtin(right)], &[]);
        assert_eq!(
            GeminiCli.check(&agent),
            [cant_ask(right.as_str()), unverified_but(right)],
            "{}",
            right.as_str()
        );
    }
}

#[test]
fn rejects_denying_shell_files_read_web_fetch_and_web_search() {
    for right in [SHELL, READ, FETCH, SEARCH] {
        let agent = with_rights(no_tools(), &[], &[], &[builtin(right)]);
        assert_eq!(
            GeminiCli.check(&agent),
            [cant_deny(right.as_str()), unverified_but(right)],
            "{}",
            right.as_str()
        );
    }
}

#[test]
fn rejects_denying_files_write_and_suggests_asking_before_it() {
    let agent = with_rights(no_tools(), &[], &[], &[builtin(WRITE)]);
    assert_eq!(
        GeminiCli.check(&agent),
        [
            cant_deny("files.write").with_fix(
                "move files.write to ask, or move reviewer to a provider that can deny it"
            ),
            unverified("shell, web.fetch, web.search"),
        ]
    );
}

#[test]
fn allows_files_read_with_an_experimental_warning_and_writes_nothing_for_it() {
    let agent = with_rights(no_tools(), &[builtin(READ)], &[], &[]);
    assert_eq!(
        GeminiCli.check(&agent),
        [
            files_read_experimental(),
            unverified("shell, web.fetch, web.search")
        ]
    );
    assert_eq!(settings_of(&agent), settings_of(&no_tools()));
    assert_eq!(settings_of(&agent), settings("default"));
}

#[test]
fn allows_files_write_with_auto_edit() {
    let agent = with_rights(no_tools(), &[builtin(WRITE)], &[], &[]);
    assert_eq!(
        GeminiCli.check(&agent),
        [unverified("shell, web.fetch, web.search")]
    );
    assert_eq!(settings_of(&agent), settings("auto_edit"));
}

#[test]
fn asks_before_files_write_in_default_mode_and_warns_that_shell_gets_around_it() {
    let agent = with_rights(no_tools(), &[], &[builtin(WRITE)], &[]);
    assert_eq!(
        GeminiCli.check(&agent),
        [
            unverified("shell, web.fetch, web.search"),
            files_write_bypass()
        ]
    );
    assert_eq!(settings_of(&agent), settings("default"));
}

#[test]
fn reports_only_shell_and_web_rights_as_unverified_when_built_ins_are_unlisted() {
    // Unlisted files.read writes nothing, unlisted files.write is default mode: no diagnostic.
    assert_eq!(
        GeminiCli.check(&no_tools()),
        [unverified("shell, web.fetch, web.search")]
    );
    assert_eq!(settings_of(&no_tools()), settings("default"));
}

#[test]
fn gives_an_agent_with_no_rights_exactly_the_unlisted_unverified_warning() {
    let agent = AgentSpec {
        tools: vec![github(), http("docs", "https://mcp.example.com/mcp", &[])],
        ..reviewer()
    };
    assert_eq!(
        GeminiCli.check(&agent),
        [unverified("shell, web.fetch, web.search, github.*, docs.*")]
    );
}

#[test]
fn rejects_allowing_or_asking_before_a_tool_or_a_whole_server() {
    for (right, unlisted) in [
        (mcp("github", "*"), "shell, web.fetch, web.search"),
        (
            mcp("github", "get_pull_request"),
            "shell, web.fetch, web.search, github.*",
        ),
    ] {
        let allowed = with_rights(reviewer(), std::slice::from_ref(&right), &[], &[]);
        assert_eq!(
            GeminiCli.check(&allowed),
            [cant_allow(&text(&right)), unverified(unlisted)]
        );
        let asked = with_rights(reviewer(), &[], std::slice::from_ref(&right), &[]);
        assert_eq!(
            GeminiCli.check(&asked),
            [cant_ask(&text(&right)), unverified(unlisted)]
        );
    }
}

#[test]
fn denies_tools_by_name_with_exclude_tools_in_rights_order() {
    let agent = with_rights(
        reviewer(),
        &[],
        &[],
        &[
            mcp("github", "merge_pull_request"),
            builtin(WRITE),
            mcp("github", "delete_branch"),
        ],
    );
    assert_eq!(
        settings_of(&agent),
        with_github(
            ",\n      \"excludeTools\": [\n        \"merge_pull_request\",\n        \"delete_branch\"\n      ]"
        )
    );
    let agent = with_rights(
        reviewer(),
        &[],
        &[],
        &[
            mcp("github", "merge_pull_request"),
            mcp("github", "delete_branch"),
        ],
    );
    assert_eq!(
        GeminiCli.check(&agent),
        [unverified("shell, web.fetch, web.search, github.*")]
    );
}

#[test]
fn denies_a_whole_server_by_leaving_it_out_of_mcp_servers() {
    let agent = with_rights(reviewer(), &[], &[], &[mcp("github", "*")]);
    assert_eq!(
        GeminiCli.check(&agent),
        [unverified("shell, web.fetch, web.search")]
    );
    assert_eq!(settings_of(&agent), settings("default"));
}

#[test]
fn leaves_an_unlisted_tool_to_its_unlisted_server_in_default_mode() {
    assert_eq!(settings_of(&reviewer()), with_github(""));
    assert_eq!(
        GeminiCli.check(&reviewer()),
        [unverified("shell, web.fetch, web.search, github.*")]
    );
}

#[test]
fn accepts_denying_tools_by_name_under_a_denied_server() {
    let agent = with_rights(
        reviewer(),
        &[],
        &[],
        &[mcp("github", "*"), mcp("github", "merge_pull_request")],
    );
    assert_eq!(
        GeminiCli.check(&agent),
        [unverified("shell, web.fetch, web.search")]
    );
    assert_eq!(settings_of(&agent), settings("default"));
}

#[test]
fn rejects_allowing_or_asking_before_a_tool_of_a_denied_server() {
    let tool = mcp("github", "get_pull_request");
    let denied = [mcp("github", "*")];
    assert_eq!(
        GeminiCli.check(&with_rights(
            reviewer(),
            std::slice::from_ref(&tool),
            &[],
            &denied
        )),
        [
            cant_allow("github.get_pull_request"),
            unverified("shell, web.fetch, web.search")
        ]
    );
    assert_eq!(
        GeminiCli.check(&with_rights(
            reviewer(),
            &[],
            std::slice::from_ref(&tool),
            &denied
        )),
        [
            cant_ask("github.get_pull_request"),
            unverified("shell, web.fetch, web.search")
        ]
    );
}

#[test]
fn rejects_an_allowed_or_asked_server_whatever_its_tools_say() {
    let tool = [mcp("github", "merge_pull_request")];
    let all = [mcp("github", "*")];
    assert_eq!(
        GeminiCli.check(&with_rights(reviewer(), &all, &[], &tool)),
        [
            cant_allow("github.*"),
            unverified("shell, web.fetch, web.search")
        ]
    );
    assert_eq!(
        GeminiCli.check(&with_rights(reviewer(), &[], &all, &tool)),
        [
            cant_ask("github.*"),
            unverified("shell, web.fetch, web.search")
        ]
    );
    let both: Vec<Right> = vec![mcp("github", "*"), mcp("github", "get_pull_request")];
    assert_eq!(
        GeminiCli.check(&with_rights(reviewer(), &both, &[], &[])),
        [
            cant_allow("github.*"),
            cant_allow("github.get_pull_request"),
            unverified("shell, web.fetch, web.search")
        ]
    );
}

#[test]
fn gives_each_rejected_right_its_own_error_in_rights_order() {
    let agent = with_rights(
        reviewer(),
        &[builtin(SHELL), builtin(READ), builtin(SEARCH)],
        &[builtin(FETCH)],
        &[builtin(WRITE), mcp("github", "*")],
    );
    assert_eq!(
        GeminiCli.check(&agent),
        [
            cant_allow("shell"),
            files_read_experimental(),
            cant_allow("web.search"),
            cant_ask("web.fetch"),
            cant_deny("files.write").with_fix(
                "move files.write to ask, or move reviewer to a provider that can deny it"
            ),
        ]
    );
}

#[test]
fn warns_of_a_shell_bypass_only_for_a_rule_gemini_cli_enforces() {
    // A rejected web.fetch deny binds nothing, so shell can't get around it.
    let agent = with_rights(no_tools(), &[], &[builtin(WRITE)], &[builtin(FETCH)]);
    assert_eq!(
        GeminiCli.check(&agent),
        [
            cant_deny("web.fetch"),
            unverified("shell, web.search"),
            files_write_bypass()
        ]
    );
    // Shell listed at ask or deny is its own error, and no bypass warning joins it.
    let agent = with_rights(no_tools(), &[], &[builtin(WRITE), builtin(SHELL)], &[]);
    assert_eq!(
        GeminiCli.check(&agent),
        [cant_ask("shell"), unverified("web.fetch, web.search")]
    );
    let agent = with_rights(no_tools(), &[], &[builtin(WRITE)], &[builtin(SHELL)]);
    assert_eq!(
        GeminiCli.check(&agent),
        [cant_deny("shell"), unverified("web.fetch, web.search")]
    );
}
