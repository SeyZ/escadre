//! Rights (M8 spec §8.4): every right is a tool the agent file's `tools` allowlist names or its
//! `disallowedTools` removes. Every row renders its exact lists; `ask` is an error everywhere;
//! unlisted rights are removed without a diagnostic; deny patterns cover every name Kimi can
//! qualify an MCP tool to.

mod common;

use common::*;
use escadre_kimi::Kimi;
use escadre_provider::{Diagnostic, Provider, ToolSpec};

/// The lists of `minimal()` with `rights`.
fn builtins(allow: &[&str], deny: &[&str]) -> [Vec<String>; 2] {
    lists(&with_rights(allow, &[], deny))
}

/// The lists and servers of `minimal()` with `tools` and `rights`.
fn mcp(tools: Vec<ToolSpec>, allow: &[&str], deny: &[&str]) -> ([Vec<String>; 2], Vec<String>) {
    let agent = with_tools(tools, allow, &[], deny);
    (lists(&agent), servers(&agent))
}

/// What every agent removes when it lists no built-in.
const REMOVED: [&str; 5] = ["Bash", "Write", "Edit", "FetchURL", "WebSearch"];

fn removed_and(more: &[&str]) -> Vec<String> {
    REMOVED.iter().chain(more).map(|s| s.to_string()).collect()
}

#[test]
fn renders_each_built_in_row_allowed() {
    assert_eq!(
        builtins(&["shell"], &[]),
        [
            strings(&["Bash", "Read", "Grep", "Glob", "ReadMediaFile"]),
            strings(&["Write", "Edit", "FetchURL", "WebSearch"]),
        ]
    );
    assert_eq!(
        builtins(&["files.read"], &[]),
        [reads_and(&[]), removed_and(&[])]
    );
    assert_eq!(
        builtins(&["files.write"], &[]),
        [
            reads_and(&["Write", "Edit"]),
            strings(&["Bash", "FetchURL", "WebSearch"])
        ]
    );
    assert_eq!(
        builtins(&["web.fetch"], &[]),
        [
            reads_and(&["FetchURL"]),
            strings(&["Bash", "Write", "Edit", "WebSearch"])
        ]
    );
    assert_eq!(
        builtins(&["web.search"], &[]),
        [
            reads_and(&["WebSearch"]),
            strings(&["Bash", "Write", "Edit", "FetchURL"])
        ]
    );
}

#[test]
fn renders_each_built_in_row_denied() {
    for denied in ["shell", "files.write", "web.fetch", "web.search"] {
        assert_eq!(
            builtins(&[], &[denied]),
            [reads_and(&[]), removed_and(&[])],
            "{denied}"
        );
    }
    assert_eq!(
        builtins(&[], &["files.read"]),
        [
            vec![],
            strings(&[
                "Bash",
                "Read",
                "Grep",
                "Glob",
                "ReadMediaFile",
                "Write",
                "Edit",
                "FetchURL",
                "WebSearch"
            ])
        ]
    );
}

#[test]
fn orders_built_ins_shell_files_read_files_write_web_fetch_web_search() {
    assert_eq!(
        builtins(
            &[
                "web.search",
                "web.fetch",
                "files.write",
                "files.read",
                "shell"
            ],
            &[]
        ),
        [
            strings(&[
                "Bash",
                "Read",
                "Grep",
                "Glob",
                "ReadMediaFile",
                "Write",
                "Edit",
                "FetchURL",
                "WebSearch"
            ]),
            vec![]
        ]
    );
}

#[test]
fn removes_unlisted_rights_but_files_read_without_a_diagnostic() {
    assert_eq!(lists(&minimal()), [reads_and(&[]), removed_and(&[])]);
    assert_eq!(Kimi.check(&minimal()), vec![reviewer_started()]);
    // Unlisted servers are removed too, and left out of `mcp.json`.
    assert_eq!(
        lists(&reviewer()),
        [
            reads_and(&[]),
            removed_and(&["mcp__github__*", "mcp__docs__*"])
        ]
    );
    assert_eq!(servers(&reviewer()), Vec::<String>::new());
    assert!(Kimi.materializes(&reviewer()).is_empty());
    assert_eq!(
        Kimi.check(&reviewer()),
        vec![reviewer_started(), project_skills()]
    );
}

#[test]
fn renders_a_server_allowed_as_a_whole() {
    assert_eq!(
        mcp(vec![github()], &["github.*"], &[]),
        (
            [reads_and(&["mcp__github__*"]), removed_and(&[])],
            strings(&["github"])
        )
    );
}

