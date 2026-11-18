//! Normal forms, for `import` only (M8 spec §5.9, M7 §3.5, §4): the instruction rule for
//! `AGENTS.md`, the model rule for `.cursor/cli.json` and `.cursor/mcp.json`, each with variants,
//! what stays a difference, and skill files as they are.

use escadre_cursor::Cursor;
use escadre_provider::Provider;

const W: &str = "/home/me/agents/reviewer";
const AGENTS_MD: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n";

/// §5.3's `.cursor/cli.json`.
const CLI_JSON: &str = r#"{
  "permissions": {
    "allow": [
      "WebFetch(*)",
      "Mcp(github:get_pull_request)"
    ],
    "deny": [
      "Mcp(github:merge_pull_request)"
    ]
  }
}
"#;

/// §5.3's `.cursor/mcp.json`.
const MCP_JSON: &str = r#"{
  "mcpServers": {
    "github": {
      "type": "stdio",
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${env:GITHUB_TOKEN}"
      }
    },
    "docs": {
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${env:DOCS_TOKEN}"
      }
    }
  }
}
"#;

/// Never an error: text the model can't read is its own normal form.
fn normalize(file: &str, text: &str) -> String {
    Cursor
        .normalize(&format!("file:{W}/{file}"), text)
        .expect("normalize never fails")
}

#[test]
fn gives_agents_md_the_instruction_rule_s_normal_form() {
    for variant in [
        AGENTS_MD,
        "You review pull requests.",
        "You review pull requests.\n\n\n",
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.",
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\nYou review pull requests.\n",
    ] {
        assert_eq!(normalize("AGENTS.md", variant), AGENTS_MD, "{variant:?}");
    }
    assert_eq!(
        normalize("AGENTS.md", "\nYou review pull requests.\n"),
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n\nYou review pull requests.\n",
        "a leading empty line is part of the role"
    );
}

#[test]
fn gives_cli_json_the_model_rule_s_normal_form() {
    for variant in [
        CLI_JSON,
        r#"{"permissions":{"deny":["Mcp(github:merge_pull_request)"],"allow":["WebFetch(*)","Mcp(github:get_pull_request)"]}}"#,
        "{\n\t\"permissions\": {\n\t\t\"allow\": [\"WebFetch(*)\", \"Mcp(github:get_pull_request)\"],\n\t\t\"deny\": [\"Mcp(github:merge_pull_request)\"]\n\t}\n}",
        CLI_JSON.trim_end(),
        // Render order, each rule once: the same rights.
        r#"{"permissions":{"allow":["Mcp(github:get_pull_request)","WebFetch(*)"],"deny":["Mcp(github:merge_pull_request)"]}}"#,
        r#"{"permissions":{"allow":["WebFetch(*)","Mcp(github:get_pull_request)","WebFetch(*)","Mcp(github:get_pull_request)"],"deny":["Mcp(github:merge_pull_request)","Mcp(github:merge_pull_request)"]}}"#,
    ] {
        assert_eq!(
            normalize(".cursor/cli.json", variant),
            CLI_JSON,
            "{variant}"
        );
    }
    assert_eq!(
        normalize(
            ".cursor/cli.json",
            "{ \"permissions\": { \"deny\": [], \"allow\": [] } }"
        ),
        "{\n  \"permissions\": {\n    \"allow\": [],\n    \"deny\": []\n  }\n}\n",
        "both arrays stay, even empty"
    );
}

#[test]
fn keeps_what_cli_json_s_model_doesn_t_hold_as_a_difference() {
    for text in [
        "{\"version\": 1, \"permissions\": {\"allow\": [], \"deny\": []}}",
        "{\"permissions\": {\"allow\": [], \"ask\": [], \"deny\": []}}",
        "{\"permissions\": {\"allow\": [42], \"deny\": []}}",
        "{\"permissions\": {\"allow\": [], \"deny\": \"Shell(rm)\"}}",
        "{\"permissions\": []}",
        "[]",
        "{\"permissions\": {\"allow\": [}",
    ] {
        assert_eq!(normalize(".cursor/cli.json", text), text, "{text}");
    }
    assert_eq!(
        normalize(
            ".cursor/cli.json",
            "{\"permissions\": {\"deny\": [\"Mcp(github:*)\"]}}"
        ),
        "{\n  \"permissions\": {\n    \"deny\": [\n      \"Mcp(github:*)\"\n    ]\n  }\n}\n",
        "an absent allow stays absent, so it still differs from what Escadre writes"
    );
    assert_eq!(
        normalize(".cursor/cli.json", "{}"),
        "{}\n",
        "and so does an absent permissions"
    );
    assert_eq!(
        normalize(
            ".cursor/cli.json",
            "{\"permissions\": {\"allow\": [\"Mcp(github:x)\", \"Write(**)\", \"Bash(ls)\", \"Mcp(docs:*)\", \"Shell(*)\", \"WebFetch(*)\", \"Read(**)\", \"Shell(*)\"], \"deny\": [\"Mcp(github:y)\", \"WebFetch(*)\"]}}"
        ),
        "{\n  \"permissions\": {\n    \"allow\": [\n      \"Shell(*)\",\n      \"Read(**)\",\n      \"Write(**)\",\n      \"WebFetch(*)\",\n      \"Mcp(github:x)\",\n      \"Bash(ls)\",\n      \"Mcp(docs:*)\"\n    ],\n    \"deny\": [\n      \"WebFetch(*)\",\n      \"Mcp(github:y)\"\n    ]\n  }\n}\n",
        "built-in rules first in render order, then the others in file order, each once"
    );
    assert_eq!(
        normalize(
            ".cursor/cli.json",
            "{\"permissions\": {\"allow\": [\"Shell(*)\"]}}"
        ),
        "{\n  \"permissions\": {\n    \"allow\": [\n      \"Shell(*)\"\n    ]\n  }\n}\n",
        "and so does an absent deny"
    );
    assert_eq!(
        normalize(".cursor/cli.json", "{\"permissions\": {}}"),
        "{\n  \"permissions\": {}\n}\n",
        "and two absent lists"
    );
}

