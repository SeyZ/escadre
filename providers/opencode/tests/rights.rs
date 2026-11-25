//! The rights table of M8 spec §6.4: every cell, `codesearch`, `task`, the key order, every
//! per-tool and `<tool>.*` combination, the unlisted column, and §2.3's shell bypass.

mod common;

use common::*;
use escadre_opencode::Opencode;
use escadre_provider::{AgentSpec, Diagnostic, Provider};

/// `reviewer` with no tools and these rights.
fn agent(allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    AgentSpec {
        rights: rights(allow, ask, deny),
        ..reviewer()
    }
}

/// `reviewer` with `github` and these rights, every built-in allowed.
fn on_github(allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    let mut all: Vec<&str> = allowing_all_but(&[]);
    all.extend(allow);
    AgentSpec {
        tools: vec![github()],
        ..agent(&all, ask, deny)
    }
}

const READ_KEYS: [&str; 5] = ["read", "glob", "grep", "list", "lsp"];

#[test]
fn writes_each_built_in_right_s_cells_of_the_rights_table() {
    let reads = |value: &'static str| READ_KEYS.map(|key| (key, value)).to_vec();
    // (right, level, what that right writes on its own, before `codesearch` and `task`)
    let cases = [
        ("shell", "allow", vec![]),
        ("shell", "ask", vec![("bash", "ask")]),
        ("shell", "deny", vec![("bash", "deny")]),
        ("shell", "unlisted", vec![("bash", "ask")]),
        ("files.read", "allow", vec![]),
        ("files.read", "ask", reads("ask")),
        ("files.read", "deny", reads("deny")),
        ("files.read", "unlisted", vec![]),
        ("files.write", "allow", vec![]),
        ("files.write", "ask", vec![("edit", "ask")]),
        ("files.write", "deny", vec![("edit", "deny")]),
        ("files.write", "unlisted", vec![("edit", "ask")]),
        ("web.fetch", "allow", vec![]),
        ("web.fetch", "ask", vec![("webfetch", "ask")]),
        ("web.fetch", "deny", vec![("webfetch", "deny")]),
        ("web.fetch", "unlisted", vec![("webfetch", "ask")]),
        ("web.search", "allow", vec![]),
        ("web.search", "ask", vec![("websearch", "ask")]),
        ("web.search", "deny", vec![("websearch", "deny")]),
        ("web.search", "unlisted", vec![("websearch", "deny")]),
    ];
    for (right, level, keys) in cases {
        let agent = AgentSpec {
            rights: at_levels(&allowing_all_but(&[right]), &[(right, level)]),
            ..reviewer()
        };
        let mut expected = pairs(&keys);
        if matches!(right, "files.read" | "web.search") && !keys.is_empty() {
            expected.push(("codesearch".into(), keys[0].1.into()));
        }
        if !keys.is_empty() {
            expected.push(("task".into(), "deny".into()));
        }
        assert_eq!(permission(&agent), expected, "{right} {level}");
    }
}

#[test]
fn gives_codesearch_the_stricter_of_files_read_and_web_search_whenever_either_writes_one() {
    // (files.read, web.search, codesearch)
    let cases = [
        ("allow", "allow", None),
        ("unlisted", "allow", None),
        ("ask", "allow", Some("ask")),
        ("deny", "allow", Some("deny")),
        ("allow", "ask", Some("ask")),
        ("allow", "deny", Some("deny")),
        ("allow", "unlisted", Some("deny")),
        ("unlisted", "unlisted", Some("deny")),
        ("ask", "ask", Some("ask")),
        ("ask", "deny", Some("deny")),
        ("deny", "ask", Some("deny")),
        ("ask", "unlisted", Some("deny")),
    ];
    for (read, search, codesearch) in cases {
        let agent = AgentSpec {
            rights: at_levels(
                &allowing_all_but(&["files.read", "web.search"]),
                &[("files.read", read), ("web.search", search)],
            ),
            ..reviewer()
        };
        let found = permission(&agent)
            .into_iter()
            .find(|(key, _)| key == "codesearch")
            .map(|(_, value)| value);
        assert_eq!(
            found.as_deref(),
            codesearch,
            "files.read {read}, web.search {search}"
        );
    }
}

