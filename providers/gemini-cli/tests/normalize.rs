//! Normal forms for `gemini-cli`, for `import` only (M8 spec §4.9, M7 spec §3.5, §4): the
//! instruction rule for `GEMINI.md`, the model rule for `.gemini/settings.json`, identity for
//! every other file, and what stays a difference.

mod common;

use common::*;
use escadre_gemini_cli::GeminiCli;
use escadre_provider::{AgentSpec, BuiltinRight, Provider};

fn id(label: &str) -> String {
    format!("file:{W}/{label}")
}

/// `normalize` never fails on gemini-cli: text the model can't read is its own normal form.
fn normalized(id: &str, text: &str) -> String {
    GeminiCli.normalize(id, text).expect("normalizes")
}

fn gemini_md(text: &str) -> String {
    normalized(&id("GEMINI.md"), text)
}

fn settings_of(text: &str) -> String {
    normalized(&id(".gemini/settings.json"), text)
}

/// What Escadre writes for §4.3's example.
const EXAMPLE: &str = r#"{
  "general": {
    "defaultApprovalMode": "default"
  },
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}"
      },
      "excludeTools": [
        "merge_pull_request"
      ]
    }
  }
}
"#;

#[test]
fn normalizes_gemini_md_by_the_instruction_rule() {
    for text in [
        GEMINI_MD,
        "You review pull requests.",
        "You review pull requests.\n\n\n",
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\nYou review pull requests.\n",
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.",
    ] {
        assert_eq!(gemini_md(text), GEMINI_MD, "{text:?}");
    }
    assert_eq!(
        gemini_md("You review code.\n"),
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review code.\n",
        "another role stays another role"
    );
}

#[test]
fn normalizes_settings_to_escadre_s_bytes_whatever_the_key_order_or_indentation() {
    let resources = GeminiCli.render(&example(), &host()).expect("renders");
    assert_eq!(resources[1].content, EXAMPLE);
    for text in [
        EXAMPLE,
        // Reordered keys, at the top and inside the server.
        r#"{"mcpServers": {"github": {"excludeTools": ["merge_pull_request"], "env": {"GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}"}, "args": ["-y", "@modelcontextprotocol/server-github"], "command": "npx"}}, "general": {"defaultApprovalMode": "default"}}"#,
        // Four spaces, and no trailing newline.
        "{\n    \"general\": {\n        \"defaultApprovalMode\": \"default\"\n    },\n    \"mcpServers\": {\n        \"github\": {\n            \"command\": \"npx\",\n            \"args\": [\"-y\", \"@modelcontextprotocol/server-github\"],\n            \"env\": {\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${GITHUB_TOKEN}\"},\n            \"excludeTools\": [\"merge_pull_request\"]\n        }\n    }\n}",
        // Tabs and CRLF line ends.
        "{\r\n\t\"general\": {\"defaultApprovalMode\": \"default\"},\r\n\t\"mcpServers\": {\"github\": {\"command\": \"npx\", \"args\": [\"-y\", \"@modelcontextprotocol/server-github\"], \"env\": {\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${GITHUB_TOKEN}\"}, \"excludeTools\": [\"merge_pull_request\"]}}\r\n}\r\n",
    ] {
        assert_eq!(settings_of(text), EXAMPLE, "{text}");
    }
}

