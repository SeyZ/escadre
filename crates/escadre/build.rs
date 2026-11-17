//! Embeds the repository's `examples/` in the binary (M7 spec §6.6): one `include_str!` per file
//! `build/examples.rs` finds, so `escadre init --example <name>` needs no download and never writes
//! a dotfile or a `README.md`. Anything an example can't hold, or an `examples/` that can't be
//! read, fails the build.

#[path = "build/examples.rs"]
mod examples;

use std::path::PathBuf;

fn main() {
    // Cargo always sets both for a build script.
    let manifest =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    let root = manifest.join("../../examples");
    println!("cargo:rerun-if-changed={}", root.display());
    let examples = examples::examples(&root).unwrap_or_else(|error| panic!("{error}"));
    let mut code = String::from(
        "/// Every shipped example: its name and its files (path relative to it, content), sorted.\npub const EXAMPLES: &[(&str, &[(&str, &str)])] = &[\n",
    );
    for (name, files) in examples {
        code.push_str(&format!("    ({name:?}, &[\n"));
        for (relative, path) in files {
            code.push_str(&format!(
                "        ({relative:?}, include_str!({:?})),\n",
                path.to_string_lossy()
            ));
        }
        code.push_str("    ]),\n");
    }
    code.push_str("];\n");
    std::fs::write(out.join("examples.rs"), code).expect("OUT_DIR is writable");
}
