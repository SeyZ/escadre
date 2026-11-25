//! Tools on `opencode` (M8 spec §6.5): `mcp` entries in 1.1.53's shapes, `${NAME}` as
//! `{env:NAME}` in every field, literal substitutions, and tool names that would match
//! OpenCode's own permission keys.

mod common;

use common::*;
use escadre_opencode::Opencode;
use escadre_provider::{AgentSpec, Diagnostic, PathSegment, Provider, ToolSpec};
use indexmap::IndexMap;

fn map(entries: &[(&str, &str)]) -> IndexMap<String, String> {
    entries
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn stdio(name: &str, command: &str, args: &[&str], env: &[(&str, &str)]) -> ToolSpec {
    ToolSpec::Stdio {
        name: name.into(),
        command: command.into(),
        args: args.iter().map(|a| a.to_string()).collect(),
        env: map(env),
    }
}

fn http(name: &str, url: &str, headers: &[(&str, &str)]) -> ToolSpec {
    ToolSpec::Http {
        name: name.into(),
        url: url.into(),
        headers: map(headers),
    }
}

fn with_tools(tools: Vec<ToolSpec>) -> AgentSpec {
    AgentSpec {
        tools,
        ..reviewer()
    }
}

/// `mcp` as compact JSON, keys in file order.
fn mcp(agent: &AgentSpec) -> String {
    serde_json::to_string(&key(agent, "mcp")).unwrap()
}

fn path(segments: &[&str]) -> Vec<PathSegment> {
    segments.iter().map(|s| PathSegment::from(*s)).collect()
}

#[test]
fn writes_stdio_tools_as_local_servers_and_http_tools_as_remote_ones() {
    assert_eq!(
        mcp(&with_tools(vec![github(), docs()])),
        r#"{"github":{"type":"local","command":["npx","-y","@modelcontextprotocol/server-github"],"environment":{"GITHUB_PERSONAL_ACCESS_TOKEN":"{env:GITHUB_TOKEN}"}},"docs":{"type":"remote","url":"https://mcp.example.com/mcp","headers":{"Authorization":"Bearer {env:DOCS_TOKEN}"}}}"#
    );
}

#[test]
fn leaves_out_an_empty_environment_or_headers_and_mcp_without_tools() {
    assert_eq!(
        mcp(&with_tools(vec![
            stdio("bare", "server", &[], &[]),
            http("plain", "https://mcp.example.com/mcp", &[]),
        ])),
        r#"{"bare":{"type":"local","command":["server"]},"plain":{"type":"remote","url":"https://mcp.example.com/mcp"}}"#
    );
    assert_eq!(key(&reviewer(), "mcp"), serde_json::Value::Null);
}

#[test]
fn writes_variables_as_env_references_in_every_field() {
    let agent = with_tools(vec![
        stdio(
            "runner",
            "${TOOLS}/bin/server",
            &[
                "--token",
                "${API_TOKEN}",
                "${A}:${B}",
                "$HOME",
                "${UNCLOSED",
            ],
            &[("API_TOKEN", "${API_TOKEN}"), ("URL", "https://${HOST}/v1")],
        ),
        http(
            "search",
            "https://${SEARCH_HOST}/mcp",
            &[
                ("Authorization", "Bearer ${SEARCH_TOKEN}"),
                ("X-Team", "${TEAM}"),
            ],
        ),
    ]);
    assert_eq!(
        mcp(&agent),
        r#"{"runner":{"type":"local","command":["{env:TOOLS}/bin/server","--token","{env:API_TOKEN}","{env:A}:{env:B}","$HOME","${UNCLOSED"],"environment":{"API_TOKEN":"{env:API_TOKEN}","URL":"https://{env:HOST}/v1"}},"search":{"type":"remote","url":"https://{env:SEARCH_HOST}/mcp","headers":{"Authorization":"Bearer {env:SEARCH_TOKEN}","X-Team":"{env:TEAM}"}}}"#
    );
    assert_eq!(Opencode.check(&agent), []);
}

#[test]
fn keeps_a_denied_server_only_while_one_of_its_tools_is_allowed_or_asked() {
    let agent = |allow: &[&str], ask: &[&str], deny: &[&str]| AgentSpec {
        rights: rights(allow, ask, deny),
        ..with_tools(vec![github(), docs()])
    };
    assert_eq!(servers(&agent(&[], &[], &["github.*"])), ["docs"]);
    assert_eq!(
        servers(&agent(&[], &[], &["github.*", "docs.*"])),
        Vec::<String>::new()
    );
    assert_eq!(
        key(&agent(&[], &[], &["github.*", "docs.*"]), "mcp"),
        serde_json::Value::Null
    );
    assert_eq!(
        servers(&agent(&["github.get_pull_request"], &[], &["github.*"])),
        ["github", "docs"]
    );
    assert_eq!(
        servers(&agent(&[], &["github.add_issue_comment"], &["github.*"])),
        ["github", "docs"]
    );
    assert_eq!(
        servers(&agent(&[], &[], &["github.*", "github.merge_pull_request"])),
        ["docs"]
    );
}

fn substitution(shown: &str, at: &str, path: Vec<PathSegment>) -> Diagnostic {
    Diagnostic::error(
        "opencode/substitution",
        format!("opencode would replace {shown} in {at}"),
    )
    .with_fix("remove the braces, or pass the value through env")
    .with_agent("reviewer")
    .with_path(path)
}

#[test]
fn refuses_a_literal_substitution_in_every_field_opencode_would_replace() {
    let cases = [
        (
            stdio(
                "github",
                "npx",
                &[
                    "-y",
                    "@modelcontextprotocol/server-github",
                    "{file:./token}",
                ],
                &[],
            ),
            substitution(
                "{file:./token}",
                "tools.github.args[2]",
                vec!["tools".into(), "github".into(), "args".into(), 2.into()],
            ),
        ),
        (
            stdio("github", "npx", &["{file:/etc/token}"], &[]),
            substitution(
                "{file:/etc/token}",
                "tools.github.args[0]",
                vec!["tools".into(), "github".into(), "args".into(), 0.into()],
            ),
        ),
        (
            stdio("github", "npx", &["{file:../token}"], &[]),
            substitution(
                "{file:../token}",
                "tools.github.args[0]",
                vec!["tools".into(), "github".into(), "args".into(), 0.into()],
            ),
        ),
        (
            stdio("github", "{file:~/bin/github}", &[], &[]),
            substitution(
                "{file:~/bin/github}",
                "tools.github.command",
                path(&["tools", "github", "command"]),
            ),
        ),
        (
            stdio(
                "github",
                "npx",
                &[],
                &[("GITHUB_PERSONAL_ACCESS_TOKEN", "{env:GITHUB_TOKEN}")],
            ),
            substitution(
                "{env:GITHUB_TOKEN}",
                "tools.github.env.GITHUB_PERSONAL_ACCESS_TOKEN",
                path(&["tools", "github", "env", "GITHUB_PERSONAL_ACCESS_TOKEN"]),
            ),
        ),
        (
            stdio("github", "npx", &[], &[("{env:NAME}", "x")]),
            substitution(
                "{env:NAME}",
                "tools.github.env.{env:NAME}",
                path(&["tools", "github", "env", "{env:NAME}"]),
            ),
        ),
        (
            http("docs", "https://mcp.example.com/{env:DOCS_PATH}", &[]),
            substitution(
                "{env:DOCS_PATH}",
                "tools.docs.url",
                path(&["tools", "docs", "url"]),
            ),
        ),
        (
            http(
                "docs",
                "https://mcp.example.com/mcp",
                &[("Authorization", "Bearer {env:DOCS_TOKEN}")],
            ),
            substitution(
                "{env:DOCS_TOKEN}",
                "tools.docs.headers.Authorization",
                path(&["tools", "docs", "headers", "Authorization"]),
            ),
        ),
        (
            http(
                "docs",
                "https://mcp.example.com/mcp",
                &[("{file:./header}", "x")],
            ),
            substitution(
                "{file:./header}",
                "tools.docs.headers.{file:./header}",
                path(&["tools", "docs", "headers", "{file:./header}"]),
            ),
        ),
        (
            http("docs", "https://mcp.example.com/{env:DOCS", &[]),
            substitution(
                "{env:DOCS",
                "tools.docs.url",
                path(&["tools", "docs", "url"]),
            ),
        ),
        (
            http("docs", "https://x/{file:a}/{env:B}", &[]),
            unquoted(
                "file",
                "tools.docs.url",
                path(&["tools", "docs", "url"]),
                false,
            ),
        ),
    ];
    for (tool, expected) in cases {
        assert_eq!(
            Opencode.check(&with_tools(vec![tool])),
            std::slice::from_ref(&expected),
            "{}",
            expected.message
        );
    }
}

#[test]
fn refuses_a_literal_substitution_in_the_model() {
    let agent = AgentSpec {
        model: Some("anthropic/{env:MODEL}".into()),
        ..reviewer()
    };
    assert_eq!(
        Opencode.check(&agent),
        [substitution(
            "{env:MODEL}",
            "agents.reviewer.model",
            at(&["model"])
        )]
    );
}

#[test]
fn still_checks_a_tool_whose_server_is_left_out() {
    let agent = AgentSpec {
        rights: rights(&[], &[], &["docs.*"]),
        ..with_tools(vec![http("docs", "https://{file:./host}/mcp", &[])])
    };
    assert_eq!(servers(&agent), Vec::<String>::new());
    assert_eq!(
        Opencode.check(&agent),
        [substitution(
            "{file:./host}",
            "tools.docs.url",
            path(&["tools", "docs", "url"])
        )]
    );
}

/// A row that names the field only, with the kind of substitution and `hidden` appended.
fn unquoted(kind: &str, at: &str, path: Vec<PathSegment>, hidden: bool) -> Diagnostic {
    let (marker, fix) = match hidden {
        true => (
            " (it looks like it holds a secret, so it isn't shown)",
            "use ${NAME} here and set its value in your environment or .env",
        ),
        false if kind == "env" => (
            "",
            "use ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the {",
        ),
        false => ("", "remove the braces, or pass the value through env"),
    };
    Diagnostic::error(
        "opencode/substitution",
        format!("opencode would replace {{{kind}:…}} in {at}{marker}"),
    )
    .with_fix(fix)
    .with_agent("reviewer")
    .with_path(path)
}

#[test]
fn never_quotes_a_substitution_or_an_env_key_that_looks_like_a_secret() {
    const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let cases = [
        (
            stdio("github", "npx", &["{env:AKIAIOSFODNN7EXAMPLE}"], &[]),
            unquoted(
                "env",
                "tools.github.args[0]",
                vec!["tools".into(), "github".into(), "args".into(), 0.into()],
                true,
            ),
        ),
        (
            http(
                "docs",
                "https://mcp.example.com/mcp",
                &[("Authorization", &format!("Bearer {{file:./{TOKEN}}}"))],
            ),
            unquoted(
                "file",
                "tools.docs.headers.Authorization",
                path(&["tools", "docs", "headers", "Authorization"]),
                true,
            ),
        ),
        (
            stdio("github", "npx", &[], &[("{env:AKIAIOSFODNN7EXAMPLE}", "x")]),
            unquoted("env", "tools.github.env", path(&["tools", "github", "env"]), true),
        ),
        (
            stdio("github", "npx", &[], &[(TOKEN, "{env:GITHUB_TOKEN}")]),
            Diagnostic::error(
                "opencode/substitution",
                "opencode would replace {env:GITHUB_TOKEN} in an entry of tools.github.env (its name looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("remove the braces, or pass the value through env")
            .with_agent("reviewer")
            .with_path(path(&["tools", "github", "env"])),
        ),
        (
            http("docs", "https://mcp.example.com/mcp", &[(TOKEN, "{env:DOCS_TOKEN}")]),
            Diagnostic::error(
                "opencode/substitution",
                "opencode would replace {env:DOCS_TOKEN} in an entry of tools.docs.headers (its name looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("remove the braces, or pass the value through env")
            .with_agent("reviewer")
            .with_path(path(&["tools", "docs", "headers"])),
        ),
    ];
    for (tool, expected) in cases {
        let found = Opencode.check(&with_tools(vec![tool]));
        assert_eq!(
            found,
            std::slice::from_ref(&expected),
            "{}",
            expected.message
        );
        let shown = format!("{found:?}");
        assert!(
            !shown.contains("AKIA") && !shown.contains("ghp_"),
            "{shown}"
        );
    }
    let model = AgentSpec {
        model: Some("{env:AKIAIOSFODNN7EXAMPLE}/claude".into()),
        ..reviewer()
    };
    assert_eq!(
        Opencode.check(&model),
        [unquoted(
            "env",
            "agents.reviewer.model",
            at(&["model"]),
            true
        )]
    );
}

#[test]
fn names_only_the_field_of_a_substitution_that_isn_t_a_variable_name() {
    let cases = [
        (
            http("docs", "https://mcp.example.com/{env:lower}", &[]),
            unquoted(
                "env",
                "tools.docs.url",
                path(&["tools", "docs", "url"]),
                false,
            ),
        ),
        (
            stdio("github", "npx", &["{file:./token"], &[]),
            unquoted(
                "file",
                "tools.github.args[0]",
                vec!["tools".into(), "github".into(), "args".into(), 0.into()],
                false,
            ),
        ),
        (
            stdio("github", "npx", &[], &[("DB_PASSWORD", "p{file:Wd9xKq7}z")]),
            unquoted(
                "file",
                "tools.github.env.DB_PASSWORD",
                path(&["tools", "github", "env", "DB_PASSWORD"]),
                false,
            ),
        ),
        (
            stdio(
                "github",
                "npx",
                &[],
                &[("DB_PASSWORD", "p{env:Wd9xKq2LmZ7vB4")],
            ),
            unquoted(
                "env",
                "tools.github.env.DB_PASSWORD",
                path(&["tools", "github", "env", "DB_PASSWORD"]),
                false,
            ),
        ),
    ];
    for (tool, expected) in cases {
        let found = Opencode.check(&with_tools(vec![tool]));
        assert_eq!(
            found,
            std::slice::from_ref(&expected),
            "{}",
            expected.message
        );
        assert!(!format!("{found:?}").contains("Wd9x"));
    }
}

fn tool_name(tool: &str, keys: &str) -> Diagnostic {
    Diagnostic::error(
        "opencode/tool-name",
        format!("opencode would apply rights on tools.{tool} to its own {keys}"),
    )
    .with_fix("rename the tool")
    .with_agent("reviewer")
    .with_path(path(&["tools", tool]))
}

#[test]
fn refuses_a_tool_whose_rules_would_match_opencode_s_own_keys() {
    let cases = [
        ("external", "external_directory"),
        ("doom", "doom_loop"),
        ("plan", "plan_enter, plan_exit"),
        ("apply", "apply_patch"),
        ("experimental", "experimental_image_generate"),
        (
            "opencode",
            "opencode_list_mcp_resources, opencode_read_mcp_resource",
        ),
    ];
    for (tool, keys) in cases {
        let agent = |allow: &[&str], ask: &[&str], deny: &[&str]| AgentSpec {
            rights: rights(allow, ask, deny),
            ..with_tools(vec![http(tool, "https://mcp.example.com/mcp", &[])])
        };
        let all = format!("{tool}.*");
        let one = format!("{tool}.run");
        let expected = [tool_name(tool, keys)];
        assert_eq!(
            Opencode.check(&agent(&[], &[], &[])),
            expected,
            "{tool} unlisted"
        );
        assert_eq!(
            Opencode.check(&agent(&[], &[&all], &[])),
            expected,
            "{tool}.* ask"
        );
        assert_eq!(
            Opencode.check(&agent(&[], &[], &[&all])),
            expected,
            "{tool}.* deny"
        );
        assert_eq!(
            Opencode.check(&agent(&[&all], &[], &[&one])),
            expected,
            "{tool}.run deny"
        );
        assert_eq!(
            Opencode.check(&agent(&[&all, &one], &[], &[])),
            [],
            "{tool}.* allowed writes no rule"
        );
    }
}

#[test]
fn accepts_tool_names_that_only_share_a_start_with_opencode_s_keys() {
    let agent = with_tools(vec![
        http("planner", "https://mcp.example.com/mcp", &[]),
        http("doom-loop", "https://mcp.example.com/mcp", &[]),
        http("open", "https://mcp.example.com/mcp", &[]),
    ]);
    assert_eq!(Opencode.check(&agent), []);
}
