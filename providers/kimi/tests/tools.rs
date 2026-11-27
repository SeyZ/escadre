//! Tools (M8 spec §8.5): the servers of `.kimi-code/mcp.json`, the values Escadre writes into
//! them, and `kimi/variable` wherever a value would go on a command line or into a URL.

mod common;

use common::*;
use escadre_kimi::Kimi;
use escadre_provider::{AgentSpec, Diagnostic, PathSegment, Provider, Secret, ToolSpec};

/// `.kimi-code/mcp.json` of `agent`, parsed.
fn mcp_json(agent: &AgentSpec) -> serde_json::Value {
    serde_json::from_str(&content(agent, ".kimi-code/mcp.json").unwrap()).unwrap()
}

fn with_vars(agent: AgentSpec, vars: &[(&str, &str)]) -> AgentSpec {
    AgentSpec {
        vars: vars
            .iter()
            .map(|(k, v)| (k.to_string(), Secret::new(v.to_string())))
            .collect(),
        ..agent
    }
}

#[test]
fn writes_command_args_and_env_or_url_and_headers_and_no_transport() {
    let bare = ToolSpec::Http {
        name: "wiki".into(),
        url: "https://wiki.example.com/mcp".into(),
        headers: map(&[]),
    };
    let agent = with_tools(
        vec![stdio("jira"), github(), bare, docs()],
        &["jira.*", "github.*", "wiki.*", "docs.*"],
        &[],
        &[],
    );
    assert_eq!(
        content(&agent, ".kimi-code/mcp.json").unwrap(),
        r#"{
  "mcpServers": {
    "jira": {
      "command": "cmd"
    },
    "github": {
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}"
      }
    },
    "wiki": {
      "url": "https://wiki.example.com/mcp"
    },
    "docs": {
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${DOCS_TOKEN}"
      }
    }
  }
}
"#
    );
}

/// A stdio and an http tool with variables in every field Escadre writes values into: whole
/// values, values inside text, two in one value, one used twice.
fn variables() -> Vec<ToolSpec> {
    vec![
        ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec!["-y".into()],
            env: map(&[
                ("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}"),
                ("GITHUB_API", "https://${GITHUB_HOST}/api/${GITHUB_VERSION}"),
                ("AGAIN", "${GITHUB_TOKEN}"),
            ]),
        },
        ToolSpec::Http {
            name: "docs".into(),
            url: "https://mcp.example.com/mcp".into(),
            headers: map(&[
                ("Authorization", "Bearer ${DOCS_TOKEN}"),
                ("X-Key", "${DOCS_KEY}"),
                ("X-Host", "${GITHUB_HOST}"),
            ]),
        },
    ]
}

#[test]
fn materializes_env_and_headers_variables_in_agent_and_field_order_once_each() {
    let agent = with_tools(variables(), &["github.*", "docs.*"], &[], &[]);
    assert_eq!(
        Kimi.materializes(&agent),
        [
            "GITHUB_TOKEN",
            "GITHUB_HOST",
            "GITHUB_VERSION",
            "DOCS_TOKEN",
            "DOCS_KEY"
        ]
    );
    assert_eq!(Kimi.check(&agent), vec![reviewer_started()]);
}

#[test]
fn writes_the_values_verbatim_where_the_variables_were() {
    let agent = with_vars(
        with_tools(variables(), &["github.*", "docs.*"], &[], &[]),
        &[
            ("GITHUB_TOKEN", "ghp_example123"),
            ("GITHUB_HOST", "github.example.com"),
            ("GITHUB_VERSION", "v3"),
            ("DOCS_TOKEN", "docs-example-456"),
            ("DOCS_KEY", "key-789"),
        ],
    );
    let json = mcp_json(&agent);
    let github = &json["mcpServers"]["github"]["env"];
    assert_eq!(github["GITHUB_PERSONAL_ACCESS_TOKEN"], "ghp_example123");
    assert_eq!(github["GITHUB_API"], "https://github.example.com/api/v3");
    assert_eq!(github["AGAIN"], "ghp_example123");
    let docs = &json["mcpServers"]["docs"]["headers"];
    assert_eq!(docs["Authorization"], "Bearer docs-example-456");
    assert_eq!(docs["X-Key"], "key-789");
    assert_eq!(docs["X-Host"], "github.example.com");
}