#[test]
fn removes_a_server_denied_or_unlisted_and_leaves_it_out() {
    for deny in [&["github.*"][..], &[]] {
        assert_eq!(
            mcp(vec![github()], &[], deny),
            (
                [reads_and(&[]), removed_and(&["mcp__github__*"])],
                Vec::<String>::new()
            ),
            "{deny:?}"
        );
    }
}

#[test]
fn renders_a_tool_allowed_on_its_own_with_its_server() {
    // `github.*` unlisted: only the allowed tool, and no server-wide deny that would remove it.
    assert_eq!(
        mcp(vec![github()], &["github.get_pull_request"], &[]),
        (
            [
                reads_and(&["mcp__github__get_pull_request"]),
                removed_and(&[])
            ],
            strings(&["github"])
        )
    );
}

#[test]
fn removes_a_tool_denied_on_its_own_and_its_unlisted_server() {
    assert_eq!(
        mcp(vec![github()], &[], &["github.merge_pull_request"]),
        (
            [
                reads_and(&[]),
                removed_and(&["mcp__github__merge*pull*request", "mcp__github__*"])
            ],
            Vec::<String>::new()
        )
    );
}

#[test]
fn renders_a_tool_denied_under_its_server_allowed() {
    assert_eq!(
        mcp(
            vec![github()],
            &["github.*"],
            &["github.merge_pull_request"]
        ),
        (
            [
                reads_and(&["mcp__github__*"]),
                removed_and(&["mcp__github__merge*pull*request"])
            ],
            strings(&["github"])
        )
    );
}

#[test]
fn renders_a_tool_allowed_under_its_server_allowed_as_the_server() {
    assert_eq!(
        mcp(
            vec![github()],
            &["github.*", "github.get_pull_request"],
            &[]
        ),
        (
            [reads_and(&["mcp__github__*"]), removed_and(&[])],
            strings(&["github"])
        )
    );
    // Its name is in no pattern, so it isn't experimental.
    let agent = with_tools(
        vec![github()],
        &["github.*", "github.get_pull_request"],
        &[],
        &[],
    );
    assert_eq!(Kimi.check(&agent), vec![reviewer_started()]);
}

#[test]
fn renders_a_tool_allowed_under_its_server_denied() {
    assert_eq!(
        mcp(vec![github()], &["github.get_pull_request"], &["github.*"]),
        (
            [
                reads_and(&["mcp__github__get_pull_request"]),
                removed_and(&[])
            ],
            strings(&["github"])
        )
    );
}

#[test]
fn renders_a_tool_denied_under_its_server_denied() {
    assert_eq!(
        mcp(
            vec![github()],
            &[],
            &["github.*", "github.merge_pull_request"]
        ),
        (
            [
                reads_and(&[]),
                removed_and(&["mcp__github__*", "mcp__github__merge*pull*request"])
            ],
            Vec::<String>::new()
        )
    );
}

#[test]
fn orders_allowed_servers_by_agent_order_and_their_tools_by_rights_order() {
    let agent = with_tools(
        vec![docs(), github(), stdio("jira")],
        &["jira.b", "github.*", "jira.a_c", "docs.*", "shell"],
        &[],
        &[],
    );
    assert_eq!(
        lists(&agent)[0],
        strings(&[
            "Bash",
            "Read",
            "Grep",
            "Glob",
            "ReadMediaFile",
            "mcp__docs__*",
            "mcp__github__*",
            "mcp__jira__b",
            "mcp__jira__a_c"
        ])
    );
    assert_eq!(servers(&agent), strings(&["docs", "github", "jira"]));
}

#[test]
fn orders_deny_patterns_by_rights_order_then_unlisted_servers_by_agent_order() {
    let agent = with_tools(
        vec![github(), docs(), stdio("jira"), stdio("wiki")],
        &["wiki.read"],
        &[],
        &["jira.x", "docs.*", "github.y"],
    );
    assert_eq!(
        lists(&agent)[1],
        removed_and(&[
            "mcp__jira__x",
            "mcp__docs__*",
            "mcp__github__y",
            "mcp__github__*",
            "mcp__jira__*"
        ])
    );
    assert_eq!(servers(&agent), strings(&["wiki"]));
}

#[test]
fn writes_each_pattern_once() {
    let agent = with_tools(
        vec![github()],
        &["github.a_b", "github.a-b"],
        &[],
        &["github.c_d", "github.c-d"],
    );
    assert_eq!(
        lists(&agent),
        [
            reads_and(&["mcp__github__a_b", "mcp__github__a-b"]),
            removed_and(&["mcp__github__c*d"])
        ]
    );
}

