//! Every shipped example validates and plans exactly as recorded (M7 spec §6.6, §13), holds only
//! what an example may (`escadre.yaml`, role files, skills and a `README.md`; dotfiles such as its
//! `.gitignore` aside; never a script or a symlink), and is embedded exactly: `init --example`
//! writes every one of those files but the `README.md`, and nothing else. `github-actions` is the
//! one example `init` never offers (M9 spec §10).

mod common;

use std::path::{Path, PathBuf};

use common::{Project, copy_to_temp, empty_project};
use serde_json::Value;

/// Every entry of `dir`, never following a symlink, dotfiles left out, sorted.
fn entries(dir: &Path) -> Vec<(PathBuf, std::fs::Metadata)> {
    let mut found: Vec<(PathBuf, std::fs::Metadata)> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
        .map(|e| {
            let path = e.path();
            let meta = std::fs::symlink_metadata(&path).unwrap();
            assert!(!meta.is_symlink(), "{} is a symlink", path.display());
            (path, meta)
        })
        .collect();
    found.sort_by(|a, b| a.0.cmp(&b.0));
    found
}

fn examples() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    entries(&root)
        .into_iter()
        .filter(|(_, meta)| meta.is_dir())
        .map(|(path, _)| path)
        .collect()
}

/// Every regular file under `dir`, relative to `top`, with its metadata.
fn files(top: &Path, dir: &Path) -> Vec<(String, std::fs::Metadata)> {
    let mut found = Vec::new();
    for (path, meta) in entries(dir) {
        if meta.is_dir() {
            found.extend(files(top, &path));
        } else {
            assert!(meta.is_file(), "{} isn't a regular file", path.display());
            let relative = path
                .strip_prefix(top)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            found.push((relative, meta));
        }
    }
    found
}

#[test]
fn validates_and_plans_every_example_as_recorded() {
    let dirs = examples();
    assert!(dirs.iter().any(|d| d.ends_with("basic")));
    for dir in dirs {
        let name = dir.file_name().unwrap().to_string_lossy().into_owned();
        assert!(dir.join("README.md").is_file(), "{name} has a README.md");
        let mut copied = Vec::new();
        for (file, meta) in files(&dir, &dir) {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(meta.permissions().mode() & 0o111, 0, "{file} is executable");
            assert!(
                file.ends_with(".md") || file.ends_with(".yaml"),
                "{name}/{file}"
            );
            if file != "README.md" {
                copied.push(file);
            }
        }
        copied.sort();
        // A repository root to copy, never a starter: `init` doesn't know it, and its plan needs
        // a repository and a remote, so `examples.rs` plans it offline (M9 spec §10, §11).
        let starter = name != "github-actions";
        let p = empty_project();
        if !starter {
            let out = p
                .escadre()
                .args(["init", "--json", "--example", &name])
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(1), "{name}");
            assert_eq!(
                std::fs::read_dir(p.dir.path()).unwrap().count(),
                0,
                "{name}"
            );
            let p = Project::in_dir(copy_to_temp(&dir));
            p.escadre()
                .args(["validate", "--config"])
                .arg(p.path("escadre.yaml"))
                .assert()
                .code(0);
            continue;
        }
        let out = p
            .escadre()
            .args(["init", "--json", "--example", &name])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0), "{name}");
        let document: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(document["written"], serde_json::json!(copied), "{name}");
        for file in &copied {
            assert_eq!(
                std::fs::read(p.path(file)).unwrap(),
                std::fs::read(dir.join(file)).unwrap(),
                "{name}/{file}"
            );
        }
        // A copy of the example, so the jail's roots stay out of the checkout (DECISIONS 96).
        let p = Project::in_dir(copy_to_temp(&dir));
        let config = p.path("escadre.yaml");
        p.escadre()
            .args(["validate", "--config"])
            .arg(&config)
            .assert()
            .code(0)
            .stderr("");
        let expected = std::fs::read_to_string(
            Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/examples/{name}.plan")),
        )
        .unwrap();
        p.escadre()
            .args(["plan", "--config"])
            .arg(&config)
            .assert()
            .code(0)
            .stdout(expected);
        assert!(!p.path(".escadre").exists(), "plan writes nothing");
    }
}
