//! Each tool as an `[mcp_servers.<tool>]` table (M8 spec §9.3, §9.5): variables stay as written in
//! every field, a server its deny turns off loses `env` and `headers`, and a literal `{{` is an
//! error in any tool value.

mod common;

use escadre_grok_build::GrokBuild;
use escadre_provider::{Diagnostic, PathSegment, Provider};

use common::*;

/// A `grok-build/substitution` error at `tools.<path>`.
fn substitution(template: &str, path: Vec<PathSegment>) -> Diagnostic {
    let dotted = path
        .iter()
        .map(|segment| match segment {
            PathSegment::Key(key) => format!(".{key}"),
            PathSegment::Index(i) => format!("[{i}]"),
        })
        .collect::<String>();
    let mut full: Vec<PathSegment> = vec!["tools".into()];
    full.extend(path);
    Diagnostic::error(
        "grok-build/substitution",
        format!("grok-build would fill {template} in tools{dotted}"),
    )
    .with_fix("remove the braces")
    .with_agent("reviewer")
    .with_path(full)
}

#[test]
fn keeps_variables_as_written_in_every_field() {
    let agent = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![
            stdio(
                "api",
                "${API_BIN}",
                &["--token", "${API_TOKEN}", "--org=${ORG}"],
                &[("API_KEY", "${API_KEY}"), ("REGION", "eu-${REGION}")],
            ),
            http(
                "docs",
                "https://${DOCS_HOST}/mcp",
                &[
                    ("Authorization", "Bearer ${DOCS_TOKEN}"),
                    ("X-Team", "${TEAM}"),
                ],
            ),
        ],
    );
    assert_eq!(GrokBuild.check(&agent), vec![]);
    assert_eq!(
        config(&agent).unwrap(),
        format!(
            "{HEADER}[mcp_servers.api]\ncommand = \"${{API_BIN}}\"\nargs = [\"--token\", \"${{API_TOKEN}}\", \"--org=${{ORG}}\"]\nenv = {{ API_KEY = \"${{API_KEY}}\", REGION = \"eu-${{REGION}}\" }}\n\n[mcp_servers.docs]\nurl = \"https://${{DOCS_HOST}}/mcp\"\nheaders = {{ Authorization = \"Bearer ${{DOCS_TOKEN}}\", X-Team = \"${{TEAM}}\" }}\n"
        )
    );
}

#[test]
fn writes_servers_in_agent_order_with_only_their_non_empty_keys() {
    let agent = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![
            http("docs", "https://mcp.example.com/mcp", &[]),
            stdio("lint", "lint-server", &[], &[]),
            github(),
        ],
    );
    assert_eq!(
        config(&agent).unwrap(),
        format!(
            "{HEADER}[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp\"\n\n[mcp_servers.lint]\ncommand = \"lint-server\"\n\n[mcp_servers.github]\ncommand = \"npx\"\nargs = [\"-y\", \"@modelcontextprotocol/server-github\"]\nenv = {{ GITHUB_PERSONAL_ACCESS_TOKEN = \"${{GITHUB_TOKEN}}\" }}\n"
        )
    );
}

#[test]
fn writes_a_server_its_deny_turns_off_without_env_or_headers() {
    let agent = with_tools(
        agent(&["web.search"], &[], &["github.*", "docs.*"]),
        vec![github(), docs()],
    );
    assert_eq!(GrokBuild.check(&agent), vec![]);
    assert_eq!(
        config(&agent).unwrap(),
        format!(
            "{HEADER}[permission]\ndeny = [\"MCPTool(github__*)\", \"MCPTool(docs__*)\"]\n\n[mcp_servers.github]\ncommand = \"npx\"\nargs = [\"-y\", \"@modelcontextprotocol/server-github\"]\nenabled = false\n\n[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp\"\nenabled = false\n"
        )
    );
}

#[test]
fn rejects_a_literal_double_brace_in_every_tool_value() {
    let agent = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![
            stdio(
                "api",
                "{{bin}}",
                &["--session", "{{session_id}}"],
                &[("SESSION", "s-{{session_id}}")],
            ),
            http(
                "docs",
                "https://mcp.example.com/{{path}}",
                &[("X-Session", "{{session_id}}")],
            ),
        ],
    );
    assert_eq!(
        GrokBuild.check(&agent),
        vec![
            substitution("{{bin}}", vec!["api".into(), "command".into()]),
            substitution(
                "{{session_id}}",
                vec!["api".into(), "args".into(), 1.into()]
            ),
            substitution(
                "{{session_id}}",
                vec!["api".into(), "env".into(), "SESSION".into()]
            ),
            substitution("{{path}}", vec!["docs".into(), "url".into()]),
            substitution(
                "{{session_id}}",
                vec!["docs".into(), "headers".into(), "X-Session".into()]
            ),
        ]
    );
    assert_eq!(
        GrokBuild.check(&agent)[4].message,
        "grok-build would fill {{session_id}} in tools.docs.headers.X-Session"
    );
}

