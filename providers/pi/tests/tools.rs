//! Each tool as a server of `.pi/mcp.json` (M8 spec §7.5, §7.7, §2.4): the fields Pi expands a
//! variable in, the `Bearer ${NAME}` form, values Pi would run as commands, and servers turned
//! off.

mod common;

use common::*;
use escadre_pi::Pi;
use escadre_provider::{AgentSpec, Diagnostic, PathSegment, Provider, ToolSpec};

/// `reviewer` with `tool`, every right pi needs allowed and `tool`'s server allowed.
fn with(tool: ToolSpec) -> AgentSpec {
    let all = format!("{}.*", tool.name());
    AgentSpec {
        tools: vec![tool],
        ..bare(runs(&[all.as_str()], &[], &[]))
    }
}

fn keys(tool: &str, field: &str, key: &str) -> Vec<PathSegment> {
    path(&["tools", tool, field, key])
}

fn bearer(tool: &str, header: &str) -> Diagnostic {
    Diagnostic::warning(
        "pi/experimental",
        format!(
            "Escadre's pi support for a variable after Bearer in a header (tools.{tool}.headers.{header}) is experimental"
        ),
    )
    .with_fix("check that the server accepts reviewer's calls after apply")
    .with_agent("reviewer")
    .with_path(keys(tool, "headers", header))
}

fn not_whole(tool: &str, field: &str, key: &str, name: &str) -> Diagnostic {
    Diagnostic::error(
        "pi/variable",
        format!("pi reads a variable in tools.{tool}.{field}.{key} only as the whole value"),
    )
    .with_fix(format!("make the whole value ${{{name}}}"))
    .with_agent("reviewer")
    .with_path(keys(tool, field, key))
}

fn command_value(tool: &str, field: &str, key: &str) -> Diagnostic {
    Diagnostic::error(
        "pi/command-value",
        format!("pi would run tools.{tool}.{field}.{key} as a command, since it starts with !"),
    )
    .with_fix("remove the leading !")
    .with_agent("reviewer")
    .with_path(keys(tool, field, key))
}

#[test]
fn keeps_a_whole_variable_in_env_and_headers_as_written() {
    let stdio = with(stdio(
        "github",
        "npx",
        &[],
        &[("GITHUB_TOKEN", "${GITHUB_TOKEN}"), ("LOG_LEVEL", "debug")],
    ));
    assert_eq!(Pi.check(&stdio), vec![]);
    assert_eq!(
        server(&stdio, "github"),
        r#"{"command":"npx","env":{"GITHUB_TOKEN":"${GITHUB_TOKEN}","LOG_LEVEL":"debug"}}"#
    );
    let http = with(http(
        "docs",
        "https://mcp.example.com/mcp",
        &[("X-Key", "${DOCS_KEY}"), ("Accept", "application/json")],
    ));
    assert_eq!(Pi.check(&http), vec![]);
    assert_eq!(
        server(&http, "docs"),
        r#"{"url":"https://mcp.example.com/mcp","headers":{"X-Key":"${DOCS_KEY}","Accept":"application/json"}}"#
    );
}

#[test]
fn keeps_a_variable_after_bearer_in_any_header_and_warns_it_is_experimental() {
    let agent = with(http(
        "docs",
        "https://mcp.example.com/mcp",
        &[
            ("Authorization", "Bearer ${DOCS_TOKEN}"),
            ("X-Upstream", "Bearer ${UPSTREAM_TOKEN}"),
        ],
    ));
    assert_eq!(
        Pi.check(&agent),
        vec![
            bearer("docs", "Authorization"),
            bearer("docs", "X-Upstream")
        ]
    );
    assert_eq!(
        server(&agent, "docs"),
        r#"{"url":"https://mcp.example.com/mcp","headers":{"Authorization":"Bearer ${DOCS_TOKEN}","X-Upstream":"Bearer ${UPSTREAM_TOKEN}"}}"#
    );
}