#[test]
fn keeps_a_variable_without_a_value_as_written() {
    let agent = with_vars(
        with_tools(variables(), &["github.*"], &[], &[]),
        &[("GITHUB_TOKEN", "ghp_example123")],
    );
    let env = &mcp_json(&agent)["mcpServers"]["github"]["env"];
    assert_eq!(
        env["GITHUB_API"],
        "https://${GITHUB_HOST}/api/${GITHUB_VERSION}"
    );
}

#[test]
fn materializes_nothing_for_a_server_it_leaves_out() {
    for (allow, deny) in [(&[][..], &["github.*"][..]), (&[], &[])] {
        let agent = with_tools(vec![github(), docs()], allow, &[], deny);
        assert!(Kimi.materializes(&agent).is_empty(), "{allow:?} {deny:?}");
    }
    // A tool allowed on its own writes its server, and so its variables.
    let agent = with_tools(vec![github(), docs()], &["docs.search"], &[], &["github.*"]);
    assert_eq!(Kimi.materializes(&agent), ["DOCS_TOKEN"]);
    assert_eq!(servers(&agent), strings(&["docs"]));
}

fn variable(message: &str, fix: &str, path: &[PathSegment]) -> Diagnostic {
    Diagnostic::error("kimi/variable", message)
        .with_fix(fix)
        .with_agent("reviewer")
        .with_path(path.to_vec())
}

#[test]
fn refuses_a_variable_on_the_command_line() {
    let tool = ToolSpec::Stdio {
        name: "github".into(),
        command: "${GITHUB_BIN}".into(),
        args: vec!["-y".into(), "--token=${GITHUB_TOKEN}".into()],
        env: map(&[("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}")]),
    };
    let agent = with_tools(vec![tool], &["github.*"], &[], &[]);
    assert_eq!(
        Kimi.check(&agent),
        vec![
            reviewer_started(),
            variable(
                "kimi would put ${GITHUB_BIN} on the command line of tools.github (command)",
                "pass it through env instead, for example GITHUB_BIN: ${GITHUB_BIN}",
                &["tools".into(), "github".into(), "command".into()],
            ),
            variable(
                "kimi would put ${GITHUB_TOKEN} on the command line of tools.github (args[1])",
                "pass it through env instead, for example GITHUB_TOKEN: ${GITHUB_TOKEN}",
                &["tools".into(), "github".into(), "args".into(), 1.into()],
            ),
        ]
    );
    // Only `env` values are written in.
    assert_eq!(Kimi.materializes(&agent), ["GITHUB_TOKEN"]);
}

#[test]
fn refuses_a_variable_in_the_url() {
    let tool = ToolSpec::Http {
        name: "docs".into(),
        url: "https://mcp.example.com/${DOCS_TOKEN}/mcp".into(),
        headers: map(&[]),
    };
    let agent = with_tools(vec![tool], &["docs.*"], &[], &[]);
    assert_eq!(
        Kimi.check(&agent),
        vec![
            reviewer_started(),
            variable(
                "kimi would put ${DOCS_TOKEN} in the URL of tools.docs",
                "move it to a header",
                &["tools".into(), "docs".into(), "url".into()],
            ),
        ]
    );
    assert!(Kimi.materializes(&agent).is_empty());
}

#[test]
fn checks_the_variables_of_a_server_it_leaves_out() {
    let tool = ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec!["${GITHUB_TOKEN}".into()],
        env: map(&[]),
    };
    let agent = with_tools(vec![tool], &[], &[], &["github.*"]);
    assert_eq!(
        Kimi.check(&agent),
        vec![
            reviewer_started(),
            variable(
                "kimi would put ${GITHUB_TOKEN} on the command line of tools.github (args[0])",
                "pass it through env instead, for example GITHUB_TOKEN: ${GITHUB_TOKEN}",
                &["tools".into(), "github".into(), "args".into(), 0.into()],
            ),
        ]
    );
}

