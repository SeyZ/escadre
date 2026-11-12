mod common;

use std::path::{Path, PathBuf};

use common::Project;
use predicates::str::contains;
use tempfile::TempDir;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn keeps_the_example_valid() {
    // Run from an empty directory with a fresh home and a cleared environment.
    let p = Project {
        dir: TempDir::new().unwrap(),
        home: TempDir::new().unwrap(),
    };
    let config = repo().join("examples/basic/escadre.yaml");
    p.escadre()
        .arg("validate")
        .arg("--config")
        .arg(&config)
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    p.escadre()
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

/// The text of the first ``` block after `marker`, without its first line (`$ npx escadre plan`).
fn readme_output(readme: &str, marker: &str) -> String {
    let after = &readme[readme.find(marker).expect("README has the marker")..];
    let start = after
        .find("```\n$ npx escadre plan\n")
        .expect("an output block")
        + "```\n$ npx escadre plan\n".len();
    let output = &after[start..];
    let end = output.find("```").unwrap();
    output[..end].to_string()
}

#[test]
fn keeps_the_readme_provider_switch_true() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let p = Project {
        dir: TempDir::new().unwrap(),
        home: TempDir::new().unwrap(),
    };
    let dir = &p.dir;
    let config = dir.path().join("escadre.yaml");
    std::fs::create_dir_all(dir.path().join("roles")).unwrap();
    std::fs::create_dir_all(dir.path().join("skills/code-review")).unwrap();
    std::fs::write(
        dir.path().join("roles/reviewer.md"),
        "Review pull requests.\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("skills/code-review/SKILL.md"),
        "# Code review\n",
    )
    .unwrap();
    let yaml = readme_yaml(&readme, "## Getting Started");
    std::fs::write(&config, &yaml).unwrap();
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.args(args);
        cmd
    };
    run(&["apply", "--yes"]).assert().code(0).stderr("");

    let switched = yaml.replace("provider: claude-code", "provider: codex");
    std::fs::write(&config, &switched).unwrap();
    run(&["plan"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(readme_output(&readme, "## Switching Providers"));

    let asking = switched.replace("      deny: [shell]\n", "").replace(
        "ask: [github.add_issue_comment]",
        "ask: [github.add_issue_comment, shell]",
    );
    std::fs::write(&config, asking).unwrap();
    run(&["plan"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(readme_output(
            &readme,
            "If your Codex agent lists `shell` under `ask`",
        ));

    assert!(readme.contains("| Claude Code | `@escadre/claude-code` | Available |"));
    assert!(readme.contains("| Codex | `@escadre/codex` | Available |"));
    assert!(readme.contains("provider: \"@escadre/codex\""));
}

#[test]
fn keeps_the_readme_channels_example_valid() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let p = Project {
        dir: TempDir::new().unwrap(),
        home: TempDir::new().unwrap(),
    };
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/support.md"), "Answer.\n").unwrap();
    let config = p.path("escadre.yaml");
    std::fs::write(&config, readme_yaml(&readme, "## Channels")).unwrap();
    p.escadre()
        .arg("validate")
        .arg("--config")
        .arg(&config)
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    assert!(readme.contains("```bash\nnpx escadre apply --handover\n```"));
    assert!(readme.contains("| OpenClaw | `@escadre/openclaw` | Available |"));
    assert!(readme.contains("```json\n{ \"agents\": { \"ownership\": \"explicit\" } }\n```"));
    assert!(readme.contains("\n### Secrets\n"));
    assert!(
        !readme.contains('\u{2014}'),
        "the README never uses em dashes"
    );
}

#[test]
fn keeps_the_readme_budget_example_true() {
    // The README's channels example with a budget, which openclaw can't keep.
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let p = Project {
        dir: TempDir::new().unwrap(),
        home: TempDir::new().unwrap(),
    };
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/support.md"), "Answer.\n").unwrap();
    let yaml = readme_yaml(&readme, "## Channels") + "    budget: 50usd/month\n";
    std::fs::write(p.path("escadre.yaml"), yaml).unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr(readme_output(&readme, "Nothing is dropped silently."));
}