#[test]
fn refuses_a_variable_in_command_args_and_url_which_pi_does_not_expand() {
    let agent = with(stdio(
        "github",
        "${GITHUB_BIN}",
        &["-y", "--token=${GITHUB_TOKEN}"],
        &[],
    ));
    assert_eq!(
        Pi.check(&agent),
        vec![
            Diagnostic::error(
                "pi/variable",
                "pi doesn't expand variables in tools.github.command"
            )
            .with_fix("pass it through env as GITHUB_BIN: ${GITHUB_BIN}")
            .with_agent("reviewer")
            .with_path(path(&["tools", "github", "command"])),
            Diagnostic::error(
                "pi/variable",
                "pi doesn't expand variables in tools.github.args[1]"
            )
            .with_fix("pass it through env as GITHUB_TOKEN: ${GITHUB_TOKEN}")
            .with_agent("reviewer")
            .with_path(vec![
                "tools".into(),
                "github".into(),
                "args".into(),
                1.into()
            ]),
        ]
    );
    let agent = with(http("docs", "https://${DOCS_HOST}/mcp", &[]));
    assert_eq!(
        Pi.check(&agent),
        vec![
            Diagnostic::error(
                "pi/variable",
                "pi doesn't expand variables in tools.docs.url"
            )
            .with_fix(
                "write the URL out in full, or send the variable in a header as its whole value"
            )
            .with_agent("reviewer")
            .with_path(path(&["tools", "docs", "url"]))
        ]
    );
}

#[test]
fn reads_a_variable_in_env_and_headers_only_as_the_whole_value() {
    let agent = with(stdio(
        "github",
        "npx",
        &[],
        &[
            ("GITHUB_HOST", "https://${GITHUB_HOST}"),
            ("GITHUB_TOKEN", "Bearer ${GITHUB_TOKEN}"),
        ],
    ));
    assert_eq!(
        Pi.check(&agent),
        vec![
            not_whole("github", "env", "GITHUB_HOST", "GITHUB_HOST"),
            not_whole("github", "env", "GITHUB_TOKEN", "GITHUB_TOKEN"),
        ]
    );
    let agent = with(http(
        "docs",
        "https://mcp.example.com/mcp",
        &[
            ("X-Key", "key-${DOCS_KEY}"),
            ("Authorization", "Token ${DOCS_TOKEN}"),
            ("X-Both", "Bearer ${A}${B}"),
        ],
    ));
    assert_eq!(
        Pi.check(&agent),
        vec![
            not_whole("docs", "headers", "X-Key", "DOCS_KEY"),
            not_whole("docs", "headers", "Authorization", "DOCS_TOKEN"),
            not_whole("docs", "headers", "X-Both", "A"),
        ]
    );
}

#[test]
fn refuses_a_value_pi_would_run_as_a_command() {
    let agent = with(stdio(
        "github",
        "npx",
        &[],
        &[("GITHUB_TOKEN", "!gh auth token")],
    ));
    assert_eq!(
        Pi.check(&agent),
        vec![command_value("github", "env", "GITHUB_TOKEN")]
    );
    let agent = with(http(
        "docs",
        "https://mcp.example.com/mcp",
        &[("Authorization", "!echo Bearer $(gh auth token)")],
    ));
    assert_eq!(
        Pi.check(&agent),
        vec![command_value("docs", "headers", "Authorization")]
    );
}

#[test]
fn still_checks_a_server_it_turns_off_and_writes_it_without_env_or_headers() {
    let agent = AgentSpec {
        tools: vec![
            stdio(
                "github",
                "npx",
                &[],
                &[("GITHUB_HOST", "https://${GITHUB_HOST}")],
            ),
            docs(),
        ],
        ..bare(runs(&[], &[], &["github.*", "docs.*"]))
    };
    assert_eq!(
        Pi.check(&agent),
        vec![not_whole("github", "env", "GITHUB_HOST", "GITHUB_HOST")]
    );
    assert_eq!(
        server(&agent, "github"),
        r#"{"command":"npx","enabled":false}"#
    );
    assert_eq!(
        server(&agent, "docs"),
        r#"{"url":"https://mcp.example.com/mcp","enabled":false}"#
    );
}