#[test]
fn names_the_first_variable_of_each_value_in_tools_order() {
    let tools = vec![
        ToolSpec::Http {
            name: "docs".into(),
            url: "https://${A_HOST}/${A_PATH}".into(),
            headers: map(&[]),
        },
        ToolSpec::Stdio {
            name: "github".into(),
            command: "npx".into(),
            args: vec!["${B_ONE}${B_TWO}".into()],
            env: map(&[]),
        },
    ];
    let agent = with_tools(tools, &[], &[], &[]);
    let messages: Vec<String> = Kimi
        .check(&agent)
        .into_iter()
        .skip(1)
        .map(|d| d.message)
        .collect();
    assert_eq!(
        messages,
        [
            "kimi would put ${A_HOST} in the URL of tools.docs",
            "kimi would put ${B_ONE} on the command line of tools.github (args[0])"
        ]
    );
}

#[test]
fn never_quotes_a_variable_whose_name_looks_like_a_secret() {
    // A whole key, and one after a separator (DECISIONS 107).
    for key in ["AKIAIOSFODNN7EXAMPLE", "X_AKIAIOSFODNN7EXAMPLE"] {
        let tools = vec![
            ToolSpec::Stdio {
                name: "github".into(),
                command: "npx".into(),
                args: vec![format!("--token=${{{key}}}")],
                env: map(&[]),
            },
            ToolSpec::Http {
                name: "docs".into(),
                url: format!("https://mcp.example.com/${{{key}}}/mcp"),
                headers: map(&[]),
            },
        ];
        let agent = with_tools(tools, &["github.*", "docs.*"], &[], &[]);
        let found = Kimi.check(&agent);
        assert_eq!(
            found,
            vec![
                reviewer_started(),
                variable(
                    "kimi would put a variable on the command line of tools.github (args[0]) (it looks like it holds a secret, so it isn't shown)",
                    "pass it through env instead, where Escadre writes its value in",
                    &["tools".into(), "github".into(), "args".into(), 0.into()],
                ),
                variable(
                    "kimi would put a variable in the URL of tools.docs (it looks like it holds a secret, so it isn't shown)",
                    "move it to a header",
                    &["tools".into(), "docs".into(), "url".into()],
                ),
            ],
            "{key}"
        );
        for d in &found {
            assert!(!format!("{d:?}").contains("AKIA"), "{d:?}");
        }
    }
}

const U4A_FIX_HOME: &str =
    "write ${HOME} if it's a variable, so Escadre writes its value in, or remove the $";
const U4B_FIX: &str = "write ${NAME} and set its value in your environment or .env";
const U4C_FIX: &str = "write ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $";
const NAME_HIDDEN: &str = " (its name looks like it holds a secret, so it isn't shown)";

/// `tools.github.env.<key>` holding `value`, written, with `$` rows only.
fn dollar_rows(key: &str, value: &str) -> Vec<Diagnostic> {
    let tool = ToolSpec::Stdio {
        name: "github".into(),
        command: "npx".into(),
        args: vec![],
        env: map(&[(key, value)]),
    };
    Kimi.check(&with_tools(vec![tool], &["github.*"], &[], &[]))
        .into_iter()
        .skip(1)
        .collect()
}

fn env_at(key: &str) -> Vec<PathSegment> {
    vec!["tools".into(), "github".into(), "env".into(), key.into()]
}

#[test]
fn refuses_a_dollar_kimi_may_expand_with_an_m1_name_after_it() {
    assert_eq!(
        dollar_rows("CACHE_DIR", "$HOME/cache"),
        vec![variable(
            "kimi may expand $HOME in tools.github.env.CACHE_DIR, and Escadre can't confirm how it reads a $ outside ${NAME}",
            U4A_FIX_HOME,
            &env_at("CACHE_DIR"),
        )]
    );
    assert_eq!(
        dollar_rows("X_KEY", "$DOCS_KEY"),
        vec![variable(
            "kimi may expand $DOCS_KEY in tools.github.env.X_KEY, and Escadre can't confirm how it reads a $ outside ${NAME}",
            "write ${DOCS_KEY} if it's a variable, so Escadre writes its value in, or remove the $",
            &env_at("X_KEY"),
        )]
    );
    // After a closed `${...}`, a later `$` still counts.
    assert_eq!(
        dollar_rows("CACHE_DIR", "${GITHUB_TOKEN}:$HOME")[0].message,
        "kimi may expand $HOME in tools.github.env.CACHE_DIR, and Escadre can't confirm how it reads a $ outside ${NAME}"
    );
}