#[test]
fn gives_mcp_json_the_model_rule_s_normal_form() {
    for variant in [
        MCP_JSON,
        r#"{"mcpServers":{"github":{"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${env:GITHUB_TOKEN}"},"args":["-y","@modelcontextprotocol/server-github"],"command":"npx","type":"stdio"},"docs":{"headers":{"Authorization":"Bearer ${env:DOCS_TOKEN}"},"url":"https://mcp.example.com/mcp"}}}"#,
        "{\n    \"mcpServers\": {\n        \"github\": {\n            \"command\": \"npx\",\n            \"args\": [\"-y\", \"@modelcontextprotocol/server-github\"],\n            \"env\": {\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${env:GITHUB_TOKEN}\"}\n        },\n        \"docs\": {\"url\": \"https://mcp.example.com/mcp\", \"headers\": {\"Authorization\": \"Bearer ${env:DOCS_TOKEN}\"}}\n    }\n}",
        MCP_JSON.trim_end(),
    ] {
        assert_eq!(
            normalize(".cursor/mcp.json", variant),
            MCP_JSON,
            "{variant}"
        );
    }
    assert_eq!(
        normalize(
            ".cursor/mcp.json",
            r#"{"mcpServers": {"x": {"command": "x", "args": [], "env": {}}, "y": {"url": "https://y.example.com", "headers": {}}}}"#
        ),
        "{\n  \"mcpServers\": {\n    \"x\": {\n      \"type\": \"stdio\",\n      \"command\": \"x\"\n    },\n    \"y\": {\n      \"url\": \"https://y.example.com\"\n    }\n  }\n}\n",
        "stdio gets its type; empty args, env and headers go; servers keep their order"
    );
}

#[test]
fn keeps_what_mcp_json_s_model_doesn_t_hold_as_a_difference() {
    for text in [
        r#"{"mcpServers": {"github": {"command": "npx", "envFile": "/home/me/.env"}}}"#,
        r#"{"mcpServers": {"docs": {"type": "http", "url": "https://mcp.example.com/mcp"}}}"#,
        r#"{"mcpServers": {"docs": {"type": "sse", "url": "https://mcp.example.com/sse"}}}"#,
        r#"{"mcpServers": {"docs": {"url": "https://mcp.example.com/mcp", "auth": {"CLIENT_ID": "x"}}}}"#,
        r#"{"mcpServers": {"github": {"command": "npx", "args": ["-y", 1]}}}"#,
        r#"{"mcpServers": {"github": {"type": "stdio"}}}"#,
        r#"{"mcpServers": {"github": "npx"}}"#,
        r#"{"mcpServers": {}, "inputs": []}"#,
        r#"{"mcpServers": []}"#,
        r#"{"mcpServers": {"github": }}"#,
    ] {
        assert_eq!(normalize(".cursor/mcp.json", text), text, "{text}");
    }
}

#[test]
fn compares_skill_files_and_other_files_as_they_are() {
    let text = "{\"permissions\":{\"deny\":[],\"allow\":[]}}";
    for file in [
        ".cursor/skills/code-review/SKILL.md",
        ".cursor/skills/code-review/AGENTS.md",
        ".cursor/skills/code-review/.cursor/cli.json",
        ".cursor/skills/code-review/.cursor/mcp.json",
        ".cursor/hooks.json",
    ] {
        assert_eq!(normalize(file, text), text, "{file}");
    }
    // A workspace that is itself a skills directory keeps the rules for its own files.
    let id = "file:/home/me/.cursor/skills/.cursor/cli.json";
    assert_eq!(
        Cursor.normalize(id, text).unwrap(),
        "{\n  \"permissions\": {\n    \"allow\": [],\n    \"deny\": []\n  }\n}\n"
    );
}
