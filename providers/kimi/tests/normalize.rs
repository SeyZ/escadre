//! Normal forms, for `import` only (M8 spec §8.9, M7 §3.5, §4): the agent file by its front
//! matter and M7's instruction rule for its body, `mcp.json` by its model, `.gitignore` and skill
//! files as they are, and what stays a difference.

mod common;

use common::*;
use escadre_kimi::Kimi;
use escadre_provider::Provider;

const AGENT: &str = ".kimi-code/agents/reviewer.md";
const MCP: &str = ".kimi-code/mcp.json";

fn normalize(label: &str, text: &str) -> String {
    Kimi.normalize(&id(label), text).unwrap()
}

#[test]
fn keeps_what_escadre_renders_as_it_is() {
    let rendered = render(&with_placeholders(example()));
    assert_eq!(rendered.len(), 4);
    for resource in rendered {
        assert_eq!(
            Kimi.normalize(&resource.id, &resource.content).unwrap(),
            resource.content,
            "{}",
            resource.label
        );
    }
    assert_eq!(
        content(&with_placeholders(example()), AGENT).unwrap(),
        AGENT_FILE
    );
    assert_eq!(
        content(&with_placeholders(example()), MCP).unwrap(),
        MCP_JSON_PLACEHOLDERS
    );
}

#[test]
fn normalizes_the_agent_file_by_its_front_matter_and_its_body() {
    for variant in AGENT_FILE_VARIANTS {
        assert_eq!(normalize(AGENT, variant), AGENT_FILE, "{variant}");
        assert_eq!(normalize(AGENT, &normalize(AGENT, variant)), AGENT_FILE);
    }
    assert_eq!(
        normalize(
            ".kimi-code/agents/helper.md",
            "---\ndisallowedTools: []\ntools: [Read]\nname: \"Help Bot\"\n---\n# Help\n\n"
        ),
        "---\nname: \"Help Bot\"\ntools: [\"Read\"]\ndisallowedTools: []\n---\n\n# Help\n",
        "keys in Escadre's order, an absent one left out, a name kimi refuses quoted"
    );
    assert_eq!(
        normalize(
            ".kimi-code/agents/yes.md",
            "---\nname: 'yes'\ntools: []\n---\nx"
        ),
        "---\nname: \"yes\"\ntools: []\n---\n\nx\n",
        "a name YAML reads as a boolean stays quoted, as render writes it"
    );
}

#[test]
fn normalizes_mcp_json_by_its_model() {
    for variant in MCP_JSON_VARIANTS {
        assert_eq!(normalize(MCP, variant), MCP_JSON_PLACEHOLDERS, "{variant}");
    }
    assert_eq!(
        normalize(
            MCP,
            r#"{"mcpServers": {"x": {"args": [], "command": "x", "env": {}}, "y": {"url": "https://y.example", "headers": {}}}}"#
        ),
        "{\n  \"mcpServers\": {\n    \"x\": {\n      \"command\": \"x\"\n    },\n    \"y\": {\n      \"url\": \"https://y.example\"\n    }\n  }\n}\n",
        "empty members left out, as Escadre writes them"
    );
}

#[test]
fn keeps_the_gitignore_and_skill_files_as_they_are() {
    for (label, text) in [
        (".kimi-code/.gitignore", GITIGNORE),
        (".kimi-code/.gitignore", "mcp.json"),
        (
            ".kimi-code/skills/code-review/SKILL.md",
            "---\nname: x\n---\n",
        ),
        (
            ".kimi-code/skills/code-review/.kimi-code/agents/x.md",
            "---\ntools: [Read]\n---\nx",
        ),
        (".kimi-code/skills/code-review/.kimi-code/mcp.json", "{ }"),
    ] {
        assert_eq!(normalize(label, text), text, "{label}");
    }
}

#[test]
fn keeps_what_the_model_doesnt_hold_as_a_difference() {
    for text in [
        "You review pull requests.\n",
        "---\nname: reviewer\ntools: [Read\n---\n",
        "---\nname: reviewer\nwhenToUse: always\n---\n\nx\n",
        "---\nname: reviewer\nname: helper\n---\n\nx\n",
        "---\ntools: ~\n---\n\nx\n",
        "---\ntools: \"\"\n---\n\nx\n",
        "---\ntools: {Read: true}\n---\n\nx\n",
        "---\ntools: [[Read]]\n---\n\nx\n",
        "---\nname: [reviewer]\n---\n\nx\n",
        "---\n- name\n---\n\nx\n",
    ] {
        assert_eq!(normalize(AGENT, text), text, "{text}");
    }
    for text in [
        "{\"mcpServers\": {\"x\": {\"command\": \"x\", \"cwd\": \"/tmp\"}}}",
        "{\"mcpServers\": {\"x\": {\"command\": \"x\", \"disabledTools\": [\"y\"]}}}",
        "{\"mcpServers\": {\"x\": {\"transport\": \"sse\", \"url\": \"https://x.example\"}}}",
        "{\"mcpServers\": {\"x\": {\"transport\": \"http\", \"command\": \"x\", \"url\": \"https://x.example\"}}}",
        "{\"mcpServers\": {\"x\": {\"command\": \"x\", \"env\": {\"PORT\": 8080}}}}",
        "{\"mcpServers\": {\"x\": {\"command\": \"x\", \"url\": \"https://x.example\"}}}",
        "{\"mcpServers\": {\"x\": {\"args\": [\"y\"]}}}",
        "{\"mcpServers\": {}, \"servers\": {}}",
        "{\"mcpServers\": []}",
        "{\"mcpServers\": {\n",
    ] {
        assert_eq!(normalize(MCP, text), text, "{text}");
    }
}