#[test]
fn names_only_the_field_for_any_other_dollar() {
    for value in [
        "pa$$word",
        "$(id)",
        "$",
        "a$b",
        "pa$sword",
        "${GITHUB_TOKEN",
    ] {
        let found = dollar_rows("PASSWORD", value);
        assert_eq!(
            found,
            vec![variable(
                "kimi may expand a $ in tools.github.env.PASSWORD",
                U4C_FIX,
                &env_at("PASSWORD"),
            )],
            "{value}"
        );
        assert!(!format!("{found:?}").contains("sword"), "{value}");
    }
}

#[test]
fn hides_the_text_after_a_dollar_that_looks_like_a_secret() {
    for value in [
        "x$ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        "$AKIAIOSFODNN7EXAMPLE",
        "$X_AKIAIOSFODNN7EXAMPLE",
    ] {
        let found = dollar_rows("CACHE_DIR", value);
        assert_eq!(
            found,
            vec![variable(
                "kimi may expand a $ in tools.github.env.CACHE_DIR (it looks like it holds a secret, so it isn't shown)",
                U4B_FIX,
                &env_at("CACHE_DIR"),
            )],
            "{value}"
        );
        let text = format!("{found:?}");
        assert!(!text.contains("ghp_") && !text.contains("AKIA"), "{value}");
    }
}

#[test]
fn leaves_out_a_key_that_looks_like_a_secret() {
    let key = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let at = vec!["tools".into(), "github".into(), "env".into()];
    let cases = [
        (
            "$HOME",
            format!(
                "kimi may expand $HOME in an entry of tools.github.env, and Escadre can't confirm how it reads a $ outside ${{NAME}}{NAME_HIDDEN}"
            ),
            U4A_FIX_HOME,
        ),
        (
            "pa$$word",
            format!("kimi may expand a $ in an entry of tools.github.env{NAME_HIDDEN}"),
            U4C_FIX,
        ),
        (
            "x$ghp_abcdefghijklmnopqrstuvwxyz0123456789",
            format!(
                "kimi may expand a $ in an entry of tools.github.env (it looks like it holds a secret, so it isn't shown){NAME_HIDDEN}"
            ),
            U4B_FIX,
        ),
    ];
    for (value, message, fix) in cases {
        let found = dollar_rows(key, value);
        assert_eq!(found, vec![variable(&message, fix, &at)], "{value}");
        assert!(!format!("{found:?}").contains("ghp_"), "{value}");
    }
}

#[test]
fn refuses_a_dollar_in_headers_and_in_a_server_it_leaves_out() {
    let tool = ToolSpec::Http {
        name: "docs".into(),
        url: "https://mcp.example.com/mcp".into(),
        headers: map(&[
            ("X-Api-Key", "$DOCS_KEY"),
            ("Authorization", "Bearer ${DOCS_TOKEN}"),
        ]),
    };
    // `docs.*` denied: the server is left out, and still checked.
    let found = Kimi.check(&with_tools(vec![tool], &[], &[], &["docs.*"]));
    assert_eq!(
        found,
        vec![
            reviewer_started(),
            variable(
                "kimi may expand $DOCS_KEY in tools.docs.headers.X-Api-Key, and Escadre can't confirm how it reads a $ outside ${NAME}",
                "write ${DOCS_KEY} if it's a variable, so Escadre writes its value in, or remove the $",
                &[
                    "tools".into(),
                    "docs".into(),
                    "headers".into(),
                    "X-Api-Key".into()
                ],
            ),
        ]
    );
}
