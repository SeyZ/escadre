//! Tools and variables on `gemini-cli` (M8 spec §4.5, §4.7, §2.4): `${NAME}` stays as written in
//! `env`, where Gemini CLI expands it, and is an error in every other field, as is a literal `$`
//! Gemini CLI would expand.

mod common;

use common::*;
use escadre_gemini_cli::GeminiCli;
use escadre_provider::{AgentSpec, Diagnostic, PathSegment, Provider, ToolSpec};

fn with_tools(tools: Vec<ToolSpec>) -> AgentSpec {
    AgentSpec {
        tools,
        ..reviewer()
    }
}

fn at(segments: &[&str]) -> Vec<PathSegment> {
    segments.iter().map(|s| PathSegment::from(*s)).collect()
}

fn variable(dotted: &str, fix: &str, path: Vec<PathSegment>) -> Diagnostic {
    Diagnostic::error(
        "gemini-cli/variable",
        format!("gemini-cli expands variables only in env, not in {dotted}"),
    )
    .with_fix(fix)
    .with_agent("reviewer")
    .with_path(path)
}

const REMOVE: &str = "remove the variable, since gemini-cli can't read it from your environment";

fn dollar(shown: &str, dotted: &str, name: &str, path: Vec<PathSegment>) -> Diagnostic {
    Diagnostic::error(
        "gemini-cli/dollar",
        format!("gemini-cli would expand {shown} in {dotted}"),
    )
    .with_fix(format!(
        "write it as ${{{name}}} if it's a variable, or remove the $"
    ))
    .with_agent("reviewer")
    .with_path(path)
}

/// `gemini-cli/dollar` for text after a `$` that isn't an M1 variable name (DECISIONS 97).
fn not_a_name(dotted: &str, path: Vec<PathSegment>) -> Diagnostic {
    Diagnostic::error(
        "gemini-cli/dollar",
        format!("gemini-cli would expand a $ in {dotted}"),
    )
    .with_fix(
        "use ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $",
    )
    .with_agent("reviewer")
    .with_path(path)
}

#[test]
fn keeps_variables_in_env_values_as_written() {
    let agent = with_tools(vec![stdio(
        "github",
        "npx",
        &[],
        &[
            ("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}"),
            ("GITHUB_API_URL", "https://${GITHUB_HOST}/api/v3"),
            ("TOKENS", "${GITHUB_TOKEN}:${_BACKUP_TOKEN}"),
        ],
    )]);
    assert_eq!(
        GeminiCli.check(&agent),
        [unverified("shell, web.fetch, web.search, github.*")]
    );
    assert_eq!(
        GeminiCli.render(&agent, &host()).unwrap()[1].content,
        r#"{
  "general": {
    "defaultApprovalMode": "default"
  },
  "mcpServers": {
    "github": {
      "command": "npx",
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}",
        "GITHUB_API_URL": "https://${GITHUB_HOST}/api/v3",
        "TOKENS": "${GITHUB_TOKEN}:${_BACKUP_TOKEN}"
      }
    }
  }
}
"#
    );
}

#[test]
fn rejects_a_variable_in_command_or_args_and_passes_it_through_env() {
    let agent = with_tools(vec![stdio(
        "github",
        "${NODE_HOME}/bin/npx",
        &["-y", "--token=${GITHUB_TOKEN}"],
        &[],
    )]);
    assert_eq!(
        GeminiCli.check(&agent),
        [
            unverified("shell, web.fetch, web.search, github.*"),
            variable(
                "tools.github.command",
                "pass it through env as NODE_HOME: ${NODE_HOME}",
                at(&["tools", "github", "command"]),
            ),
            variable(
                "tools.github.args[1]",
                "pass it through env as GITHUB_TOKEN: ${GITHUB_TOKEN}",
                vec!["tools".into(), "github".into(), "args".into(), 1.into()],
            ),
        ]
    );
}

#[test]
fn rejects_a_variable_in_url_or_headers_and_says_to_remove_it() {
    let agent = with_tools(vec![
        github(),
        docs(),
        http(
            "search",
            "https://${SEARCH_HOST}/mcp",
            &[("X-Team", "reviewers")],
        ),
    ]);
    assert_eq!(
        GeminiCli.check(&agent),
        [
            unverified("shell, web.fetch, web.search, github.*, docs.*, search.*"),
            variable(
                "tools.docs.headers.Authorization",
                REMOVE,
                at(&["tools", "docs", "headers", "Authorization"]),
            ),
            variable("tools.search.url", REMOVE, at(&["tools", "search", "url"])),
        ]
    );
}

#[test]
fn rejects_an_unclosed_variable_outside_env_with_the_fix_that_removes_it() {
    let agent = with_tools(vec![stdio(
        "github",
        "npx",
        &["--token=${GITHUB_TOKEN"],
        &[],
    )]);
    assert_eq!(
        GeminiCli.check(&agent),
        [
            unverified("shell, web.fetch, web.search, github.*"),
            variable(
                "tools.github.args[0]",
                REMOVE,
                vec!["tools".into(), "github".into(), "args".into(), 0.into()],
            ),
        ]
    );
}

