//! The provider guide (`docs/providers.md`) end to end: its `escadre.yaml`, its role file and its
//! `notes` plugin (`crates/escadre-provider/examples/minimal_plugin.rs`, built by `cargo test` as
//! this package's `escadre-provider-notes` example) give the output the guide shows.

mod common;

use std::path::PathBuf;

use common::Project;
use tempfile::TempDir;

fn guide() -> String {
    std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/providers.md"
    ))
    .unwrap()
}

/// The body of each ```` ```lang ```` block in `markdown`, in order.
fn blocks(markdown: &str, lang: &str) -> Vec<String> {
    let open = format!("```{lang}");
    let mut found = Vec::new();
    let mut current: Option<String> = None;
    for line in markdown.lines() {
        match current.as_mut() {
            None if line == open => current = Some(String::new()),
            None => {}
            Some(_) if line == "```" => found.push(current.take().unwrap()),
            Some(body) => {
                body.push_str(line);
                body.push('\n');
            }
        }
    }
    found
}

/// The guide's plugin, built next to this test's binary.
fn notes_plugin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let plugin = exe
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples/escadre-provider-notes");
    assert!(
        plugin.is_file(),
        "{} is missing: run `cargo test -p escadre` (it builds examples)",
        plugin.display()
    );
    plugin
}

#[test]
fn the_guides_plugin_plans_and_applies_as_the_guide_shows() {
    let guide = guide();
    let config = blocks(&guide, "yaml").remove(0);
    let role = blocks(&guide, "bash")
        .into_iter()
        .find(|block| block.contains("roles/reviewer.md"))
        .expect("the guide writes roles/reviewer.md");
    let shown = blocks(&guide, "text")
        .into_iter()
        .find_map(|block| {
            block
                .strip_prefix("$ escadre apply --yes\n")
                .map(String::from)
        })
        .expect("the guide shows `escadre apply --yes`");

    let dir = common::temp_dir();
    std::fs::write(dir.path().join("escadre.yaml"), &config).unwrap();
    let wrote = std::process::Command::new("/bin/sh")
        .args(["-c", &role])
        .current_dir(dir.path())
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .status()
        .unwrap();
    assert!(wrote.success());
    let bin = TempDir::new().unwrap();
    std::fs::copy(notes_plugin(), bin.path().join("escadre-provider-notes")).unwrap();
    let p = Project::in_dir(dir);
    let run = |args: &[&str]| {
        let output = p
            .escadre()
            .env("PATH", bin.path())
            .args(args)
            .output()
            .unwrap();
        (
            output.status.code(),
            String::from_utf8(output.stdout).unwrap(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };

    // The plan is the apply's first part: the changes and their count.
    let planned = &shown[..shown.find("1 to create\n").unwrap() + "1 to create\n".len()];
    assert_eq!(
        run(&["plan"]),
        (Some(0), planned.to_string(), String::new())
    );
    assert_eq!(run(&["apply", "--yes"]), (Some(0), shown, String::new()));
    assert_eq!(
        p.read("agents/reviewer/NOTES.md"),
        "Review pull requests.\n"
    );
    assert_eq!(
        run(&["plan"]),
        (
            Some(0),
            "\n  No changes. Your agents match escadre.yaml.\n".to_string(),
            String::new()
        )
    );
}
