//! What Cursor's CLI can enforce of an agent's rights (M8 spec §5.4, §5.7): every cell of the
//! rights table, the unlisted column, every per-tool and `<tool>.*` combination, and shell bypass.

use std::collections::BTreeMap;

use escadre_cursor::Cursor;
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, HostInfo, PathSegment, Provider, Right, Rights, ToolSpec,
};
use indexmap::IndexMap;

/// Rights or rules, as written.
type Texts = &'static [&'static str];

/// `shell`, `files.read`, or `tool.name`.
fn right(text: &str) -> Right {
    BuiltinRight::from_name(text)
        .map(Right::Builtin)
        .unwrap_or_else(|| {
            let (tool, name) = text.split_once('.').unwrap();
            Right::Mcp {
                tool: tool.into(),
                name: name.into(),
            }
        })
}

fn tool(name: &str) -> ToolSpec {
    ToolSpec::Stdio {
        name: name.into(),
        command: "npx".into(),
        args: vec![],
        env: IndexMap::new(),
    }
}

/// `reviewer` with the tools `github` and `docs` and these rights.
fn agent(allow: &[&str], ask: &[&str], deny: &[&str]) -> AgentSpec {
    let list = |texts: &[&str]| texts.iter().map(|t| right(t)).collect();
    AgentSpec {
        name: "reviewer".into(),
        provider: "cursor".into(),
        workspace: Some("/home/me/agents/reviewer".into()),
        role: "You review pull requests.\n".into(),
        tools: vec![tool("github"), tool("docs")],
        rights: Rights {
            allow: list(allow),
            ask: list(ask),
            deny: list(deny),
        },
        ..AgentSpec::default()
    }
}

/// The rendered file labelled `label`, if any.
fn rendered(agent: &AgentSpec, label: &str) -> Option<String> {
    let host = HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::new(),
    };
    Cursor
        .render(agent, &host)
        .unwrap()
        .into_iter()
        .find(|r| r.label == label)
        .map(|r| r.content)
}

/// `.cursor/cli.json` holding these rules, as `serde_json` pretty-prints it.
fn permissions(allow: &[&str], deny: &[&str]) -> String {
    let list = |rules: &[&str]| {
        if rules.is_empty() {
            return "[]".to_string();
        }
        let lines: Vec<String> = rules.iter().map(|r| format!("      \"{r}\"")).collect();
        format!("[\n{}\n    ]", lines.join(",\n"))
    };
    format!(
        "{{\n  \"permissions\": {{\n    \"allow\": {},\n    \"deny\": {}\n  }}\n}}\n",
        list(allow),
        list(deny)
    )
}

/// The servers `.cursor/mcp.json` holds, in order.
fn servers(agent: &AgentSpec) -> Vec<String> {
    let Some(text) = rendered(agent, ".cursor/mcp.json") else {
        return Vec::new();
    };
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    json["mcpServers"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect()
}

fn at(list: Option<&str>) -> Vec<PathSegment> {
    let mut path: Vec<PathSegment> = vec!["agents".into(), "reviewer".into(), "rights".into()];
    path.extend(list.map(PathSegment::from));
    path
}

fn error(code: &str, message: &str, fix: &str, list: &str) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(at(Some(list)))
}

/// `cursor/unlisted-unverified` naming `rights`.
fn unverified(rights: &str) -> Diagnostic {
    Diagnostic::warning(
        "cursor/unlisted-unverified",
        format!("cursor may not ask before {rights} when escadre.yaml doesn't list them"),
    )
    .with_fix("list them where cursor can enforce them, or check its behavior after apply")
    .with_agent("reviewer")
    .with_path(at(None))
}

/// `cursor/experimental` for allowing `right` with the derived `rule`.
fn experimental(right: &str, rule: &str) -> Diagnostic {
    Diagnostic::warning(
        "cursor/experimental",
        format!("Escadre's cursor support for allowing {right} with {rule} is experimental"),
    )
    .with_fix("check after apply that agent runs it without asking, or remove it from allow")
    .with_agent("reviewer")
    .with_path(at(Some("allow")))
}

fn cant_deny(right: &str) -> Diagnostic {
    error(
        "cursor/cant-deny",
        &format!("escadre can't deny {right} on cursor yet"),
        "remove it from deny, or move reviewer to a provider that can deny it",
        "deny",
    )
}