#[test]
fn names_the_first_template_of_a_value() {
    let agent = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![http(
            "docs",
            "https://mcp.example.com/mcp",
            &[
                ("X-Pair", "{{a}} and {{b}}"),
                ("X-Open", "Bearer {{token"),
                ("X-Plain", "{x} ${TEAM} }}"),
            ],
        )],
    );
    assert_eq!(
        GrokBuild.check(&agent),
        vec![
            substitution(
                "{{a}}",
                vec!["docs".into(), "headers".into(), "X-Pair".into()]
            ),
            substitution(
                "{{token",
                vec!["docs".into(), "headers".into(), "X-Open".into()]
            ),
        ]
    );
}

#[test]
fn still_checks_a_server_its_deny_turns_off() {
    let agent = with_tools(
        agent(&["web.search"], &[], &["docs.*"]),
        vec![http(
            "docs",
            "https://mcp.example.com/mcp",
            &[("X-Session", "{{session_id}}")],
        )],
    );
    assert_eq!(
        GrokBuild.check(&agent),
        vec![substitution(
            "{{session_id}}",
            vec!["docs".into(), "headers".into(), "X-Session".into()]
        )]
    );
}

#[test]
fn reports_tool_values_after_rights() {
    let agent = with_tools(
        agent(&[], &[], &[]),
        vec![http("docs", "https://mcp.example.com/{{path}}", &[])],
    );
    let codes: Vec<String> = GrokBuild
        .check(&agent)
        .into_iter()
        .map(|d| d.code)
        .collect();
    assert_eq!(codes, ["grok-build/unlisted", "grok-build/substitution"]);
}

/// A `grok-build/variable` error at `tools.<path>`.
fn variable(message: &str, fix: &str, path: &[&str]) -> Diagnostic {
    let mut full: Vec<PathSegment> = vec!["tools".into()];
    full.extend(path.iter().map(|key| match key.parse::<usize>() {
        Ok(i) => PathSegment::Index(i),
        Err(_) => PathSegment::from(*key),
    }));
    Diagnostic::error("grok-build/variable", message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(full)
}

const NAMED_FIX: &str = "write ${HOME} if it's a variable, or remove the $";
const HIDDEN_FIX: &str = "write ${NAME} and export that variable where you run grok";
const OTHER_FIX: &str = "write ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $";

#[test]
fn refuses_a_dollar_outside_a_closed_variable_in_every_tool_value() {
    let agent = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![
            stdio(
                "api",
                "$HOME/bin/api",
                &["--ok=${API_TOKEN}", "--price=$5"],
                &[("CACHE_DIR", "$HOME/cache"), ("PASSWORD", "pa$sword")],
            ),
            http(
                "docs",
                "https://mcp.example.com/$HOME",
                &[
                    ("Authorization", "Bearer ${DOCS_TOKEN}"),
                    ("X-Key", "x$ghp_abcdefghijklmnopqrstuvwxyz0123456789"),
                    ("X-Open", "${DOCS_TOKEN"),
                ],
            ),
        ],
    );
    assert_eq!(
        GrokBuild.check(&agent),
        vec![
            variable(
                "grok-build may expand $HOME in tools.api.command, and Escadre can't confirm how it reads a $ outside ${NAME}",
                NAMED_FIX,
                &["api", "command"],
            ),
            variable(
                "grok-build may expand a $ in tools.api.args[1]",
                OTHER_FIX,
                &["api", "args", "1"],
            ),
            variable(
                "grok-build may expand $HOME in tools.api.env.CACHE_DIR, and Escadre can't confirm how it reads a $ outside ${NAME}",
                NAMED_FIX,
                &["api", "env", "CACHE_DIR"],
            ),
            variable(
                "grok-build may expand a $ in tools.api.env.PASSWORD",
                OTHER_FIX,
                &["api", "env", "PASSWORD"],
            ),
            variable(
                "grok-build may expand $HOME in tools.docs.url, and Escadre can't confirm how it reads a $ outside ${NAME}",
                NAMED_FIX,
                &["docs", "url"],
            ),
            variable(
                "grok-build may expand a $ in tools.docs.headers.X-Key (it looks like it holds a secret, so it isn't shown)",
                HIDDEN_FIX,
                &["docs", "headers", "X-Key"],
            ),
            variable(
                "grok-build may expand a $ in tools.docs.headers.X-Open",
                OTHER_FIX,
                &["docs", "headers", "X-Open"],
            ),
        ]
    );
    let text = format!("{:?}", GrokBuild.check(&agent));
    assert!(!text.contains("sword") && !text.contains("ghp_"), "{text}");
}