#[test]
fn denies_task_whenever_permission_holds_an_ask_or_a_deny() {
    let task = |agent: &AgentSpec| {
        permission(agent)
            .iter()
            .any(|(k, v)| k == "task" && v == "deny")
    };
    assert!(!task(&on_github(
        &["github.*", "github.get_pull_request"],
        &[],
        &[]
    )));
    assert!(task(&on_github(
        &["github.*"],
        &["github.add_issue_comment"],
        &[]
    )));
    assert!(task(&on_github(
        &["github.*"],
        &[],
        &["github.merge_pull_request"]
    )));
    assert!(task(&on_github(&[], &[], &[])));
    assert!(task(&agent(&allowing_all_but(&["shell"]), &[], &["shell"])));
    assert!(!task(&agent(&allowing_all_but(&[]), &[], &[])));
}

#[test]
fn says_in_its_description_that_subagents_are_off_when_task_is_denied() {
    let description = |agent: &AgentSpec| {
        key(agent, "agent")["reviewer"]["description"]
            .as_str()
            .unwrap()
            .to_string()
    };
    assert_eq!(
        description(&agent(&allowing_all_but(&[]), &[], &[])),
        "Managed by Escadre. Edit escadre.yaml instead."
    );
    assert_eq!(
        description(&agent(
            &allowing_all_but(&["web.fetch"]),
            &["web.fetch"],
            &[]
        )),
        "Managed by Escadre. Edit escadre.yaml instead. Subagents are turned off, so they can't get around its rules."
    );
}

#[test]
fn orders_keys_built_ins_then_codesearch_and_task_then_each_tool_in_agent_order() {
    let agent = AgentSpec {
        tools: vec![docs(), github()],
        ..agent(
            &[
                "github.list_issues",
                "docs.search",
                "github.get_pull_request",
            ],
            &[
                "shell",
                "files.read",
                "web.search",
                "github.add_issue_comment",
            ],
            &["files.write", "web.fetch", "docs.delete", "github.*"],
        )
    };
    assert_eq!(
        permission(&agent),
        pairs(&[
            ("bash", "ask"),
            ("read", "ask"),
            ("glob", "ask"),
            ("grep", "ask"),
            ("list", "ask"),
            ("lsp", "ask"),
            ("edit", "deny"),
            ("webfetch", "deny"),
            ("websearch", "ask"),
            ("codesearch", "ask"),
            ("task", "deny"),
            ("docs_*", "ask"),
            ("docs_search", "allow"),
            ("docs_delete", "deny"),
            ("github_*", "deny"),
            ("github_list_issues", "allow"),
            ("github_get_pull_request", "allow"),
            ("github_add_issue_comment", "ask"),
        ])
    );
}

#[test]
fn writes_each_tool_wildcard_cell_and_leaves_a_denied_server_out_of_mcp() {
    let cases = [
        ("allow", vec![], vec!["github"]),
        ("ask", vec![("github_*", "ask")], vec!["github"]),
        ("deny", vec![("github_*", "deny")], vec![]),
        ("unlisted", vec![("github_*", "ask")], vec!["github"]),
    ];
    for (level, keys, kept) in cases {
        let agent = AgentSpec {
            tools: vec![github()],
            rights: at_levels(&allowing_all_but(&[]), &[("github.*", level)]),
            ..reviewer()
        };
        let mut expected = pairs(&keys);
        if !keys.is_empty() {
            expected.insert(0, ("task".into(), "deny".into()));
        }
        assert_eq!(permission(&agent), expected, "github.* {level}");
        assert_eq!(servers(&agent), kept, "github.* {level}");
        assert_eq!(Opencode.check(&agent), [], "github.* {level}");
    }
}

