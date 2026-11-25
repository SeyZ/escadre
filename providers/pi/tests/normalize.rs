//! Normal forms, for `import` only (M8 spec §7.9, M7 spec §3.5, §4): the instruction rule for
//! `AGENTS.md`, the model rule for `.pi/settings.json` and `.pi/mcp.json` (what Escadre writes
//! for what the file holds), and identity for skill files and what the model doesn't hold.

mod common;

use common::*;
use escadre_pi::Pi;
use escadre_provider::{AgentSpec, Provider};

fn id(label: &str) -> String {
    format!("file:{W}/{label}")
}

/// The content Escadre writes for `agent` at `label`.
fn text(agent: &AgentSpec, label: &str) -> String {
    Pi.render(agent, &host())
        .unwrap()
        .into_iter()
        .find(|r| r.label == label)
        .unwrap()
        .content
}

fn settings(text: &str) -> String {
    Pi.normalize(&id(".pi/settings.json"), text).unwrap()
}

fn servers(text: &str) -> String {
    Pi.normalize(&id(".pi/mcp.json"), text).unwrap()
}

#[test]
fn gives_agents_md_the_instruction_rule() {
    let normalize = |text: &str| Pi.normalize(&id("AGENTS.md"), text).unwrap();
    assert_eq!(
        normalize("You review pull requests."),
        AGENTS_MD,
        "header removed, no trailing newline"
    );
    assert_eq!(normalize(&format!("{AGENTS_MD}\n\n")), AGENTS_MD);
    assert_eq!(normalize(AGENTS_MD), AGENTS_MD);
}