#[test]
fn passes_a_leading_tilde_in_command_and_args_unchanged() {
    let agent = with(stdio("notes", "~/bin/notes-mcp", &["~/notes"], &[]));
    assert_eq!(Pi.check(&agent), vec![]);
    assert_eq!(
        server(&agent, "notes"),
        r#"{"command":"~/bin/notes-mcp","args":["~/notes"]}"#
    );
}

#[test]
fn writes_servers_in_tool_order_without_empty_fields_or_a_type() {
    let agent = AgentSpec {
        tools: vec![
            http("docs", "https://mcp.example.com/mcp", &[]),
            stdio("github", "github-mcp", &[], &[]),
        ],
        ..bare(runs(&["docs.*", "github.*"], &[], &[]))
    };
    assert_eq!(
        rendered(&agent, ".pi/mcp.json").unwrap().to_string(),
        r#"{"mcpServers":{"docs":{"url":"https://mcp.example.com/mcp"},"github":{"command":"github-mcp"}}}"#
    );
}

const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";

#[test]
fn never_names_a_variable_that_looks_like_a_secret_or_isn_t_a_variable_name_in_a_fix() {
    // An M1 variable name that looks like a secret, and one that isn't a variable name.
    let secret = "${AKIAIOSFODNN7EXAMPLE}";
    let agent = with(stdio(
        "github",
        "npx",
        &[&format!("--token={secret}"), "--cache=${cache}"],
        &[
            ("GITHUB_HOST", &format!("https://{secret}")),
            ("LOG_DIR", "/var/${log}"),
        ],
    ));
    let at = |field: &str, i: usize| {
        vec![
            PathSegment::from("tools"),
            "github".into(),
            field.into(),
            i.into(),
        ]
    };
    let literal = |i: usize| {
        Diagnostic::error(
            "pi/variable",
            format!("pi doesn't expand variables in tools.github.args[{i}]"),
        )
        .with_fix("pass it through env as a variable, since pi expands variables only there")
        .with_agent("reviewer")
        .with_path(at("args", i))
    };
    let not_whole = |key: &str, fix: &str| {
        Diagnostic::error(
            "pi/variable",
            format!("pi reads a variable in tools.github.env.{key} only as the whole value"),
        )
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(keys("github", "env", key))
    };
    let found = Pi.check(&agent);
    assert_eq!(
        found,
        vec![
            literal(0),
            literal(1),
            not_whole(
                "GITHUB_HOST",
                "make the whole value ${NAME} and set its value in your environment or .env"
            ),
            not_whole(
                "LOG_DIR",
                "make the whole value ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the ${"
            ),
        ]
    );
    let shown = format!("{found:?}");
    assert!(!shown.contains("AKIA") && !shown.contains("cache") && !shown.contains("log}"));
}

#[test]
fn leaves_an_env_key_or_header_name_that_looks_like_a_secret_out_of_every_row() {
    let agent = AgentSpec {
        tools: vec![
            stdio("github", "npx", &[], &[(TOKEN, "!echo ${HOME}")]),
            http(
                "docs",
                "https://mcp.example.com/mcp",
                &[(TOKEN, "Bearer ${DOCS_TOKEN}")],
            ),
        ],
        ..bare(runs(&["github.*", "docs.*"], &[], &[]))
    };
    let hidden = "(its name looks like it holds a secret, so it isn't shown)";
    let found = Pi.check(&agent);
    assert_eq!(
        found,
        vec![
            Diagnostic::error(
                "pi/variable",
                format!(
                    "pi reads a variable in an entry of tools.github.env only as the whole value {hidden}"
                ),
            )
            .with_fix("make the whole value ${HOME}")
            .with_agent("reviewer")
            .with_path(path(&["tools", "github", "env"])),
            Diagnostic::error(
                "pi/command-value",
                format!(
                    "pi would run an entry of tools.github.env as a command, since it starts with ! {hidden}"
                ),
            )
            .with_fix("remove the leading !")
            .with_agent("reviewer")
            .with_path(path(&["tools", "github", "env"])),
            Diagnostic::warning(
                "pi/experimental",
                format!(
                    "Escadre's pi support for a variable after Bearer in a header (an entry of tools.docs.headers) is experimental {hidden}"
                ),
            )
            .with_fix("check that the server accepts reviewer's calls after apply")
            .with_agent("reviewer")
            .with_path(path(&["tools", "docs", "headers"])),
        ]
    );
    assert!(!format!("{found:?}").contains("ghp_"));
}

