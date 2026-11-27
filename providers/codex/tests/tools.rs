use std::collections::BTreeMap;

use escadre_codex::Codex;
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, HostInfo, PathSegment, Provider, Right, Rights, ToolSpec,
};
use indexmap::IndexMap;

fn pairs(entries: &[(&str, &str)]) -> IndexMap<String, String> {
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
        env: pairs(env),
    }
}

fn http(name: &str, url: &str, headers: &[(&str, &str)]) -> ToolSpec {
    ToolSpec::Http {
        name: name.into(),
        url: url.into(),
        headers: pairs(headers),
    }
}

fn mcp(right: &str) -> Right {
    let (tool, name) = right.split_once('.').unwrap();
    Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    }
}

/// `name` allowed to run shell commands, with `tools` and these MCP rights.
fn agent(
    name: &str,
    tools: Vec<ToolSpec>,
    allow: &[&str],
    ask: &[&str],
    deny: &[&str],
) -> AgentSpec {
    let mut allowed = vec![Right::Builtin(BuiltinRight::Shell)];
    allowed.extend(allow.iter().map(|r| mcp(r)));
    AgentSpec {
        name: name.into(),
        provider: "codex".into(),
        model: None,
        workspace: Some("/w".into()),
        role: "Review.\n".into(),
        skills: vec![],
        tools,
        rights: Rights {
            allow: allowed,
            ask: ask.iter().map(|r| mcp(r)).collect(),
            deny: deny.iter().map(|r| mcp(r)).collect(),
        },
        budget: None,
        ..Default::default()
    }
}

/// The `[mcp_servers...]` part of `.codex/config.toml`.
fn servers(agent: &AgentSpec) -> String {
    let host = HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::new(),
    };
    let config = Codex.render(agent, &host).unwrap()[1].content.clone();
    config[config.find("[mcp_servers.").unwrap()..].to_string()
}

fn path(segments: &[&str]) -> Vec<PathSegment> {
    segments.iter().map(|s| PathSegment::from(*s)).collect()
}