#[test]
fn writes_every_run_of_other_characters_as_a_star_in_a_deny_pattern() {
    let agent = with_tools(
        vec![stdio("my-server"), stdio("a--b-")],
        &[],
        &[],
        &["my-server.get__pull-request", "a--b-.*", "my-server._x_"],
    );
    assert_eq!(
        lists(&agent)[1],
        removed_and(&[
            "mcp__my*server__get*pull*request",
            "mcp__a*b*__*",
            "mcp__my*server__*x*",
            "mcp__my*server__*"
        ])
    );
}

#[test]
fn writes_an_allow_pattern_with_the_names_as_escadre_yaml_writes_them() {
    let agent = with_tools(
        vec![stdio("my-server"), stdio("a--b")],
        &["my-server.get__pull-request", "a--b.*"],
        &[],
        &[],
    );
    assert_eq!(
        lists(&agent)[0],
        reads_and(&["mcp__my-server__get__pull-request", "mcp__a--b__*"])
    );
}

/// Picomatch's `*`, any run of characters but `/`, with every other character literal: all the
/// patterns Escadre writes need.
fn glob(pattern: &str, name: &str) -> bool {
    match pattern.split_once('*') {
        None => pattern == name,
        Some((head, rest)) => name.strip_prefix(head).is_some_and(|tail| {
            (0..=tail.len())
                .take_while(|&i| !tail[..i].contains('/'))
                .any(|i| glob(rest, &tail[i..]))
        }),
    }
}

/// `qualifyMcpToolName` with every character other than letters and digits replaced by
/// `replacement` (one character, or none).
fn qualified(server: &str, tool: &str, replacement: &str) -> String {
    let part = |text: &str| -> String {
        text.chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_string()
                } else {
                    replacement.to_string()
                }
            })
            .collect()
    };
    format!("mcp__{}__{}", part(server), part(tool))
}

const NAMES: [(&str, &str); 4] = [
    ("github", "merge_pull_request"),
    ("my-server", "get-pull_request"),
    ("a-b-c", "x__y--z"),
    ("srv-", "_t_"),
];

const REPLACEMENTS: [&str; 9] = ["_", "-", ".", " ", "x", "Z", "0", "$", ""];

#[test]
fn matches_the_qualified_name_with_deny_patterns_under_any_replacement_or_removal() {
    for (server, tool) in NAMES {
        let agent = with_tools(
            vec![stdio(server)],
            &[],
            &[],
            &[&format!("{server}.{tool}")],
        );
        let [_, removed] = lists(&agent);
        let (tool_pattern, server_pattern) = (&removed[5], &removed[6]);
        for replacement in REPLACEMENTS {
            let name = qualified(server, tool, replacement);
            assert!(glob(tool_pattern, &name), "{tool_pattern} {name}");
            assert!(glob(server_pattern, &name), "{server_pattern} {name}");
            let other = qualified(server, "qqq", replacement);
            assert!(!glob(tool_pattern, &other), "{tool_pattern} {other}");
            assert!(glob(server_pattern, &other), "{server_pattern} {other}");
        }
    }
}

#[test]
fn matches_only_the_name_as_written_with_allow_patterns() {
    for (server, tool) in NAMES {
        let agent = with_tools(
            vec![stdio(server), stdio("x")],
            &[&format!("{server}.{tool}"), "x.*"],
            &[],
            &[],
        );
        let [allowed, _] = lists(&agent);
        let (tool_pattern, server_pattern) = (&allowed[4], &allowed[5]);
        let written = format!("mcp__{server}__{tool}");
        for replacement in REPLACEMENTS {
            let name = qualified(server, tool, replacement);
            assert_eq!(
                glob(tool_pattern, &name),
                name == written,
                "{tool_pattern} {name}"
            );
            assert!(!glob(server_pattern, &name), "{server_pattern} {name}");
        }
        assert!(glob(tool_pattern, &written));
        assert!(!glob(tool_pattern, &qualified(server, "qqq", "_")));
        assert!(glob(server_pattern, "mcp__x__anything_at-all"));
    }
}

/// Whether any MCP pattern of the agent file's `tools` matches `name`.
fn allowed(agent: &escadre_provider::AgentSpec, name: &str) -> bool {
    lists(agent)[0]
        .iter()
        .filter(|pattern| pattern.starts_with("mcp__"))
        .any(|pattern| glob(pattern, name))
}

