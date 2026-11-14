//! Every shipped example validates and plans exactly as recorded (M7 spec §6.6, §13), and holds
//! only what an example may: `escadre.yaml`, role files, skills, a `README.md` and a `.gitignore`,
//! no scripts.

mod common;

use std::path::{Path, PathBuf};

use common::empty_project;

fn examples() -> Vec<PathBuf> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(root)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_dir())
        .collect();
    dirs.sort();
    dirs
}

fn files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            found.extend(files(&path));
        } else {
            found.push(path);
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
        for file in files(&dir) {
            use std::os::unix::fs::PermissionsExt;
            let mode = file.metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o111, 0, "{} is executable", file.display());
            // `.gitignore` keeps a tried example's state out of git; `init` never copies it.
            assert!(
                file.extension().is_some_and(|e| e == "md" || e == "yaml")
                    || file.file_name().is_some_and(|n| n == ".gitignore"),
                "{}",
                file.display()
            );
        }
        let config = dir.join("escadre.yaml");
        let p = empty_project();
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
        assert!(!dir.join(".escadre").exists(), "plan writes nothing");
    }
}