#[test]
fn rejects_a_literal_dollar_in_env_that_gemini_cli_would_expand() {
    let agent = with_tools(vec![stdio(
        "github",
        "npx",
        &[],
        &[
            ("CACHE_DIR", "$HOME/.cache"),
            ("PREFIX", "gh_$_tmp"),
            ("LOWER", "${GITHUB_TOKEN}-$token"),
            ("UNCLOSED", "${GITHUB_TOKEN"),
        ],
    )]);
    assert_eq!(
        GeminiCli.check(&agent),
        [
            unverified("shell, web.fetch, web.search, github.*"),
            dollar(
                "$HOME",
                "tools.github.env.CACHE_DIR",
                "HOME",
                at(&["tools", "github", "env", "CACHE_DIR"]),
            ),
            not_a_name(
                "tools.github.env.PREFIX",
                at(&["tools", "github", "env", "PREFIX"])
            ),
            not_a_name(
                "tools.github.env.LOWER",
                at(&["tools", "github", "env", "LOWER"])
            ),
            dollar(
                "${GITHUB_TOKEN",
                "tools.github.env.UNCLOSED",
                "GITHUB_TOKEN",
                at(&["tools", "github", "env", "UNCLOSED"]),
            ),
        ]
    );
}

#[test]
fn accepts_a_dollar_gemini_cli_leaves_alone_in_env() {
    let agent = with_tools(vec![stdio(
        "github",
        "npx",
        &["costs $5"],
        &[("PRICE", "$5 a month"), ("SIGN", "a$"), ("SPACE", "$ -$-x")],
    )]);
    assert_eq!(
        GeminiCli.check(&agent),
        [unverified("shell, web.fetch, web.search, github.*")]
    );
}

#[test]
fn checks_only_env_for_a_literal_dollar() {
    let agent = with_tools(vec![
        stdio("github", "$HOME/bin/gh-mcp", &["$HOME"], &[]),
        http(
            "docs",
            "https://mcp.example.com/$tenant",
            &[("X-Cost", "$PER_CALL")],
        ),
    ]);
    assert_eq!(
        GeminiCli.check(&agent),
        [unverified("shell, web.fetch, web.search, github.*, docs.*")]
    );
}

#[test]
fn still_checks_the_tools_of_a_denied_server() {
    let agent = AgentSpec {
        tools: vec![github(), docs()],
        ..with_rights(reviewer(), &[], &[], &[mcp("docs", "*")])
    };
    assert_eq!(
        GeminiCli.check(&agent),
        [
            unverified("shell, web.fetch, web.search, github.*"),
            variable(
                "tools.docs.headers.Authorization",
                REMOVE,
                at(&["tools", "docs", "headers", "Authorization"]),
            ),
        ]
    );
    let settings = &GeminiCli.render(&agent, &host()).unwrap()[1].content;
    assert!(settings.contains("\"github\"") && !settings.contains("docs"));
}

#[test]
fn names_only_the_field_of_a_literal_dollar_that_looks_like_a_secret() {
    // DECISIONS 61, R16: a pasted token after a `$` is never echoed.
    const TOKEN: &str = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let agent = with_tools(vec![stdio(
        "github",
        "npx",
        &[],
        &[
            ("GITHUB_PERSONAL_ACCESS_TOKEN", &format!("${TOKEN}")),
            ("BACKUP", &format!("${{{TOKEN}")),
            // An all-uppercase key id is also a valid variable name: the secret check must come
            // first, so it is never quoted.
            ("AWS", "$AKIAIOSFODNN7EXAMPLE"),
            ("AWS_OPEN", "${AKIAIOSFODNN7EXAMPLE"),
        ],
    )]);
    let hidden = |key: &str| {
        Diagnostic::error(
            "gemini-cli/dollar",
            format!(
                "gemini-cli would expand a $ in tools.github.env.{key} (it looks like it holds a secret, so it isn't shown)"
            ),
        )
        .with_fix("use ${NAME} here and set its value in your environment or .env")
        .with_agent("reviewer")
        .with_path(at(&["tools", "github", "env", key]))
    };
    let found = GeminiCli.check(&agent);
    assert_eq!(
        found,
        [
            unverified("shell, web.fetch, web.search, github.*"),
            hidden("GITHUB_PERSONAL_ACCESS_TOKEN"),
            hidden("BACKUP"),
            hidden("AWS"),
            hidden("AWS_OPEN"),
        ]
    );
    let shown = format!("{found:?}");
    assert!(!shown.contains("abcdefghijklmnop"), "{shown}");
    assert!(!shown.contains("AKIA"), "{shown}");
}

#[test]
fn never_quotes_a_password_holding_a_dollar() {
    // DECISIONS 97: mixed case after a `$` isn't a variable name, and the secret check can't
    // tell it from a password, so the row names the field only.
    let agent = with_tools(vec![stdio(
        "github",
        "npx",
        &[],
        &[("DB_PASSWORD", "p$Wd9xKq2LmZ7vB4")],
    )]);
    let found = GeminiCli.check(&agent);
    assert_eq!(
        found,
        [
            unverified("shell, web.fetch, web.search, github.*"),
            not_a_name(
                "tools.github.env.DB_PASSWORD",
                at(&["tools", "github", "env", "DB_PASSWORD"])
            ),
        ]
    );
    for d in &found {
        let text = format!("{} {}", d.message, d.fix.as_deref().unwrap_or_default());
        assert!(!text.contains("Wd9xKq"), "{text}");
    }
}

#[test]
fn never_names_a_variable_that_looks_like_a_secret_outside_env() {
    let agent = with_tools(vec![stdio(
        "github",
        "npx",
        &["${AKIAIOSFODNN7EXAMPLE}"],
        &[],
    )]);
    let found = GeminiCli.check(&agent);
    assert_eq!(
        found,
        [
            unverified("shell, web.fetch, web.search, github.*"),
            variable(
                "tools.github.args[0]",
                "pass it through env as a variable, since gemini-cli expands variables only there",
                vec!["tools".into(), "github".into(), "args".into(), 0.into()],
            ),
        ]
    );
    assert!(!format!("{found:?}").contains("AKIA"));
}