#[test]
fn writes_a_stdio_server_with_its_environment() {
    let github = stdio(
        "github",
        "npx",
        &["-y", "@modelcontextprotocol/server-github"],
        &[("GITHUB_TOKEN", "${GITHUB_TOKEN}"), ("LOG_LEVEL", "debug")],
    );
    let agent = agent("reviewer", vec![github], &[], &[], &[]);
    assert_eq!(Codex.check(&agent), vec![]);
    assert_eq!(
        servers(&agent),
        "[mcp_servers.github]
command = \"npx\"
args = [\"-y\", \"@modelcontextprotocol/server-github\"]
env = { LOG_LEVEL = \"debug\" }
env_vars = [\"GITHUB_TOKEN\"]
default_tools_approval_mode = \"prompt\"
"
    );
}

#[test]
fn writes_an_http_server_reading_headers_from_variables() {
    let docs = http(
        "docs",
        "https://mcp.example.com/mcp",
        &[
            ("authorization", "Bearer ${DOCS_TOKEN}"),
            ("X-Team", "${TEAM_ID}"),
            ("X-Client", "escadre"),
        ],
    );
    let agent = agent("reviewer", vec![docs], &[], &[], &[]);
    assert_eq!(Codex.check(&agent), vec![]);
    assert_eq!(
        servers(&agent),
        "[mcp_servers.docs]
url = \"https://mcp.example.com/mcp\"
bearer_token_env_var = \"DOCS_TOKEN\"
env_http_headers = { X-Team = \"TEAM_ID\" }
http_headers = { X-Client = \"escadre\" }
default_tools_approval_mode = \"prompt\"
"
    );
}

#[test]
fn reads_authorization_header_as_env_variable_not_bearer() {
    let docs = http(
        "docs",
        "https://mcp.example.com/mcp",
        &[("Authorization", "${DOCS_TOKEN}")],
    );
    let agent = agent("reviewer", vec![docs], &[], &[], &[]);
    assert_eq!(Codex.check(&agent), vec![]);
    assert_eq!(
        servers(&agent),
        "[mcp_servers.docs]
url = \"https://mcp.example.com/mcp\"
env_http_headers = { Authorization = \"DOCS_TOKEN\" }
default_tools_approval_mode = \"prompt\"
"
    );
}

#[test]
fn maps_tool_rights_to_approval_modes() {
    let agent = agent(
        "reviewer",
        vec![
            stdio("github", "npx", &[], &[]),
            http("docs", "https://mcp.example.com/mcp", &[]),
            stdio("slack", "slack-mcp", &[], &[]),
        ],
        &[
            "github.get_pull_request",
            "docs.*",
            "github.list_issues",
            "slack.post",
        ],
        &["github.add_issue_comment", "docs.search"],
        &["github.delete_repo", "slack.*", "github.merge_pull_request"],
    );
    assert_eq!(Codex.check(&agent), vec![]);
    assert_eq!(
        servers(&agent),
        "[mcp_servers.github]
command = \"npx\"
default_tools_approval_mode = \"prompt\"
disabled_tools = [\"delete_repo\", \"merge_pull_request\"]

[mcp_servers.github.tools.get_pull_request]
approval_mode = \"approve\"

[mcp_servers.github.tools.list_issues]
approval_mode = \"approve\"

[mcp_servers.github.tools.add_issue_comment]
approval_mode = \"prompt\"

[mcp_servers.docs]
url = \"https://mcp.example.com/mcp\"
default_tools_approval_mode = \"approve\"

[mcp_servers.docs.tools.search]
approval_mode = \"prompt\"

[mcp_servers.slack]
command = \"slack-mcp\"
enabled = false
"
    );
}

#[test]
fn sets_default_prompt_when_tool_wildcard_is_in_ask() {
    let agent = agent(
        "reviewer",
        vec![stdio("github", "npx", &[], &[])],
        &[],
        &["github.*"],
        &[],
    );
    assert_eq!(Codex.check(&agent), vec![]);
    assert_eq!(
        servers(&agent),
        "[mcp_servers.github]
command = \"npx\"
default_tools_approval_mode = \"prompt\"
"
    );
}

#[test]
fn refuses_a_renamed_variable_for_each_agent_using_the_tool() {
    let github = stdio(
        "github",
        "npx",
        &[],
        &[("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}")],
    );
    for name in ["reviewer", "triager"] {
        assert_eq!(
            Codex.check(&agent(name, vec![github.clone()], &[], &[], &[])),
            vec![
                Diagnostic::error(
                    "codex/env-rename",
                    "codex can't pass ${GITHUB_TOKEN} as GITHUB_PERSONAL_ACCESS_TOKEN"
                )
                .with_fix(
                    "use the same name on both sides, for example GITHUB_TOKEN: ${GITHUB_TOKEN}"
                )
                .with_agent(name)
                .with_path(path(&[
                    "tools",
                    "github",
                    "env",
                    "GITHUB_PERSONAL_ACCESS_TOKEN"
                ]))
            ]
        );
    }
}

#[test]
fn refuses_variables_codex_cant_read() {
    let agent = agent(
        "reviewer",
        vec![
            stdio(
                "github",
                "${MCP_BIN}",
                &["--token", "${GITHUB_TOKEN}"],
                &[("AUTH", "token ${GITHUB_TOKEN}")],
            ),
            http("docs", "https://${DOCS_HOST}/mcp", &[]),
        ],
        &[],
        &[],
        &[],
    );
    let variable = |at: &[&str], dotted: &str, fix: Option<&str>| {
        let d = Diagnostic::error(
            "codex/variable",
            format!("codex doesn't expand variables in {dotted}"),
        )
        .with_agent("reviewer")
        .with_path(path(at));
        match fix {
            Some(fix) => d.with_fix(fix),
            None => d,
        }
    };
    let mut args = path(&["tools", "github", "args"]);
    args.push(PathSegment::Index(1));
    assert_eq!(
        Codex.check(&agent),
        vec![
            variable(
                &["tools", "github", "command"],
                "tools.github.command",
                Some("pass it through env as MCP_BIN: ${MCP_BIN}")
            ),
            Diagnostic::error(
                "codex/variable",
                "codex doesn't expand variables in tools.github.args[1]"
            )
            .with_fix("pass it through env as GITHUB_TOKEN: ${GITHUB_TOKEN}")
            .with_agent("reviewer")
            .with_path(args),
            variable(
                &["tools", "github", "env", "AUTH"],
                "tools.github.env.AUTH",
                Some("pass it through env as GITHUB_TOKEN: ${GITHUB_TOKEN}")
            ),
            variable(&["tools", "docs", "url"], "tools.docs.url", None),
        ]
    );
}

#[test]
fn refuses_header_variables_codex_cant_read() {
    let docs = http(
        "docs",
        "https://mcp.example.com/mcp",
        &[
            ("X-Key", "key ${DOCS_TOKEN}"),
            ("Proxy-Authorization", "Bearer ${PROXY_TOKEN}"),
        ],
    );
    let header = |name: &str| {
        Diagnostic::error(
            "codex/header-variable",
            "codex can only read a header from a variable when it's ${NAME} or Bearer ${NAME}",
        )
        .with_agent("reviewer")
        .with_path(path(&["tools", "docs", "headers", name]))
    };
    assert_eq!(
        Codex.check(&agent("reviewer", vec![docs], &[], &[], &[])),
        vec![header("X-Key"), header("Proxy-Authorization")]
    );
}

#[test]
fn renders_a_repeated_tool_once() {
    let github = stdio(
        "github",
        "npx",
        &[],
        &[("GITHUB_PERSONAL_ACCESS_TOKEN", "${GITHUB_TOKEN}")],
    );
    // Core dedupes, so the provider sees each tool once.
    let agent = agent("reviewer", vec![github], &[], &[], &[]);
    let diagnostics = Codex.check(&agent);
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(diagnostics[0].code, "codex/env-rename");
    let config = servers(&agent);
    assert_eq!(config.matches("[mcp_servers.github]").count(), 1);
    // The config parses as valid TOML.
    let full = format!("# Managed.\n{config}");
    full.parse::<toml_edit::DocumentMut>().unwrap();
}

#[test]
fn refuses_duplicate_headers_that_differ_by_case() {
    let docs = http(
        "docs",
        "https://mcp.example.com/mcp",
        &[
            ("X-Api-Key", "key1"),
            ("x-api-key", "key2"),
            ("Content-Type", "application/json"),
        ],
    );
    let diagnostics = Codex.check(&agent("reviewer", vec![docs], &[], &[], &[]));
    assert_eq!(diagnostics.len(), 1);
    assert_eq!(
        diagnostics[0],
        Diagnostic::error(
            "codex/duplicate-header",
            "tool \"docs\" sets the X-Api-Key header twice"
        )
        .with_fix("keep one of them")
        .with_agent("reviewer")
        .with_path(path(&["tools", "docs", "headers", "x-api-key"]))
    );
}

#[test]
fn escapes_header_values_with_quotes_and_newlines() {
    let docs = http(
        "docs",
        "https://mcp.example.com/mcp",
        &[
            ("X-Message", "Hello \"world\""),
            ("X-Multi", "Line\nOne\nTwo"),
        ],
    );
    let agent = agent("reviewer", vec![docs], &[], &[], &[]);
    assert_eq!(Codex.check(&agent), vec![]);
    let config = servers(&agent);
    // The config parses as valid TOML with escaped characters.
    let full = format!("# Managed.\n{config}");
    let doc = full.parse::<toml_edit::DocumentMut>().unwrap();
    // http_headers is an inline table, so we need to read it differently
    let headers_item = &doc["mcp_servers"]["docs"]["http_headers"];
    let headers = headers_item.as_inline_table().unwrap();
    assert_eq!(
        headers.get("X-Message").unwrap().as_str().unwrap(),
        "Hello \"world\""
    );
    assert_eq!(
        headers.get("X-Multi").unwrap().as_str().unwrap(),
        "Line\nOne\nTwo"
    );
}
