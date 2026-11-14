//! Embeds the repository's `examples/` in the binary (M7 spec §6.6): one `include_str!` per file,
//! each example's `README.md` and `.gitignore` left out, so `escadre init --example <name>` needs
//! no download and never writes a `.gitignore`.

use std::path::{Path, PathBuf};

/// The files of an example `init --example` never copies.
const LEFT_OUT: [&str; 2] = ["README.md", ".gitignore"];

fn main() {
    // Cargo always sets both for a build script.
    let manifest =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let examples = manifest.join("../../examples");
    println!("cargo:rerun-if-changed={}", examples.display());
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(&examples)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect()
        })
        .unwrap_or_default();
    dirs.sort();
    let mut code = String::from(
        "/// Every shipped example: its name and its files (path relative to it, content), sorted.\npub const EXAMPLES: &[(&str, &[(&str, &str)])] = &[\n",
    );
    for dir in dirs {
        let name = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut files = Vec::new();
        walk(&dir, "", &mut files);
        files.sort();
        code.push_str(&format!("    ({name:?}, &[\n"));
        for (relative, path) in files
            .iter()
            .filter(|(r, _)| !LEFT_OUT.contains(&r.as_str()))
        {
            code.push_str(&format!(
                "        ({relative:?}, include_str!({path:?})),\n"
            ));
        }
        code.push_str("    ]),\n");
    }
    code.push_str("];\n");
    std::fs::write(out.join("examples.rs"), code).expect("OUT_DIR is writable");
}

/// Every file under `dir`, as (posix path relative to it, absolute path).
fn walk(dir: &Path, prefix: &str, files: &mut Vec<(String, String)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        if path.is_dir() {
            walk(&path, &relative, files);
        } else if path.is_file() {
            files.push((relative, path.to_string_lossy().into_owned()));
        }
    }
}