#[test]
fn gives_settings_the_file_escadre_writes_for_what_they_hold() {
    let expected = text(&example(), ".pi/settings.json");
    for variant in [
        "{\n    \"defaultTools\": [\"+write\", \"+read\", \"+edit\", \"+bash\"],\n    \"defaultModel\": \"claude-opus-4-6\",\n    \"defaultProvider\": \"anthropic\"\n}",
        r#"{"defaultModel":"claude-opus-4-6","defaultProvider":"anthropic","defaultTools":["+bash","+bash","+read","+edit","+write"]}"#,
    ] {
        assert_eq!(settings(variant), expected, "{variant}");
        assert_eq!(settings(&expected), expected);
    }
    assert_eq!(
        settings(r#"{"defaultModel": "o3", "defaultProvider": "openai"}"#),
        "{\n  \"defaultProvider\": \"openai\",\n  \"defaultModel\": \"o3\"\n}\n",
        "an absent value stays absent"
    );
}

#[test]
fn gives_servers_the_file_escadre_writes_for_what_they_hold() {
    let expected = text(&example(), ".pi/mcp.json");
    let variant = r#"{"mcpServers":{"github":{"toolExposure":{"merge_pull_request":"hidden"},"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"},"args":["-y","@modelcontextprotocol/server-github"],"command":"npx"},"docs":{"headers":{"Authorization":"Bearer ${DOCS_TOKEN}"},"url":"https://mcp.example.com/mcp"}}}"#;
    assert_eq!(
        servers(variant),
        expected,
        "keys reordered, other indentation, no trailing newline"
    );
    assert_eq!(servers(&expected), expected);
}

#[test]
fn orders_tool_exposure_as_the_rights_write_it() {
    let agent = AgentSpec {
        tools: vec![github()],
        ..bare(runs(
            &["github.get_pull_request"],
            &[],
            &["github.*", "github.merge_pull_request"],
        ))
    };
    let expected = text(&agent, ".pi/mcp.json");
    let variant = "{\n\t\"mcpServers\": {\n\t\t\"github\": {\n\t\t\t\"exposure\": \"hidden\",\n\t\t\t\"toolExposure\": {\"merge_pull_request\": \"hidden\", \"get_pull_request\": \"codemode\"},\n\t\t\t\"command\": \"npx\",\n\t\t\t\"args\": [\"-y\", \"@modelcontextprotocol/server-github\"],\n\t\t\t\"env\": {\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${GITHUB_TOKEN}\"}\n\t\t}\n\t}\n}";
    assert_eq!(
        servers(variant),
        expected,
        "codemode tools first, then hidden ones"
    );
}

#[test]
fn drops_what_escadre_leaves_out_of_a_server() {
    assert_eq!(
        servers(
            r#"{"mcpServers": {"x": {"args": [], "command": "x-mcp", "env": {}, "toolExposure": {}}}}"#
        ),
        "{\n  \"mcpServers\": {\n    \"x\": {\n      \"command\": \"x-mcp\"\n    }\n  }\n}\n",
        "empty lists and maps go"
    );
    assert_eq!(
        servers(
            r#"{"mcpServers": {"x": {"enabled": false, "env": {"X_TOKEN": "${X_TOKEN}"}, "command": "x-mcp"}}}"#
        ),
        "{\n  \"mcpServers\": {\n    \"x\": {\n      \"command\": \"x-mcp\",\n      \"enabled\": false\n    }\n  }\n}\n",
        "a server that is off is written without env"
    );
}

#[test]
fn keeps_what_the_model_doesn_t_hold_as_a_difference() {
    for text in [
        "{\"defaultTools\": [\"+bash\", \"+grep\"]}",
        "{\"defaultTools\": [\"+bash\", \"+edit\"]}",
        "{\"defaultTools\": [\"-bash\"]}",
        "{\"defaultTools\": [\"read\"]}",
        "{\"defaultTools\": []}",
        "{\"defaultModel\": \"claude-opus-4-6\"}",
        "{\"defaultProvider\": \"openrouter/anthropic\", \"defaultModel\": \"claude\"}",
        "{\"defaultProvider\": \"\", \"defaultModel\": \"claude\"}",
        "{\"defaultProvider\": \"anthropic\", \"defaultModel\": 4}",
        "{\"defaultTools\": [\"+bash\"], \"compaction\": {}}",
        "{}",
        "[\"+bash\"]",
        "{\"defaultTools\": [\"+bash\"]",
    ] {
        assert_eq!(settings(text), text, "{text}");
    }
    for text in [
        r#"{"mcpServers": {"x": {"command": "x", "cwd": "/srv"}}}"#,
        r#"{"mcpServers": {"x": {"command": "x", "type": "stdio"}}}"#,
        r#"{"mcpServers": {"x": {"command": "x", "enabled": true}}}"#,
        r#"{"mcpServers": {"x": {"command": "x", "exposure": "hidden"}}}"#,
        r#"{"mcpServers": {"x": {"command": "x", "toolExposure": {"a_*": "hidden"}}}}"#,
        r#"{"mcpServers": {"x": {"command": "x", "toolExposure": {"a": "codemode"}}}}"#,
        r#"{"mcpServers": {"x": {"command": "x", "env": {"X_TOKEN": "literal"}}}}"#,
        r#"{"mcpServers": {"x": {"command": "x", "env": {"X": "!cat token"}}}}"#,
        r#"{"mcpServers": {"X": {"command": "x"}}}"#,
        r#"{"mcpServers": {"x": {"enabled": false}}}"#,
        r#"{"mcpServers": {}, "autoEnableCodemode": false}"#,
        r#"{"mcpServers": {}}"#,
        r#"{"mcpServers": {"x": {"command": "x"}"#,
    ] {
        assert_eq!(servers(text), text, "{text}");
    }
}

#[test]
fn leaves_skill_files_and_other_ids_as_they_are() {
    for label in [
        ".pi/skills/code-review/SKILL.md",
        ".pi/skills/code-review/AGENTS.md",
        ".pi/skills/code-review/.pi/settings.json",
    ] {
        assert_eq!(Pi.normalize(&id(label), "{ }").unwrap(), "{ }", "{label}");
    }
    assert_eq!(Pi.normalize("file:/w/CLAUDE.md", "x").unwrap(), "x");
}