#[test]
fn never_allows_a_tool_or_a_server_escadre_yaml_does_not_allow() {
    // `github.*` denied, `github.get-pr` allowed: a tool the server names `get_pr` stays off.
    let agent = with_tools(vec![github()], &["github.get-pr"], &[], &["github.*"]);
    assert!(allowed(&agent, "mcp__github__get-pr"));
    assert!(!allowed(&agent, "mcp__github__get_pr"));
    // `my-server.*` allowed: a server named `my_server` or `my.server` elsewhere stays off.
    let agent = with_tools(vec![stdio("my-server")], &["my-server.*"], &[], &[]);
    assert!(allowed(&agent, "mcp__my-server__x"));
    for other in ["mcp__my_server__x", "mcp__my.server__x", "mcp__myserver__x"] {
        assert!(!allowed(&agent, other), "{other}");
    }
}

#[test]
fn checks_its_own_matcher() {
    assert!(glob("mcp__a*b__*", "mcp__ab__x"));
    assert!(glob("mcp__a*b__*", "mcp__a-_b__"));
    assert!(!glob("mcp__a*b__*", "mcp__a/b__x"));
    assert!(!glob("mcp__ab", "mcp__abc"));
}

fn cant_ask(right: &str) -> Diagnostic {
    Diagnostic::error(
        "kimi/cant-ask",
        format!("escadre can't make kimi ask before {right} yet"),
    )
    .with_fix(format!(
        "move {right} to allow (kimi's default mode still asks before it, unless you start kimi with --yolo or --auto) or to deny"
    ))
    .with_agent("reviewer")
    .with_path(vec![
        "agents".into(),
        "reviewer".into(),
        "rights".into(),
        "ask".into(),
    ])
}

#[test]
fn cant_ask_before_any_right() {
    for right in [
        "shell",
        "files.read",
        "files.write",
        "web.fetch",
        "web.search",
        "github.*",
        "github.get_pull_request",
    ] {
        let agent = with_tools(vec![github()], &[], &[right], &[]);
        assert_eq!(
            Kimi.check(&agent),
            vec![cant_ask(right), reviewer_started()],
            "{right}"
        );
    }
}

#[test]
fn cant_ask_before_a_tool_whatever_its_server_s_level() {
    for (allow, deny) in [
        (&["github.*"][..], &[][..]),
        (&[], &["github.*"]),
        (&[], &[]),
    ] {
        let agent = with_tools(vec![github()], allow, &["github.get_pull_request"], deny);
        assert_eq!(
            Kimi.check(&agent),
            vec![cant_ask("github.get_pull_request"), reviewer_started()],
            "{allow:?} {deny:?}"
        );
    }
    for tool in [&["github.get_pull_request"][..], &[]] {
        let (allow, deny) = (tool, &["github.merge_pull_request"][..]);
        let agent = with_tools(vec![github()], allow, &["github.*"], deny);
        let codes: Vec<String> = Kimi.check(&agent).into_iter().map(|d| d.code).collect();
        assert_eq!(codes[0], "kimi/cant-ask", "{allow:?}");
    }
}

#[test]
fn says_cant_ask_once_per_asked_right_in_ask_order() {
    let agent = with_tools(
        vec![github()],
        &[],
        &["web.fetch", "github.*", "shell"],
        &[],
    );
    assert_eq!(
        Kimi.check(&agent),
        vec![
            cant_ask("web.fetch"),
            cant_ask("github.*"),
            cant_ask("shell"),
            reviewer_started()
        ]
    );
}

#[test]
fn renders_an_asked_right_removed() {
    let agent = with_tools(
        vec![github()],
        &[],
        &["shell", "files.read", "github.*"],
        &[],
    );
    assert_eq!(
        lists(&agent),
        [
            vec![],
            strings(&[
                "Bash",
                "Read",
                "Grep",
                "Glob",
                "ReadMediaFile",
                "Write",
                "Edit",
                "FetchURL",
                "WebSearch",
                "mcp__github__*"
            ])
        ]
    );
    assert_eq!(servers(&agent), Vec::<String>::new());
}

fn shell_bypass(rights: &str) -> Diagnostic {
    Diagnostic::warning(
        "kimi/shell-bypass",
        format!(
            "reviewer can get around its {rights} rules through shell commands, which run without asking"
        ),
    )
    .with_fix("deny shell")
    .with_agent("reviewer")
    .with_path(vec!["agents".into(), "reviewer".into(), "rights".into()])
}

