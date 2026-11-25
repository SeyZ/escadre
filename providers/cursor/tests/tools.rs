//! The agent's tools in `.cursor/mcp.json` (M8 spec §5.5): the stdio and http shapes, and
//! `${NAME}` written as `${env:NAME}` in every field, the only fields a tool has.

use std::collections::BTreeMap;

use escadre_cursor::Cursor;
use escadre_provider::{AgentSpec, Diagnostic, HostInfo, Provider, Right, Rights, ToolSpec};
use indexmap::IndexMap;

fn map(pairs: &[(&str, &str)]) -> IndexMap<String, String> {
    pairs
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

fn agent(tools: Vec<ToolSpec>) -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "cursor".into(),
        workspace: Some("/home/me/agents/reviewer".into()),
        role: "You review pull requests.\n".into(),
        tools,
        ..AgentSpec::default()
    }
}

fn mcp_json(agent: &AgentSpec) -> Option<String> {
    let host = HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::new(),
    };
    Cursor
        .render(agent, &host)
        .unwrap()
        .into_iter()
        .find(|r| r.id == "file:/home/me/agents/reviewer/.cursor/mcp.json")
        .map(|r| r.content)
}

#[test]
fn writes_stdio_servers_with_their_type_and_http_servers_without_one() {
    let agent = agent(vec![
        stdio("github", "github-mcp", &[], &[]),
        http("docs", "https://mcp.example.com/mcp", &[]),
    ]);
    assert_eq!(
        mcp_json(&agent).as_deref(),
        Some(
            r#"{
  "mcpServers": {
    "github": {
      "type": "stdio",
      "command": "github-mcp"
    },
    "docs": {
      "url": "https://mcp.example.com/mcp"
    }
  }
}
"#
        )
    );
}

#[test]
fn writes_each_variable_as_cursor_s_env_reference_in_every_field() {
    let agent = agent(vec![
        stdio(
            "github",
            "${NODE_BIN}/npx",
            &["-y", "--token=${GITHUB_TOKEN}", "${ORG}-${TEAM}"],
            &[("GITHUB_TOKEN", "${GITHUB_TOKEN}"), ("LOG_LEVEL", "debug")],
        ),
        http(
            "docs",
            "https://${DOCS_HOST}/mcp",
            &[
                ("Authorization", "Bearer ${DOCS_TOKEN}"),
                ("X-Team", "${TEAM}"),
            ],
        ),
    ]);
    assert_eq!(
        mcp_json(&agent).as_deref(),
        Some(
            r#"{
  "mcpServers": {
    "github": {
      "type": "stdio",
      "command": "${env:NODE_BIN}/npx",
      "args": [
        "-y",
        "--token=${env:GITHUB_TOKEN}",
        "${env:ORG}-${env:TEAM}"
      ],
      "env": {
        "GITHUB_TOKEN": "${env:GITHUB_TOKEN}",
        "LOG_LEVEL": "debug"
      }
    },
    "docs": {
      "url": "https://${env:DOCS_HOST}/mcp",
      "headers": {
        "Authorization": "Bearer ${env:DOCS_TOKEN}",
        "X-Team": "${env:TEAM}"
      }
    }
  }
}
"#
        )
    );
    // Every field takes a variable, so no tool gets a diagnostic.
    let unverified = Diagnostic::warning(
        "cursor/unlisted-unverified",
        "cursor may not ask before files.write, web.search when escadre.yaml doesn't list them",
    )
    .with_fix("list them where cursor can enforce them, or check its behavior after apply")
    .with_agent("reviewer")
    .with_path(vec!["agents".into(), "reviewer".into(), "rights".into()]);
    assert_eq!(Cursor.check(&agent), [unverified]);
}

#[test]
fn leaves_text_that_isn_t_a_variable_as_it_is() {
    let agent = agent(vec![stdio(
        "github",
        "npx",
        &[
            "$HOME/bin",
            "costs $5",
            "${UNCLOSED",
            // Edge cases around a reference: only each whole `${NAME}` changes.
            "${A}${B}",
            "$${A}",
            "${A}}",
            "${A}${UNCLOSED",
        ],
        &[("PATH_HINT", "$PATH")],
    )]);
    let text = mcp_json(&agent).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    let github = &json["mcpServers"]["github"];
    assert_eq!(
        github["args"],
        serde_json::json!([
            "$HOME/bin",
            "costs $5",
            "${UNCLOSED",
            "${env:A}${env:B}",
            "$${env:A}",
            "${env:A}}",
            "${env:A}${UNCLOSED",
        ])
    );
    assert_eq!(github["env"], serde_json::json!({ "PATH_HINT": "$PATH" }));
}

#[test]
fn writes_servers_in_the_agent_s_tool_order() {
    let agent = agent(vec![
        http("zeta", "https://z.example.com/mcp", &[]),
        stdio("alpha", "alpha-mcp", &[], &[]),
    ]);
    let json: serde_json::Value = serde_json::from_str(&mcp_json(&agent).unwrap()).unwrap();
    let names: Vec<&String> = json["mcpServers"].as_object().unwrap().keys().collect();
    assert_eq!(names, ["zeta", "alpha"]);
}

#[test]
fn writes_no_mcp_json_without_a_kept_tool() {
    assert_eq!(mcp_json(&agent(vec![])), None);
    let denied = AgentSpec {
        rights: Rights {
            deny: vec![Right::Mcp {
                tool: "github".into(),
                name: "*".into(),
            }],
            ..Rights::default()
        },
        ..agent(vec![stdio(
            "github",
            "npx",
            &[],
            &[("GITHUB_TOKEN", "${GITHUB_TOKEN}")],
        )])
    };
    assert_eq!(mcp_json(&denied), None);
}
