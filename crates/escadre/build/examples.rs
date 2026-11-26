//! The files `build.rs` embeds from `examples/` (M7 spec §6.6), shared with the test that pins
//! them. An example holds only its own regular `.md` and `.yaml` files: a symlink, or any other
//! file, is an error, so a link can never pull a file from outside the repository into the binary.
//! Dotfiles (`.gitignore`, `.DS_Store`) and each example's own `README.md` are left out.

use std::path::{Path, PathBuf};

/// One example: its name, and its files as (posix path relative to it, path).
pub type Example = (String, Vec<(String, PathBuf)>);

/// Every example under `root` (its directories, sorted), with its files as (posix path relative
/// to the example, path), sorted. An example holding `.github` is left out: it's a repository
/// root to copy, since GitHub reads workflows only there, and its workflow runs a script, which a
/// starter never holds (M7 spec §6.6, M9 spec §10).
pub fn examples(root: &Path) -> Result<Vec<Example>, String> {
    let mut found = Vec::new();
    for (name, path, kind) in entries(root)? {
        if kind.is_dir() && path.join(".github").symlink_metadata().is_err() {
            let mut files = Vec::new();
            walk(&path, "", &mut files)?;
            files.retain(|(relative, _)| relative != "README.md");
            files.sort();
            found.push((name, files));
        }
    }
    Ok(found)
}

/// The entries of `dir` that aren't dotfiles, sorted by name, refusing a symlink.
fn entries(dir: &Path) -> Result<Vec<(String, PathBuf, std::fs::FileType)>, String> {
    let cant = |e: std::io::Error| format!("can't read {}: {e}", dir.display());
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(cant)? {
        let entry = entry.map_err(cant)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        // Never followed: `file_type` describes the entry itself.
        let kind = entry.file_type().map_err(cant)?;
        if kind.is_symlink() {
            return Err(format!(
                "{} is a symbolic link, and an example holds only its own files",
                path.display()
            ));
        }
        found.push((name, path, kind));
    }
    found.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(found)
}

/// Every file under `dir`, as (posix path relative to the example, path).
fn walk(dir: &Path, prefix: &str, files: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    for (name, path, kind) in entries(dir)? {
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        if kind.is_dir() {
            walk(&path, &relative, files)?;
        } else if kind.is_file() && (relative.ends_with(".md") || relative.ends_with(".yaml")) {
            files.push((relative, path));
        } else {
            return Err(format!(
                "{} isn't a .md or .yaml file, and an example holds only those",
                path.display()
            ));
        }
    }
    Ok(())
}
