mod common;

use common::{config_path, write_config, write_fixture};
use escadre_core::{LoadOutcome, config_json_schema, find_config, load_config};
use escadre_provider::{Diagnostic, Location};

const BASE: &str =
    "agents:\n  reviewer:\n    provider: claude-code\n    role: ./roles/reviewer.md\n";

fn load(source: &str) -> LoadOutcome {
    let dir = write_config(source, &[]);
    load_config(&config_path(&dir), "escadre.yaml")
}

fn at(line: usize, col: usize) -> Location {
    Location {
        file: "escadre.yaml".into(),
        line,
        col,
    }
}

#[test]
fn loads_a_valid_config() {
    let out = load(BASE);
    assert_eq!(out.diagnostics, vec![]);
    let config = out.config.unwrap();
    assert_eq!(config.raw.agents["reviewer"].provider, "claude-code");
    assert_eq!(config.raw.agents["reviewer"].role, "./roles/reviewer.md");
    assert_eq!(config.raw.version, None);
}

#[test]
fn reports_a_missing_file() {
    let dir = write_fixture(&[]);
    let out = load_config(&config_path(&dir), "escadre.yaml");
    assert!(out.config.is_none());
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "config/not-found",
                "can't find escadre.yaml here or in any parent directory"
            )
            .with_fix("create it, or pass --config <path>")
        ]
    );
}

#[test]
fn finds_the_config_in_a_parent_directory() {
    let dir = write_fixture(&[("escadre.yaml", BASE), ("agents/reviewer/notes.md", "x")]);
    assert_eq!(
        find_config(&dir.path().join("agents/reviewer")),
        Some(config_path(&dir))
    );
    let empty = write_fixture(&[]);
    assert_eq!(find_config(empty.path()), None);
}

#[test]
fn reports_yaml_syntax_errors_with_a_location() {
    assert_eq!(
        load("agents:\n  reviewer: [\n").diagnostics,
        vec![
            Diagnostic::error(
                "config/syntax",
                "while parsing a node, did not find expected node content"
            )
            .with_location(at(3, 1))
        ]
    );
}

#[test]
fn suggests_quoting_a_value_that_starts_with_an_at_sign() {
    let syntax = |line, col, fix: &str| {
        vec![
            Diagnostic::error("config/syntax", "unexpected character: `@'")
                .with_fix(fix)
                .with_location(at(line, col)),
        ]
    };
    assert_eq!(
        load("agents:\n  reviewer:\n    provider: @escadre/codex\n").diagnostics,
        syntax(3, 15, "quote it: provider: \"@escadre/codex\"")
    );
    assert_eq!(
        load("agents:\n  reviewer:\n    provider:   @escadre/codex  # mine\n").diagnostics,
        syntax(3, 17, "quote it: provider: \"@escadre/codex\"")
    );
    assert_eq!(
        load("tools:\n  github:\n    args: [-y, @modelcontextprotocol/server-github]\n")
            .diagnostics,
        syntax(3, 16, "quote it: \"@modelcontextprotocol/server-github\"")
    );
}

#[test]
fn rejects_duplicate_keys_and_multiple_documents() {
    assert_eq!(
        load(&format!("{BASE}    role: ./other.md\n")).diagnostics,
        vec![
            Diagnostic::error("config/duplicate-key", "duplicate key \"role\"")
                .with_location(at(5, 5))
        ]
    );
    assert_eq!(
        load(&format!("{BASE}---\nagents: {{}}\n")).diagnostics,
        vec![
            Diagnostic::error(
                "config/multiple-documents",
                "escadre.yaml must contain a single document"
            )
            .with_fix("remove the extra --- separators")
            .with_location(at(5, 1))
        ]
    );
}

#[test]
fn refuses_a_newer_format_version() {
    assert_eq!(
        load(&format!("version: 2\n{BASE}    rigths: {{}}\n")).diagnostics,
        vec![
            Diagnostic::error(
                "config/version",
                "escadre.yaml uses format version 2, this escadre supports 1"
            )
            .with_fix("upgrade escadre")
            .with_path(vec!["version".into()])
            .with_location(at(1, 1))
        ]
    );
    assert_eq!(load(&format!("version: 1\n{BASE}")).diagnostics, vec![]);
}

#[test]
fn flags_unknown_keys_and_suggests_the_closest_one() {
    assert_eq!(
        load(&format!("{BASE}    rigths:\n      allow: [shell]\n")).diagnostics,
        vec![
            Diagnostic::error("config/unknown-key", "unknown key \"rigths\"")
                .with_fix("did you mean \"rights\"?")
                .with_agent("reviewer")
                .with_path(vec!["agents".into(), "reviewer".into(), "rigths".into()])
                .with_location(at(5, 5))
        ]
    );
    assert_eq!(
        load(&format!("channels: {{}}\n{BASE}")).diagnostics[0].fix,
        None
    );
}

