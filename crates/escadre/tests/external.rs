mod common;

use std::path::PathBuf;

use common::Project;
use predicates::str::contains;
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

/// A project with agents `a` and `b` on the `example` provider, and a `PATH` holding only the plugin.
fn plugin_project() -> (Project, TempDir) {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("role.md"), "Be helpful.\n").unwrap();
    let agent = |name: &str| {
        format!("  {name}:\n    provider: example\n    workspace: ./{name}\n    role: ./role.md\n")
    };
    std::fs::write(
        dir.path().join("escadre.yaml"),
        format!("agents:\n{}{}", agent("a"), agent("b")),
    )
    .unwrap();
    let bin = TempDir::new().unwrap();
    std::fs::copy(
        example_plugin(),
        bin.path().join("escadre-provider-example"),
    )
    .unwrap();
    (
        Project {
            dir,
            home: TempDir::new().unwrap(),
        },
        bin,
    )
}

#[test]
fn runs_community_providers_from_path() {
    let (p, bin) = plugin_project();
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.env("PATH", bin.path()).args(args);
        cmd
    };
    run(&["validate"])
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (2 agents)\n");
    run(&["apply", "--yes"]).assert().code(0).stdout(contains(
        "  ✓ a  example  created\n  ✓ b  example  created\n",
    ));
    assert_eq!(p.read("a/AGENT.md"), "Be helpful.\n");
    run(&["plan"])
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    std::fs::write(p.path("b/AGENT.md"), "edited\n").unwrap();
    run(&["drift"])
        .assert()
        .code(2)
        .stdout(contains("  ~ b  AGENT.md  changed outside Escadre"));
    run(&["destroy", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  Done. 2 destroyed."));
    assert!(!p.path("a/AGENT.md").exists());
}

#[test]
fn shows_community_provider_diagnostics_with_locations() {
    let (p, bin) = plugin_project();
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  a:\n    provider: example\n    role: ./role.md\n",
    )
    .unwrap();
    p.escadre()
        .env("PATH", bin.path())
        .arg("validate")
        .assert()
        .code(1)
        .stderr(
            "  ✕ a: example needs a workspace  escadre.yaml:2:3\n    → add workspace: ./agents/a\n",
        );
}

#[cfg(unix)]
#[test]
fn starts_each_community_provider_once_per_command() {
    use std::os::unix::fs::PermissionsExt;
    let (p, bin) = plugin_project();
    let log = p.path("starts.log");
    let wrapper = bin.path().join("escadre-provider-example");
    let real = bin.path().join("real-plugin");
    std::fs::rename(&wrapper, &real).unwrap();
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho started >> '{}'\nexec '{}'\n",
            log.display(),
            real.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.escadre()
        .env("PATH", bin.path())
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "started\n");
}

#[test]
fn still_names_unknown_providers() {
    let (p, bin) = plugin_project();
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  a:\n    provider: nope\n    role: ./role.md\n",
    )
    .unwrap();
    p.escadre()
        .env("PATH", bin.path())
        .arg("validate")
        .assert()
        .code(1)
        .stderr("  ✕ a: unknown provider \"nope\"  escadre.yaml:3:5\n    → available providers: claude-code, codex\n");
}

#[test]
fn rejects_names_longer_than_63_characters() {
    let (p, bin) = plugin_project();
    let long = "a".repeat(64);
    std::fs::write(
        p.path("escadre.yaml"),
        format!("agents:\n  a:\n    provider: {long}\n    role: ./role.md\n"),
    )
    .unwrap();
    p.escadre()
        .env("PATH", bin.path())
        .arg("validate")
        .assert()
        .code(1)
        .stderr(format!("  ✕ a: unknown provider \"{long}\"  escadre.yaml:3:5\n    → available providers: claude-code, codex\n"));
}

#[test]
fn ignores_relative_path_entries() {
    let (p, _bin) = plugin_project();
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  a:\n    provider: fake\n    role: ./role.md\n",
    )
    .unwrap();
    let path = std::ffi::OsString::from("relative");
    p.escadre()
        .env("PATH", &path)
        .arg("validate")
        .assert()
        .code(1)
        .stderr("  ✕ a: unknown provider \"fake\"  escadre.yaml:3:5\n    → available providers: claude-code, codex\n");
}
