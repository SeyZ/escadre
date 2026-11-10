#![allow(dead_code, unused_imports)]

use tempfile::TempDir;

/// A temp dir holding `files` (path relative to the dir, content), parents created.
pub fn write_fixture(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (path, content) in files {
        let full = dir.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }
    dir
}

/// `write_fixture` with `escadre.yaml` set to `yaml`.
pub fn write_config(yaml: &str, files: &[(&str, &str)]) -> TempDir {
    let dir = write_fixture(files);
    std::fs::write(dir.path().join("escadre.yaml"), yaml).unwrap();
    dir
}

pub fn config_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("escadre.yaml")
}
