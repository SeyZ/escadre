//! Normal forms, for `import` only (M8 spec §6.9, M7 spec §4): the instruction rule for
//! `AGENTS.md`, the model rule for `opencode.json` (§6.3's keys with the values Escadre writes,
//! read as JSON5), and the text as it is for everything else.

mod common;

use common::*;
use escadre_opencode::Opencode;
use escadre_provider::Provider;

fn normalize(label: &str, text: &str) -> String {
    Opencode.normalize(&id(label), text).unwrap()
}

#[test]
fn gives_agents_md_the_instruction_rule() {
    for text in [
        AGENTS_MD,
        "You review pull requests.",
        "You review pull requests.\n\n\n",
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\nYou review pull requests.",
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n\n",
    ] {
        assert_eq!(normalize("AGENTS.md", text), AGENTS_MD, "{text:?}");
    }
    assert_eq!(
        normalize("AGENTS.md", "You review code.\n"),
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review code.\n",
        "another body stays another body"
    );
}

#[test]
fn gives_opencode_json_escadre_s_key_order_and_layout() {
    let rendered = config(&example());
    assert_eq!(normalize("opencode.json", &rendered), rendered);
    for (case, text) in [
        (
            "reordered keys, other indentation, no final newline",
            REORDERED,
        ),
        ("comments, trailing commas, harmless rule order", COMMENTED),
        ("no final newline", rendered.trim_end()),
    ] {
        assert_eq!(normalize("opencode.json", text), rendered, "{case}");
        assert_eq!(
            normalize("opencode.json", &normalize("opencode.json", text)),
            rendered,
            "{case}, twice"
        );
    }
    let minimal = config(&reviewer());
    let compact: serde_json::Value = serde_json::from_str(&minimal).unwrap();
    assert_eq!(
        normalize("opencode.json", &compact.to_string()),
        minimal,
        "one line"
    );
}

#[test]
fn keeps_rules_whose_order_matters_as_a_difference() {
    // A server's rule before its `<tool>_*` loses to it, so moving it after would change what
    // applies.
    for text in [
        r#"{"permission": {"github_get_pull_request": "allow", "github_*": "ask"}}"#,
        r#"{"permission": {"github_x": "deny", "bash": "ask", "github_*": "allow"}}"#,
        r#"{"permission": {"docs_*": "ask", "github_x": "deny", "github_*": "ask"}}"#,
    ] {
        assert_eq!(normalize("opencode.json", text), text, "{text}");
    }
}

#[test]
fn keeps_what_the_model_doesnt_hold_as_a_difference() {
    for text in [
        r#"{"theme": "dark"}"#,
        r#"{"$schema": "https://opencode.ai/config.json#v2"}"#,
        r#"{"default_agent": 1}"#,
        r#"{"agent": {"reviewer": {"mode": "all"}}}"#,
        r#"{"agent": {"reviewer": {"description": "Reviews."}}}"#,
        r#"{"agent": {"reviewer": {"mode": "primary", "temperature": 0.2}}}"#,
        r#"{"agent": {"reviewer": "primary"}}"#,
        r#"{"agent": ["reviewer"]}"#,
        r#"{"permission": {"bash": {"git *": "allow"}}}"#,
        r#"{"permission": {"bash": "never"}}"#,
        r#"{"permission": {"question": "deny"}}"#,
        r#"{"permission": {"external_directory": "ask"}}"#,
        r#"{"permission": {"github_get_*": "ask"}}"#,
        r#"{"permission": {"*": "ask"}}"#,
        r#"{"permission": {"git*_x": "ask"}}"#,
        r#"{"permission": "ask"}"#,
        r#"{"mcp": {"github": {"type": "local", "command": ["npx"], "enabled": true}}}"#,
        r#"{"mcp": {"github": {"type": "local", "command": "npx"}}}"#,
        r#"{"mcp": {"github": {"type": "local", "command": []}}}"#,
        r#"{"mcp": {"github": {"type": "local", "command": ["npx"], "environment": {"A": 1}}}}"#,
        r#"{"mcp": {"docs": {"type": "sse", "url": "https://x"}}}"#,
        r#"{"mcp": {"docs": {"type": "remote", "url": "https://x", "headers": ["a"]}}}"#,
        r#"{"mcp": {"docs": {"enabled": false}}}"#,
        r#"{"mcp": ["docs"]}"#,
        "{\n  \"agent\": ,\n}",
        "[\"reviewer\"]",
    ] {
        assert_eq!(normalize("opencode.json", text), text, "{text}");
    }
}

#[test]
fn keeps_absent_values_absent_and_drops_empty_objects() {
    assert_eq!(
        normalize(
            "opencode.json",
            r#"{"mcp": {"a": {"environment": {}, "command": ["a"], "type": "local"}}, "permission": {}, "default_agent": "x"}"#
        ),
        "{\n  \"default_agent\": \"x\",\n  \"mcp\": {\n    \"a\": {\n      \"type\": \"local\",\n      \"command\": [\n        \"a\"\n      ]\n    }\n  }\n}\n"
    );
    assert_eq!(normalize("opencode.json", " \n"), "{}\n");
}

#[test]
fn leaves_skill_files_and_other_ids_as_they_are() {
    for label in [
        ".opencode/skills/code-review/SKILL.md",
        ".opencode/skills/code-review/notes.json",
        "opencode.jsonc",
    ] {
        for text in ["You review.", " {\"a\" : 1}"] {
            assert_eq!(normalize(label, text), text, "{label}");
        }
    }
}
