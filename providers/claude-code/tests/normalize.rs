//! Normal forms, for `import` only (M7 spec §3.5, §4): conformance rule 12 with a variant per
//! row, and what stays a difference. CRLF counts as formatting in the JSON files (the parser
//! reads it), never in `CLAUDE.md`.

use escadre_claude_code::ClaudeCode;
use escadre_provider::testing::{Case, conformance};
use escadre_provider::{AgentSpec, BuiltinRight, Provider, Right, Rights, ToolSpec};
use indexmap::IndexMap;

const W: &str = "/home/test/agents/reviewer";

fn agent() -> AgentSpec {
    AgentSpec {
        name: "reviewer".into(),
        provider: "claude-code".into(),
        model: Some("claude-opus-5-5".into()),
        workspace: Some(W.into()),
        role: "Review pull requests.\n".into(),
        tools: vec![
            ToolSpec::Stdio {
                name: "github".into(),
                command: "npx".into(),
                args: vec!["-y".into(), "@modelcontextprotocol/server-github".into()],
                env: IndexMap::from([(
                    "GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
                    "${GITHUB_TOKEN}".to_string(),
                )]),
            },
            ToolSpec::Http {
                name: "docs".into(),
                url: "https://mcp.example.com/mcp".into(),
                headers: IndexMap::from([(
                    "Authorization".to_string(),
                    "Bearer ${DOCS_TOKEN}".to_string(),
                )]),
            },
        ],
        rights: Rights {
            allow: vec![Right::Builtin(BuiltinRight::FilesRead)],
            ask: vec![Right::Mcp {
                tool: "github".into(),
                name: "add_issue_comment".into(),
            }],
            deny: vec![Right::Builtin(BuiltinRight::Shell)],
        },
        ..AgentSpec::default()
    }
}

fn id(file: &str) -> String {
    format!("file:{W}/{file}")
}

const SETTINGS: &str = "{\"permissions\":{\"deny\":[\"Bash\"],\"ask\":[\"mcp__github__add_issue_comment\"],\"allow\":[\"Read\"],\"defaultMode\":\"default\"},\"enabledMcpjsonServers\":[\"github\",\"docs\"],\"model\":\"claude-opus-5-5\"}";
const MCP: &str = "{\n    \"mcpServers\": {\n        \"github\": {\n            \"env\": {\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${GITHUB_TOKEN}\"},\n            \"type\": \"stdio\",\n            \"args\": [\"-y\", \"@modelcontextprotocol/server-github\"],\n            \"command\": \"npx\"\n        },\n        \"docs\": {\"url\": \"https://mcp.example.com/mcp\", \"headers\": {\"Authorization\": \"Bearer ${DOCS_TOKEN}\"}, \"type\": \"http\"}\n    }\n}";

#[test]
fn passes_rule_12_with_a_variant_per_row() {
    conformance(
        &ClaudeCode,
        &[Case::new("reviewer", agent())
            .with_variant(id("CLAUDE.md"), "Review pull requests.")
            .with_variant(
                id("CLAUDE.md"),
                "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\nReview pull requests.\n\n",
            )
            .with_variant(id(".claude/settings.json"), SETTINGS)
            .with_variant(id(".mcp.json"), MCP)
            .with_variant(id(".mcp.json"), MCP.replace('\n', "\r\n"))],
    );
}

#[test]
fn keeps_what_the_model_doesnt_hold_as_a_difference() {
    let normalize = |file: &str, text: &str| ClaudeCode.normalize(&id(file), text).unwrap();
    let rendered = ClaudeCode
        .render(&agent(), &Default::default())
        .unwrap()
        .into_iter()
        .find(|r| r.label == "CLAUDE.md")
        .unwrap()
        .content;
    let crlf = rendered.replace('\n', "\r\n");
    assert_ne!(
        normalize("CLAUDE.md", &crlf),
        rendered,
        "CRLF stays a difference"
    );
    for text in [
        "{\"permissions\": {\"defaultMode\": \"default\"}, \"hooks\": {}}",
        "{\"permissions\": {\"defaultMode\": \"default\", \"additionalDirectories\": [\"/x\"]}}",
        "{\"model\": 5}",
        "{\"permissions\": {\"allow\": [\"Read\", 1]}}",
        "{ not json",
    ] {
        assert_eq!(normalize(".claude/settings.json", text), text, "{text}");
    }
    assert_eq!(
        normalize(
            ".claude/settings.json",
            "{\"permissions\": {\"allow\": []}}"
        ),
        "{}\n",
        "an absent value stays absent, empty members go"
    );
    for text in [
        "{\"mcpServers\": {\"github\": {\"command\": \"npx\", \"timeout\": 5}}}",
        "{\"mcpServers\": {\"s\": {\"type\": \"sse\", \"url\": \"https://x\"}}}",
        "{\"mcpServers\": {}, \"other\": 1}",
    ] {
        assert_eq!(normalize(".mcp.json", text), text, "{text}");
    }
    assert_eq!(normalize(".claude/skills/x/SKILL.md", " a \n\n"), " a \n\n");
    assert_eq!(
        normalize(".claude/skills/x/CLAUDE.md", " a \n\n"),
        " a \n\n"
    );
}