#[test]
fn warns_that_shell_gets_around_denied_rights_while_it_is_allowed() {
    let agent = with_rights(&["shell"], &[], &["web.search", "files.write", "web.fetch"]);
    assert_eq!(
        Kimi.check(&agent),
        vec![
            shell_bypass("files.write, web.fetch, web.search"),
            reviewer_started()
        ]
    );
    let agent = with_rights(&["shell"], &[], &["files.read"]);
    assert_eq!(
        Kimi.check(&agent),
        vec![shell_bypass("files.read"), reviewer_started()]
    );
}

#[test]
fn says_nothing_of_shell_while_it_is_denied_or_unlisted() {
    for allow in [&[][..], &["files.read"]] {
        for shell in [&["shell"][..], &[]] {
            let mut deny = vec!["files.write", "web.fetch", "web.search"];
            deny.extend(shell);
            let agent = with_rights(allow, &[], &deny);
            assert_eq!(Kimi.check(&agent), vec![reviewer_started()], "{deny:?}");
        }
    }
}

fn odd_names(rights: &str) -> Diagnostic {
    Diagnostic::warning(
        "kimi/experimental",
        format!(
            "Escadre's kimi support for allowing MCP tools whose names hold characters other than letters and digits is experimental ({rights})"
        ),
    )
    .with_fix("check after apply that kimi offers the tool")
    .with_agent("reviewer")
    .with_path(vec![
        "agents".into(),
        "reviewer".into(),
        "rights".into(),
        "allow".into(),
    ])
}

#[test]
fn warns_that_allowing_tools_with_other_characters_is_experimental() {
    let agent = with_tools(vec![github()], &["github.get_pull_request"], &[], &[]);
    assert_eq!(
        Kimi.check(&agent),
        vec![reviewer_started(), odd_names("github.get_pull_request")]
    );
}

#[test]
fn names_every_allowed_right_whose_pattern_has_an_underscore_in_tools_order() {
    let agent = with_tools(
        vec![stdio("my-server"), github(), stdio("jira")],
        &[
            "jira.list-issues",
            "github.get_pull_request",
            "my-server.*",
            "jira.get",
            "github.ok",
        ],
        &[],
        &["github.merge_pull_request"],
    );
    assert_eq!(
        Kimi.check(&agent),
        vec![
            reviewer_started(),
            odd_names("my-server.*, github.get_pull_request, jira.list-issues")
        ]
    );
}

#[test]
fn says_nothing_of_names_that_are_only_denied_or_covered_by_their_server() {
    let agent = with_tools(
        vec![stdio("my-server"), github()],
        &["github.*", "github.get_pull_request"],
        &[],
        &["my-server.*", "github.merge_pull_request"],
    );
    assert_eq!(Kimi.check(&agent), vec![reviewer_started()]);
}

fn long_tool_name(right: &str) -> Diagnostic {
    Diagnostic::error(
        "kimi/long-tool-name",
        format!(
            "kimi shortens MCP tool names longer than 64 characters, so it can't deny {right} while github.* is allowed"
        ),
    )
    .with_fix("deny github.* and allow the tools reviewer needs one by one")
    .with_agent("reviewer")
    .with_path(vec![
        "agents".into(),
        "reviewer".into(),
        "rights".into(),
        "deny".into(),
    ])
}

#[test]
fn cant_deny_a_tool_kimi_would_shorten_while_its_server_is_allowed() {
    // `mcp__github__` is 13 characters: a 51-character tool name fits in 64, a 52-character one
    // doesn't, and Kimi shortens it to a head and a hash no deny pattern matches.
    let fits = format!("github.{}", "a".repeat(51));
    let long = format!("github.{}", "b".repeat(52));
    let agent = with_tools(vec![github()], &["github.*"], &[], &[&fits, &long]);
    assert_eq!(
        Kimi.check(&agent),
        vec![long_tool_name(&long), reviewer_started()]
    );
    // Under a server denied or unlisted, the tool is off anyway: no allow pattern names it.
    for (allow, deny) in [
        (
            vec!["github.get_pull_request"],
            vec!["github.*", long.as_str()],
        ),
        (vec!["github.get_pull_request"], vec![long.as_str()]),
        (vec![], vec![long.as_str()]),
    ] {
        let agent = with_tools(vec![github()], &allow, &[], &deny);
        let codes: Vec<String> = Kimi.check(&agent).into_iter().map(|d| d.code).collect();
        assert!(
            !codes.contains(&"kimi/long-tool-name".to_string()),
            "{deny:?}"
        );
    }
}