#[test]
fn writes_each_allowed_and_denied_cell_as_its_rule_and_ask_as_no_rule() {
    // (allow, ask, deny, the allow rules, the deny rules)
    let cases: [(Texts, Texts, Texts, Texts, Texts); 13] = [
        (&["shell"], &[], &[], &["Shell(*)"], &[]),
        (&[], &["shell"], &[], &[], &[]),
        (&["files.read"], &[], &[], &["Read(**)"], &[]),
        (&["files.write"], &[], &[], &["Write(**)"], &[]),
        (&["web.fetch"], &[], &[], &["WebFetch(*)"], &[]),
        (&[], &["web.fetch"], &[], &[], &[]),
        (&[], &[], &["web.fetch"], &[], &["WebFetch(*)"]),
        (
            &["github.get_pull_request"],
            &[],
            &[],
            &["Mcp(github:get_pull_request)"],
            &[],
        ),
        (&[], &["github.get_pull_request"], &[], &[], &[]),
        (
            &[],
            &[],
            &["github.merge_pull_request"],
            &[],
            &["Mcp(github:merge_pull_request)"],
        ),
        (&["github.*"], &[], &[], &["Mcp(github:*)"], &[]),
        (&[], &["github.*"], &[], &[], &[]),
        (&[], &[], &["github.*"], &[], &["Mcp(github:*)"]),
    ];
    for (allow, ask, deny, allowed, denied) in cases {
        let agent = agent(allow, ask, deny);
        assert_eq!(
            rendered(&agent, ".cursor/cli.json"),
            Some(permissions(allowed, denied)),
            "{allow:?} {ask:?} {deny:?}"
        );
    }
}

#[test]
fn writes_nothing_for_unlisted_rights_and_keeps_both_lists() {
    let agent = agent(&[], &[], &[]);
    assert_eq!(
        rendered(&agent, ".cursor/cli.json"),
        Some("{\n  \"permissions\": {\n    \"allow\": [],\n    \"deny\": []\n  }\n}\n".into())
    );
    assert_eq!(servers(&agent), ["github", "docs"]);
}

#[test]
fn orders_built_in_rules_first_then_mcp_rules_in_rights_order() {
    let agent = agent(
        &[
            "github.*",
            "web.fetch",
            "docs.search",
            "files.write",
            "shell",
            "files.read",
        ],
        &[],
        &["docs.delete", "github.merge_pull_request"],
    );
    assert_eq!(
        rendered(&agent, ".cursor/cli.json"),
        Some(permissions(
            &[
                "Shell(*)",
                "Read(**)",
                "Write(**)",
                "WebFetch(*)",
                "Mcp(github:*)",
                "Mcp(docs:search)"
            ],
            &["Mcp(docs:delete)", "Mcp(github:merge_pull_request)"]
        ))
    );
    let agent = AgentSpec {
        rights: Rights {
            deny: vec![right("docs.delete"), right("web.fetch")],
            ..Rights::default()
        },
        ..agent
    };
    assert_eq!(
        rendered(&agent, ".cursor/cli.json"),
        Some(permissions(&[], &["WebFetch(*)", "Mcp(docs:delete)"]))
    );
}

#[test]
fn warns_that_each_derived_allow_rule_is_experimental() {
    assert_eq!(
        Cursor.check(&agent(&["shell"], &[], &[])),
        [
            experimental("shell", "Shell(*)"),
            unverified("files.write, web.search")
        ]
    );
    assert_eq!(
        Cursor.check(&agent(&["files.read"], &[], &[])),
        [
            experimental("files.read", "Read(**)"),
            unverified("files.write, web.search")
        ]
    );
    assert_eq!(
        Cursor.check(&agent(&["files.write"], &[], &[])),
        [
            experimental("files.write", "Write(**)"),
            unverified("web.search")
        ]
    );
    // One warning per right, in allow order.
    assert_eq!(
        Cursor.check(&agent(&["files.write", "web.fetch", "shell"], &[], &[])),
        [
            experimental("files.write", "Write(**)"),
            experimental("shell", "Shell(*)"),
            unverified("web.search")
        ]
    );
}

#[test]
fn can_t_allow_web_search() {
    assert_eq!(
        Cursor.check(&agent(&["web.search"], &[], &[])),
        [
            error(
                "cursor/cant-allow",
                "escadre can't allow web.search on cursor yet",
                "remove it from allow",
                "allow"
            ),
            unverified("files.write")
        ]
    );
    // No rule is written for it.
    assert_eq!(
        rendered(&agent(&["web.search"], &[], &[]), ".cursor/cli.json"),
        Some(permissions(&[], &[]))
    );
}