#[test]
fn writes_the_model_first_and_http_servers_with_their_headers() {
    let expected = r#"{
  "model": {
    "name": "gemini-2.5-pro"
  },
  "general": {
    "defaultApprovalMode": "auto_edit"
  },
  "mcpServers": {
    "docs": {
      "httpUrl": "https://mcp.example.com/mcp",
      "headers": {
        "X-Team": "reviewers"
      }
    }
  }
}
"#;
    assert_eq!(
        settings_of(
            r#"{"mcpServers": {"docs": {"headers": {"X-Team": "reviewers"}, "httpUrl": "https://mcp.example.com/mcp"}}, "general": {"defaultApprovalMode": "auto_edit"}, "model": {"name": "gemini-2.5-pro"}}"#
        ),
        expected
    );
    // That is the renderer's output for those values.
    let agent = AgentSpec {
        model: Some("gemini-2.5-pro".into()),
        tools: vec![http(
            "docs",
            "https://mcp.example.com/mcp",
            &[("X-Team", "reviewers")],
        )],
        ..with_rights(reviewer(), &[builtin(BuiltinRight::FilesWrite)], &[], &[])
    };
    let resources = GeminiCli.render(&agent, &host()).expect("renders");
    assert_eq!(resources[1].content, expected);
}

#[test]
fn keeps_absent_values_absent_and_drops_empty_ones() {
    assert_eq!(
        settings_of(
            r#"{"mcpServers": {"x": {"command": "x", "args": [], "env": {}, "excludeTools": []}}}"#
        ),
        "{\n  \"mcpServers\": {\n    \"x\": {\n      \"command\": \"x\"\n    }\n  }\n}\n",
        "no general.defaultApprovalMode is added"
    );
    assert_eq!(
        settings_of(r#"{"model": {}, "general": {}, "mcpServers": {}}"#),
        "{}\n"
    );
}

#[test]
fn keeps_settings_the_model_does_not_hold_as_they_are() {
    for text in [
        r#"{"general": {"defaultApprovalMode": "plan"}}"#,
        r#"{"general": {"defaultApprovalMode": true}}"#,
        r#"{"general": {"defaultApprovalMode": "default", "vimMode": true}}"#,
        r#"{"context": {"fileName": "AGENTS.md"}}"#,
        r#"{"model": {"name": 5}}"#,
        r#"{"model": "gemini-2.5-pro"}"#,
        r#"{"mcpServers": []}"#,
        r#"{"mcpServers": {"github": {"command": "npx", "trust": true}}}"#,
        r#"{"mcpServers": {"github": {"command": "npx", "includeTools": ["get_pull_request"]}}}"#,
        r#"{"mcpServers": {"github": {"command": "npx", "httpUrl": "https://mcp.example.com/mcp"}}}"#,
        r#"{"mcpServers": {"docs": {"url": "https://mcp.example.com/sse", "type": "sse"}}}"#,
        r#"{"mcpServers": {"github": {"command": "npx", "args": "-y"}}}"#,
        r#"{"mcpServers": {"github": {"command": "npx", "env": {"DEBUG": 1}}}}"#,
        r#"{"mcpServers": {"github": {}}}"#,
        r#"{"mcpServers": {"github": "npx"}}"#,
        "[]",
        "{\"general\": {\"defaultApprovalMode\": \"default\"},}",
        "// mine\n{\"general\": {\"defaultApprovalMode\": \"default\"}}",
        "",
    ] {
        assert_eq!(settings_of(text), text, "{text}");
    }
}

#[test]
fn leaves_skill_files_and_other_files_as_they_are() {
    for (label, text) in [
        (".agents/skills/code-review/SKILL.md", "  Review.\n\n"),
        (".agents/skills/docs/GEMINI.md", "You review pull requests."),
        (
            ".agents/skills/docs/.gemini/settings.json",
            r#"{"general": {"defaultApprovalMode": "default"}}"#,
        ),
        ("AGENTS.md", "You review pull requests."),
    ] {
        assert_eq!(normalized(&id(label), text), text, "{label}");
    }
    // A workspace named like a skills folder is still a workspace: its own files take the rules.
    let w = "file:/home/me/.agents/skills";
    assert_eq!(
        normalized(&format!("{w}/GEMINI.md"), "You review pull requests."),
        GEMINI_MD
    );
    assert_eq!(
        normalized(
            &format!("{w}/.gemini/settings.json"),
            r#"{"general": {"defaultApprovalMode": "default"}}"#
        ),
        settings("default")
    );
}
