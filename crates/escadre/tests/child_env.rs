//! No child process gets an API key (M6 spec §3.6), `claude-managed-agents` ships built in, and
//! no CLI test can reach the real API (M6 spec §10).

mod common;

use std::path::PathBuf;

use common::{Fleet, project_with};
use tempfile::TempDir;

/// The example plugin, built by `cargo test` next to this test's binary.
fn example_plugin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let plugin = exe
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples/escadre-provider-example");
    assert!(
        plugin.is_file(),
        "{} is missing: run `cargo test -p escadre` (it builds examples)",
        plugin.display()
    );
    plugin
}

const CONFIG: &str = "targets:\n  ci:\n    hosts: [ci-1.internal]\n  prod:\n    api_key: ${PROD_ANTHROPIC_API_KEY}\nagents:\n  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n  helper:\n    provider: example\n    workspace: ./helper\n    role: ./reviewer.md\n";

/// A state whose `old` agent lives in the account of `LEGACY_ANTHROPIC_API_KEY`.
const STATE: &str = r#"{
  "version": 1,
  "agents": {
    "old": {
      "provider": "claude-managed-agents",
      "rights": { "allow": [], "ask": [], "deny": [] },
      "resources": {
        "api://LEGACY_ANTHROPIC_API_KEY/claude-managed-agents://agents/old": {
          "label": "agents/old",
          "account": "LEGACY_ANTHROPIC_API_KEY",
          "hash": "sha256-x"
        }
      }
    }
  }
}
"#;

/// A target's key, both default names and a key only state records: obviously fake.
const KEYS: [(&str, &str); 4] = [
    ("ANTHROPIC_API_KEY", "sk-ant-canary-5e1b7c"),
    ("PROD_ANTHROPIC_API_KEY", "sk-ant-prod-0a1b2c"),
    ("LEGACY_ANTHROPIC_API_KEY", "sk-ant-legacy-6f7a8b"),
    ("ANTHROPIC_AUTH_TOKEN", "sk-ant-token-3d4e5f"),
];

/// The names of the variables in `env`, one `NAME=value` line each.
fn names(env: &str) -> Vec<&str> {
    env.lines()
        .filter_map(|line| Some(line.split_once('=')?.0))
        .collect()
}

#[test]
fn hides_api_keys_from_ssh_and_plugins() {
    let f = Fleet::new(CONFIG);
    std::fs::create_dir_all(f.project.path(".escadre")).unwrap();
    std::fs::write(f.project.path(".escadre/state.json"), STATE).unwrap();
    // The plugin writes its environment, then does its job.
    let logs = TempDir::new().unwrap();
    let plugin_log = logs.path().join("plugin.env");
    f.install(
        "escadre-provider-example",
        &format!(
            "#!/bin/sh\nenv >> '{}'\nexec '{}' \"$@\"\n",
            plugin_log.display(),
            example_plugin().display()
        ),
    );
    // `output`, not `assert`: a failing assert would print the command's environment, keys
    // included.
    let out = f
        .escadre()
        .env("KEPT_VARIABLE", "still-here")
        .envs(KEYS)
        .arg("plan")
        .output()
        .unwrap();
    let (stdout, stderr) = (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    );
    common::sweep::assert_no_canary(&KEYS, "stdout", &stdout);
    common::sweep::assert_no_canary(&KEYS, "stderr", &stderr);
    assert_eq!(out.status.code(), Some(0), "{stderr}");
    assert!(
        stdout.contains("  + helper    example                create\n")
            && stdout.contains("  - old       claude-managed-agents  destroy\n"),
        "{stdout}"
    );
    // `ssh` keeps the rest of the environment: only the keys go.
    let ssh = f.env_log();
    assert!(
        ssh.contains("KEPT_VARIABLE=still-here\n"),
        "ssh logs its environment"
    );
    let given = names(&ssh);
    for (name, _) in KEYS {
        assert!(!given.contains(&name), "ssh got {name}");
    }
    common::sweep::assert_no_canary(&KEYS, "ssh's environment", &ssh);
    // A plugin starts with `PATH` only (DECISIONS 40): it gets what it declares in each request.
    let plugin = std::fs::read_to_string(&plugin_log).unwrap();
    let given = names(&plugin);
    assert!(given.contains(&"PATH"), "the plugin logs its environment");
    for name in ["KEPT_VARIABLE", "HOME", "GITHUB_TOKEN"]
        .into_iter()
        .chain(KEYS.map(|(name, _)| name))
    {
        assert!(!given.contains(&name), "the plugin got {name}");
    }
    common::sweep::assert_no_canary(&KEYS, "the plugin's environment", &plugin);
}

#[test]
fn ships_claude_managed_agents_as_a_built_in_provider() {
    let p = project_with(
        "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./reviewer.md\n",
    );
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n")
        .stderr("");
    let long = project_with(
        "agents:\n  researcher:\n    provider: \"@escadre/claude-managed-agents\"\n    model: opus\n    role: ./reviewer.md\n",
    );
    long.escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stderr("  ✕ researcher: claude-managed-agents needs a model id like claude-opus-5-5, not \"opus\"  escadre.yaml:4:5\n    → use a full model id\n");
}

#[test]
fn keeps_cli_tests_on_a_closed_loopback_port() {
    let p = project_with(
        "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./reviewer.md\n",
    );
    // The client refuses every host but 127.0.0.1 and [::1] (DECISIONS 65)...
    assert!(
        p.escadre().get_envs().any(|(name, value)| {
            name == "ESCADRE_TEST_LOOPBACK_ONLY" && value.is_some_and(|v| v == "1")
        }),
        "CLI tests run loopback-only"
    );
    // ...and an API agent whose test starts no fake server reaches a closed port.
    let key = [("ANTHROPIC_API_KEY", "sk-ant-canary-5e1b7c")];
    let out = p.escadre().envs(key).arg("plan").output().unwrap();
    let (stdout, stderr) = (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    );
    common::sweep::assert_no_canary(&key, "stdout", &stdout);
    common::sweep::assert_no_canary(&key, "stderr", &stderr);
    assert_eq!((out.status.code(), stdout.as_str()), (Some(1), ""));
    assert!(
        stderr.starts_with("  ✕ researcher: can't reach http://127.0.0.1:9: ")
            && stderr.ends_with(
                "\n    → check your network connection, and ESCADRE_ANTHROPIC_BASE_URL if you set it\n"
            ),
        "{stderr}"
    );
}