#[test]
fn can_t_ask_before_files_or_web_search() {
    assert_eq!(
        Cursor.check(&agent(&[], &["files.read"], &[])),
        [
            error(
                "cursor/cant-ask",
                "escadre can't make cursor ask before files.read yet",
                "move files.read to allow, or remove it from ask",
                "ask"
            ),
            unverified("files.write, web.search")
        ]
    );
    assert_eq!(
        Cursor.check(&agent(&[], &["files.write"], &[])),
        [
            error(
                "cursor/cant-ask",
                "escadre can't make cursor ask before files.write yet",
                "move files.write to allow, or remove it from ask",
                "ask"
            ),
            unverified("web.search")
        ]
    );
    assert_eq!(
        Cursor.check(&agent(&[], &["web.search"], &[])),
        [
            error(
                "cursor/cant-ask",
                "escadre can't make cursor ask before web.search yet",
                "remove it from ask",
                "ask"
            ),
            unverified("files.write")
        ]
    );
}

#[test]
fn can_t_deny_shell_files_or_web_search() {
    assert_eq!(
        Cursor.check(&agent(&[], &[], &["shell"])),
        [cant_deny("shell"), unverified("files.write, web.search")]
    );
    assert_eq!(
        Cursor.check(&agent(&[], &[], &["files.read"])),
        [
            cant_deny("files.read"),
            unverified("files.write, web.search")
        ]
    );
    assert_eq!(
        Cursor.check(&agent(&[], &[], &["files.write"])),
        [cant_deny("files.write"), unverified("web.search")]
    );
    assert_eq!(
        Cursor.check(&agent(&[], &[], &["web.search"])),
        [cant_deny("web.search"), unverified("files.write")]
    );
    // A denied built-in without a verified form writes no rule, the derived ones included.
    for denied in ["shell", "files.read", "files.write", "web.search"] {
        assert_eq!(
            rendered(&agent(&[], &[], &[denied]), ".cursor/cli.json"),
            Some(permissions(&[], &[])),
            "{denied}"
        );
    }
}

#[test]
fn checks_nothing_for_the_cells_it_writes_without_a_derived_rule() {
    for (allow, ask, deny) in [
        (&[][..], &["shell"][..], &[][..]),
        (&["web.fetch"], &[], &[]),
        (&[], &["web.fetch"], &[]),
        (&[], &[], &["web.fetch"]),
        (&["github.get_pull_request"], &[], &[]),
        (&[], &["github.get_pull_request"], &[]),
        (&[], &[], &["github.get_pull_request"]),
        (&["github.*"], &[], &[]),
        (&[], &["github.*"], &[]),
        (&[], &[], &["github.*"]),
    ] {
        assert_eq!(
            Cursor.check(&agent(allow, ask, deny)),
            [unverified("files.write, web.search")],
            "{allow:?} {ask:?} {deny:?}"
        );
    }
}

#[test]
fn warns_only_that_unlisted_files_write_and_web_search_may_not_ask() {
    // No `rights`: `shell`, `web.fetch`, `github.*` and `docs.*` ask in allowlist mode and
    // `files.read` is allowed, so only these two get a diagnostic, and none is an error.
    assert_eq!(
        Cursor.check(&agent(&[], &[], &[])),
        [unverified("files.write, web.search")]
    );
    let none = AgentSpec {
        tools: vec![],
        ..agent(&[], &[], &[])
    };
    assert_eq!(Cursor.check(&none), [unverified("files.write, web.search")]);
    assert_eq!(
        Cursor.check(&agent(&["files.read", "files.write"], &["shell"], &[])),
        [
            experimental("files.read", "Read(**)"),
            experimental("files.write", "Write(**)"),
            unverified("web.search")
        ]
    );
}