#[test]
fn writes_every_per_tool_and_tool_wildcard_combination_with_the_per_tool_key_last() {
    // (github.*, github.get_pull_request, keys after `task`, github kept in mcp)
    let cases = [
        ("allow", "allow", vec![], true),
        (
            "allow",
            "ask",
            vec![("github_get_pull_request", "ask")],
            true,
        ),
        (
            "allow",
            "deny",
            vec![("github_get_pull_request", "deny")],
            true,
        ),
        (
            "ask",
            "allow",
            vec![("github_*", "ask"), ("github_get_pull_request", "allow")],
            true,
        ),
        (
            "ask",
            "ask",
            vec![("github_*", "ask"), ("github_get_pull_request", "ask")],
            true,
        ),
        (
            "ask",
            "deny",
            vec![("github_*", "ask"), ("github_get_pull_request", "deny")],
            true,
        ),
        (
            "deny",
            "allow",
            vec![("github_*", "deny"), ("github_get_pull_request", "allow")],
            true,
        ),
        (
            "deny",
            "ask",
            vec![("github_*", "deny"), ("github_get_pull_request", "ask")],
            true,
        ),
        (
            "deny",
            "deny",
            vec![("github_*", "deny"), ("github_get_pull_request", "deny")],
            false,
        ),
        (
            "unlisted",
            "allow",
            vec![("github_*", "ask"), ("github_get_pull_request", "allow")],
            true,
        ),
        (
            "unlisted",
            "ask",
            vec![("github_*", "ask"), ("github_get_pull_request", "ask")],
            true,
        ),
        (
            "unlisted",
            "deny",
            vec![("github_*", "ask"), ("github_get_pull_request", "deny")],
            true,
        ),
    ];
    for (server, tool, keys, kept) in cases {
        let agent = AgentSpec {
            tools: vec![github()],
            rights: at_levels(
                &allowing_all_but(&[]),
                &[("github.*", server), ("github.get_pull_request", tool)],
            ),
            ..reviewer()
        };
        let mut expected = pairs(&keys);
        if !keys.is_empty() {
            expected.insert(0, ("task".into(), "deny".into()));
        }
        assert_eq!(
            permission(&agent),
            expected,
            "github.* {server}, github.get_pull_request {tool}"
        );
        assert_eq!(
            servers(&agent) == ["github"],
            kept,
            "github.* {server}, github.get_pull_request {tool}"
        );
        assert_eq!(
            Opencode.check(&agent),
            [],
            "github.* {server}, github.get_pull_request {tool}"
        );
    }
}

#[test]
fn writes_a_narrow_setting_for_every_unlisted_right_with_no_diagnostic() {
    let agent = AgentSpec {
        tools: vec![github(), docs()],
        ..reviewer()
    };
    assert_eq!(
        permission(&agent),
        pairs(&[
            ("bash", "ask"),
            ("edit", "ask"),
            ("webfetch", "ask"),
            ("websearch", "deny"),
            ("codesearch", "deny"),
            ("task", "deny"),
            ("github_*", "ask"),
            ("docs_*", "ask"),
        ])
    );
    assert_eq!(servers(&agent), ["github", "docs"]);
    assert_eq!(Opencode.check(&agent), []);
}

fn bypass(rights: &str) -> Diagnostic {
    Diagnostic::warning(
        "opencode/shell-bypass",
        format!(
            "reviewer can get around its {rights} rules through shell commands, which run without asking"
        ),
    )
    .with_fix("deny shell, or ask before it")
    .with_agent("reviewer")
    .with_path(at(&["rights"]))
}

#[test]
fn warns_that_shell_commands_get_around_each_asked_or_denied_right_while_shell_is_allowed() {
    for right in ["files.read", "files.write", "web.fetch", "web.search"] {
        let allow = allowing_all_but(&[right]);
        assert_eq!(
            Opencode.check(&agent(&allow, &[right], &[])),
            [bypass(right)],
            "{right} ask"
        );
        assert_eq!(
            Opencode.check(&agent(&allow, &[], &[right])),
            [bypass(right)],
            "{right} deny"
        );
    }
    assert_eq!(
        Opencode.check(&agent(
            &["shell"],
            &["web.search", "files.read"],
            &["web.fetch", "files.write"]
        )),
        [bypass("files.read, files.write, web.fetch, web.search")]
    );
}

#[test]
fn doesn_t_warn_about_shell_commands_while_opencode_asks_before_them_or_denies_them() {
    let rest = (
        &["files.read", "web.search"][..],
        &["files.write", "web.fetch"][..],
    );
    for shell in ["ask", "deny", "unlisted"] {
        let mut ask = rest.0.to_vec();
        let mut deny = rest.1.to_vec();
        match shell {
            "ask" => ask.push("shell"),
            "deny" => deny.push("shell"),
            _ => {}
        }
        assert_eq!(
            Opencode.check(&agent(&[], &ask, &deny)),
            [],
            "shell {shell}"
        );
    }
    assert_eq!(
        Opencode.check(&agent(&allowing_all_but(&[]), &[], &[])),
        [],
        "nothing to get around"
    );
}
