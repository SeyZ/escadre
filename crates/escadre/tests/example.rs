use std::path::{Path, PathBuf};

use assert_cmd::Command;
use predicates::str::contains;
use tempfile::TempDir;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn escadre(home: &TempDir) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_escadre"));
    cmd.env("HOME", home.path())
        .env("NO_COLOR", "1")
        .env_remove("CLAUDE_CONFIG_DIR")
        .env_remove("CODEX_HOME");
    cmd
}

#[test]
fn keeps_the_example_valid() {
    let home = TempDir::new().unwrap();
    let config = repo().join("examples/basic/escadre.yaml");
    escadre(&home)
        .arg("validate")
        .arg("--config")
        .arg(&config)
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    escadre(&home)
        .arg("plan")
        .arg("--config")
        .arg(&config)
        .assert()
        .code(0)
        .stdout(contains("  + reviewer  claude-code  create\n"));
}

#[test]
fn keeps_the_readme_getting_started_config_valid() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let start = readme.find("```yaml\n").expect("README has a yaml block") + "```yaml\n".len();
    let yaml = &readme[start..start + readme[start..].find("```").unwrap()];
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("escadre.yaml");
    std::fs::write(&path, yaml).unwrap();
    assert_eq!(
        escadre_core::load_config(&path, "escadre.yaml").diagnostics,
        vec![]
    );
}

#[test]
fn keeps_the_example_state_out_of_git() {
    let ignore =
        std::fs::read_to_string(repo().join("examples/basic/.gitignore")).unwrap_or_default();
    assert!(
        ignore.lines().any(|line| line == ".escadre/"),
        "examples/basic/.gitignore should list .escadre/"
    );
}

/// The first yaml block after `heading` in the README.
fn readme_yaml(readme: &str, heading: &str) -> String {
    let section = &readme[readme.find(heading).expect("README has the section")..];
    let start = section
        .find("```yaml\n")
        .expect("the section has a yaml block")
        + "```yaml\n".len();
    section[start..start + section[start..].find("```").unwrap()].to_string()
}

#[test]
fn keeps_the_readme_fleet_example_valid() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("escadre.yaml");
    std::fs::write(&path, readme_yaml(&readme, "## Deploying to Machines")).unwrap();
    let loaded = escadre_core::load_config(&path, "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![]);
    let raw = loaded.config.unwrap().raw;
    assert_eq!(
        raw.targets["ci"].hosts,
        ["ci-1.internal", "deploy@ci-2.internal:2222"]
    );
    let reviewer = &raw.agents["reviewer"];
    assert_eq!(reviewer.on.as_deref(), Some("ci"));
    assert_eq!(reviewer.workspace.as_deref(), Some("~/agents/reviewer"));
    assert!(readme.contains("npx escadre plan --json"));
    assert!(
        readme.contains(
            "If a host is gone for good, remove its resources from `.escadre/state.json`"
        )
    );
    assert!(
        !readme.contains('\u{2014}'),
        "the README never uses em dashes"
    );
}