#[test]
fn checks_each_per_tool_right_against_its_server_s_tool_star() {
    let asked_under_allowed = error(
        "cursor/tool-override",
        "cursor writes ask as no rule, so github.add_issue_comment can't be asked while github.* is allowed",
        "list github's tools one by one instead of github.*",
        "ask",
    );
    let allowed_under_denied = error(
        "cursor/tool-override",
        "cursor applies the strictest rule, so github.get_pull_request can't be allowed while github.* is denied",
        "list github's tools one by one instead of github.*",
        "allow",
    );
    let asked_under_denied = error(
        "cursor/tool-override",
        "cursor applies the strictest rule, so github.add_issue_comment can't be asked while github.* is denied",
        "list github's tools one by one instead of github.*",
        "ask",
    );
    // (server, per-tool right and its level, the diagnostics besides the unlisted warning, the
    // allow rules, the deny rules)
    let cases: [(&str, &str, Vec<Diagnostic>, Texts, Texts); 12] = [
        (
            "allow",
            "allow",
            vec![],
            &["Mcp(github:*)", "Mcp(github:get_pull_request)"],
            &[],
        ),
        (
            "allow",
            "ask",
            vec![asked_under_allowed],
            &["Mcp(github:*)"],
            &[],
        ),
        (
            "allow",
            "deny",
            vec![],
            &["Mcp(github:*)"],
            &["Mcp(github:merge_pull_request)"],
        ),
        (
            "ask",
            "allow",
            vec![],
            &["Mcp(github:get_pull_request)"],
            &[],
        ),
        ("ask", "ask", vec![], &[], &[]),
        (
            "ask",
            "deny",
            vec![],
            &[],
            &["Mcp(github:merge_pull_request)"],
        ),
        (
            "deny",
            "allow",
            vec![allowed_under_denied],
            &["Mcp(github:get_pull_request)"],
            &["Mcp(github:*)"],
        ),
        (
            "deny",
            "ask",
            vec![asked_under_denied],
            &[],
            &["Mcp(github:*)"],
        ),
        (
            "deny",
            "deny",
            vec![],
            &[],
            &["Mcp(github:*)", "Mcp(github:merge_pull_request)"],
        ),
        (
            "unlisted",
            "allow",
            vec![],
            &["Mcp(github:get_pull_request)"],
            &[],
        ),
        ("unlisted", "ask", vec![], &[], &[]),
        (
            "unlisted",
            "deny",
            vec![],
            &[],
            &["Mcp(github:merge_pull_request)"],
        ),
    ];
    for (server, level, mut expected, allowed, denied) in cases {
        let own = match level {
            "allow" => "github.get_pull_request",
            "ask" => "github.add_issue_comment",
            _ => "github.merge_pull_request",
        };
        let mut lists: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        lists.entry(level).or_default().push(own);
        if server != "unlisted" {
            lists.entry(server).or_default().insert(0, "github.*");
        }
        let get = |list: &str| lists.get(list).cloned().unwrap_or_default();
        let agent = agent(&get("allow"), &get("ask"), &get("deny"));
        expected.push(unverified("files.write, web.search"));
        assert_eq!(Cursor.check(&agent), expected, "{server} {level}");
        assert_eq!(
            rendered(&agent, ".cursor/cli.json"),
            Some(permissions(allowed, denied)),
            "{server} {level}"
        );
    }
}

#[test]
fn leaves_a_server_denied_with_tool_star_out_of_mcp_json() {
    assert_eq!(servers(&agent(&[], &[], &["github.*"])), ["docs"]);
    assert_eq!(
        servers(&agent(&[], &[], &["github.merge_pull_request"])),
        ["github", "docs"]
    );
    let both = agent(&[], &[], &["docs.*", "github.*"]);
    assert_eq!(rendered(&both, ".cursor/mcp.json"), None);
    assert_eq!(
        rendered(&both, ".cursor/cli.json"),
        Some(permissions(&[], &["Mcp(docs:*)", "Mcp(github:*)"]))
    );
}

#[test]
fn warns_that_shell_commands_get_around_rules_while_shell_is_allowed() {
    let bypass = |rights: &str| {
        Diagnostic::warning(
            "cursor/shell-bypass",
            format!(
                "reviewer can get around its {rights} rules through shell commands, which run without asking"
            ),
        )
        .with_fix("ask before shell")
        .with_agent("reviewer")
        .with_path(at(None))
    };
    assert_eq!(
        Cursor.check(&agent(&["shell"], &[], &["web.fetch"])),
        [
            experimental("shell", "Shell(*)"),
            unverified("files.write, web.search"),
            bypass("web.fetch"),
        ]
    );
    assert_eq!(
        Cursor.check(&agent(&["shell"], &["web.fetch"], &[])),
        [
            experimental("shell", "Shell(*)"),
            unverified("files.write, web.search"),
            bypass("web.fetch"),
        ]
    );
    // An asked or unlisted shell asks before every command in allowlist mode.
    for agent in [
        agent(&[], &["shell"], &["web.fetch"]),
        agent(&[], &[], &["web.fetch"]),
        agent(&["shell", "web.fetch"], &[], &[]),
    ] {
        assert!(
            Cursor
                .check(&agent)
                .iter()
                .all(|d| d.code != "cursor/shell-bypass"),
            "{:?}",
            agent.rights
        );
    }
}