fn dollar(key: &str, message: &str, fix: &str) -> Diagnostic {
    Diagnostic::error("pi/variable", message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(keys("github", "env", key))
}

#[test]
fn refuses_a_bare_dollar_pi_may_expand_in_env_and_headers() {
    let agent = with(stdio(
        "github",
        "npx",
        &[],
        &[
            ("CACHE_DIR", "$HOME"),
            ("PASSWORD", "pa$$word"),
            ("USER_ID", "$(id)"),
            ("AWS", "x$AKIAIOSFODNN7EXAMPLE"),
            ("KEY", "$SECRET_KEY"),
            // Lowercase after the `$` isn't an M1 variable name, so nothing after it is quoted.
            ("PASS", "pa$sword"),
        ],
    ));
    let other = "make the whole value ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $";
    let found = Pi.check(&agent);
    assert_eq!(
        found,
        vec![
            dollar(
                "CACHE_DIR",
                "pi may expand $HOME in tools.github.env.CACHE_DIR, and Escadre can't confirm how it reads a $ outside ${NAME}",
                "make the whole value ${HOME} if it's a variable, or remove the $",
            ),
            dollar(
                "PASSWORD",
                "pi may expand a $ in tools.github.env.PASSWORD",
                other
            ),
            dollar(
                "USER_ID",
                "pi may expand a $ in tools.github.env.USER_ID",
                other
            ),
            dollar(
                "AWS",
                "pi may expand a $ in tools.github.env.AWS (it looks like it holds a secret, so it isn't shown)",
                "make the whole value ${NAME} and set its value in your environment or .env",
            ),
            dollar(
                "KEY",
                "pi may expand $SECRET_KEY in tools.github.env.KEY, and Escadre can't confirm how it reads a $ outside ${NAME}",
                "make the whole value ${SECRET_KEY} if it's a variable, or remove the $",
            ),
            dollar("PASS", "pi may expand a $ in tools.github.env.PASS", other),
        ]
    );
    let shown = format!("{found:?}");
    assert!(!shown.contains("AKIA") && !shown.contains("word") && !shown.contains("id)"));
    assert!(!shown.contains("sword"), "{shown}");
    let header = with(http(
        "docs",
        "https://mcp.example.com/mcp",
        &[("X-Key", "$SECRET_KEY"), (TOKEN, "$HOME")],
    ));
    assert_eq!(
        Pi.check(&header),
        vec![
            Diagnostic::error(
                "pi/variable",
                "pi may expand $SECRET_KEY in tools.docs.headers.X-Key, and Escadre can't confirm how it reads a $ outside ${NAME}",
            )
            .with_fix("make the whole value ${SECRET_KEY} if it's a variable, or remove the $")
            .with_agent("reviewer")
            .with_path(keys("docs", "headers", "X-Key")),
            Diagnostic::error(
                "pi/variable",
                "pi may expand $HOME in an entry of tools.docs.headers, and Escadre can't confirm how it reads a $ outside ${NAME} (its name looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("make the whole value ${HOME} if it's a variable, or remove the $")
            .with_agent("reviewer")
            .with_path(path(&["tools", "docs", "headers"])),
        ]
    );
}

#[test]
fn refuses_a_value_pi_would_run_as_a_command_after_leading_whitespace() {
    let agent = with(stdio("github", "npx", &[], &[("GITHUB_TOKEN", " !id")]));
    assert_eq!(
        Pi.check(&agent),
        vec![command_value("github", "env", "GITHUB_TOKEN")]
    );
}