#[test]
fn names_only_the_field_for_any_other_dollar() {
    for value in ["pa$$word", "$(id)", "$", "a$b", "${A}$", "$ {A}", "$${A}"] {
        let agent = with_tools(
            agent(&["web.search"], &[], &[]),
            vec![stdio("api", "api", &[], &[("PASSWORD", value)])],
        );
        assert_eq!(
            GrokBuild.check(&agent),
            vec![variable(
                "grok-build may expand a $ in tools.api.env.PASSWORD",
                OTHER_FIX,
                &["api", "env", "PASSWORD"],
            )],
            "{value}"
        );
    }
}

#[test]
fn keeps_closed_variables_without_a_row() {
    for value in [
        "${HOME}",
        "${HOME}/x",
        "${A}${B}",
        "Bearer ${X}",
        "{x} ${A} }}",
    ] {
        let agent = with_tools(
            agent(&["web.search"], &[], &[]),
            vec![http("docs", "https://mcp.example.com/mcp", &[("X", value)])],
        );
        assert_eq!(GrokBuild.check(&agent), vec![], "{value}");
    }
}

#[test]
fn hides_an_env_key_or_header_that_looks_like_a_secret() {
    let key = "X-ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let agent = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![http(
            "docs",
            "https://mcp.example.com/mcp",
            &[(key, "$HOME {{session_id}}")],
        )],
    );
    let at = |message: &str, code: &str, fix: &str| {
        Diagnostic::error(code, message)
            .with_fix(fix)
            .with_agent("reviewer")
            .with_path(vec!["tools".into(), "docs".into(), "headers".into()])
    };
    assert_eq!(
        GrokBuild.check(&agent),
        vec![
            at(
                "grok-build would fill {{session_id}} in an entry of tools.docs.headers (its name looks like it holds a secret, so it isn't shown)",
                "grok-build/substitution",
                "remove the braces",
            ),
            at(
                "grok-build may expand $HOME in an entry of tools.docs.headers, and Escadre can't confirm how it reads a $ outside ${NAME} (its name looks like it holds a secret, so it isn't shown)",
                "grok-build/variable",
                NAMED_FIX,
            ),
        ]
    );
}

#[test]
fn never_quotes_a_template_that_looks_like_a_secret() {
    let agent = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![http(
            "docs",
            "https://mcp.example.com/mcp",
            &[(
                "X-Session",
                "{{x-ghp_abcdefghijklmnopqrstuvwxyz0123456789}}",
            )],
        )],
    );
    let found = GrokBuild.check(&agent);
    assert_eq!(
        found,
        vec![
            Diagnostic::error(
                "grok-build/substitution",
                "grok-build would fill a template in tools.docs.headers.X-Session (it looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("remove the braces")
            .with_agent("reviewer")
            .with_path(vec![
                "tools".into(),
                "docs".into(),
                "headers".into(),
                "X-Session".into()
            ])
        ]
    );
}

#[test]
fn escapes_every_key_and_value_it_writes() {
    let agent = with_tools(
        agent(&["web.search"], &[], &[]),
        vec![
            stdio(
                "api",
                "a\"b\\c",
                &["x\"\nenabled = true\n# y", "tab\there"],
                &[("A B", "1 # 2"), ("a.b", "]"), ("k\"=", "v")],
            ),
            http(
                "docs",
                "https://mcp.example.com/mcp#x",
                &[("X Team", "a\nb"), ("", "empty")],
            ),
        ],
    );
    assert_eq!(
        config(&agent).unwrap(),
        format!(
            "{HEADER}[mcp_servers.api]\ncommand = \"a\\\"b\\\\c\"\nargs = [\"x\\\"\\nenabled = true\\n# y\", \"tab\\there\"]\nenv = {{ \"A B\" = \"1 # 2\", \"a.b\" = \"]\", \"k\\\"=\" = \"v\" }}\n\n[mcp_servers.docs]\nurl = \"https://mcp.example.com/mcp#x\"\nheaders = {{ \"X Team\" = \"a\\nb\", \"\" = \"empty\" }}\n"
        )
    );
}