#[test]
fn explains_wrong_types_in_plain_words() {
    let out = load(&format!("{BASE}    skills: ./skills/x\n"));
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "config/wrong-type",
                "agents.reviewer.skills should be a list"
            )
            .with_agent("reviewer")
            .with_path(vec!["agents".into(), "reviewer".into(), "skills".into()])
            .with_location(at(5, 5))
        ]
    );
    let messages = |source: &str| {
        load(source)
            .diagnostics
            .into_iter()
            .map(|d| d.message)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        messages("version: \"1\"\nagents: {}\n"),
        ["version should be a number"]
    );
    assert_eq!(
        messages("version: 1.5\nagents: {}\n"),
        ["version should be a whole number"]
    );
    assert_eq!(messages("agents: []\n"), ["agents should be a map"]);
    assert_eq!(
        messages(&format!("{BASE}    model: 4\n")),
        ["agents.reviewer.model should be a string"]
    );
    assert_eq!(
        messages(&format!("{BASE}    tools: [github, 3]\n")),
        ["agents.reviewer.tools[1] should be a string"]
    );
}

#[test]
fn names_missing_keys() {
    assert_eq!(
        load("agents:\n  reviewer:\n    provider: claude-code\n").diagnostics,
        vec![
            Diagnostic::error("config/missing-key", "agents.reviewer is missing \"role\"")
                .with_agent("reviewer")
                .with_path(vec!["agents".into(), "reviewer".into()])
                .with_location(at(2, 3))
        ]
    );
    assert_eq!(
        load("").diagnostics[0].message,
        "escadre.yaml is missing \"agents\""
    );
}

#[test]
fn locates_paths_and_falls_back_to_the_nearest_ancestor() {
    let out = load(&format!("{BASE}    skills:\n      - ./a\n      - ./b\n"));
    let config = out.config.unwrap();
    let path = |segments: &[&str]| segments.iter().map(|s| (*s).into()).collect::<Vec<_>>();
    assert_eq!(
        config.locate(&path(&["agents", "reviewer", "role"])),
        at(4, 5)
    );
    let mut item = path(&["agents", "reviewer", "skills"]);
    item.push(1.into());
    assert_eq!(config.locate(&item), at(7, 9));
    assert_eq!(
        config.locate(&path(&["agents", "reviewer", "budget"])),
        at(2, 3)
    );
    assert_eq!(config.locate(&[]), at(1, 1));
}

#[test]
fn exports_a_strict_json_schema() {
    let schema = config_json_schema();
    assert_eq!(
        schema["$schema"],
        "https://json-schema.org/draft/2020-12/schema"
    );
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["required"], serde_json::json!(["agents"]));
    let keys: Vec<&String> = schema["properties"].as_object().unwrap().keys().collect();
    assert_eq!(keys, ["version", "targets", "tools", "agents"]);
    assert_eq!(
        schema["properties"]["agents"]["additionalProperties"]["additionalProperties"],
        false
    );
}

#[test]
fn orders_targets_and_the_on_key_in_the_schema() {
    let schema = config_json_schema();
    let keys = |value: &serde_json::Value| -> Vec<String> {
        value["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    assert_eq!(keys(&schema), ["version", "targets", "tools", "agents"]);
    let target = &schema["properties"]["targets"]["additionalProperties"];
    assert_eq!(keys(target), ["hosts", "user", "port", "identity"]);
    assert_eq!(target["required"], serde_json::json!(["hosts"]));
    assert_eq!(
        target["properties"]["user"],
        serde_json::json!({ "type": "string", "pattern": "^[a-z_][a-z0-9_.-]{0,31}$" })
    );
    let agent = &schema["properties"]["agents"]["additionalProperties"];
    assert_eq!(keys(agent)[..3], ["provider", "on", "role"]);
}

#[test]
fn suggests_target_keys_and_checks_target_types() {
    let target = |body: &str| load(&format!("targets:\n  ci:\n{body}{BASE}")).diagnostics;
    assert_eq!(
        target("    hots: [x]\n"),
        vec![
            Diagnostic::error("config/unknown-key", "unknown key \"hots\"")
                .with_fix("did you mean \"hosts\"?")
                .with_path(vec!["targets".into(), "ci".into(), "hots".into()])
                .with_location(at(3, 5)),
            Diagnostic::error("config/missing-key", "targets.ci is missing \"hosts\"")
                .with_path(vec!["targets".into(), "ci".into()])
                .with_location(at(2, 3)),
        ]
    );
    assert_eq!(
        target("    hosts: [x]\n    user: Deploy\n"),
        vec![
            Diagnostic::error("config/invalid", "\"Deploy\" isn't a valid user name")
                .with_fix("start with a lowercase letter or _, then use lowercase letters, digits, _, . or -")
                .with_path(vec!["targets".into(), "ci".into(), "user".into()])
                .with_location(at(4, 5))
        ]
    );
    let messages = |source: &str| -> Vec<String> {
        load(source)
            .diagnostics
            .into_iter()
            .map(|d| d.message)
            .collect()
    };
    assert_eq!(
        messages(&format!(
            "targets:\n  ci:\n    hosts: x\n    port: \"22\"\n{BASE}"
        )),
        [
            "targets.ci.hosts should be a list",
            "targets.ci.port should be a number"
        ]
    );
    assert_eq!(
        messages(&format!(
            "targets:\n  ci:\n    hosts: [x]\n    port: 22.5\n{BASE}"
        )),
        ["targets.ci.port should be a whole number"]
    );
    let on = load(&format!("{BASE}    on: 3\n")).diagnostics;
    assert_eq!(on[0].message, "agents.reviewer.on should be a string");
    assert_eq!(on[0].agent.as_deref(), Some("reviewer"));
}
