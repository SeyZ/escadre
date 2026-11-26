//! What `build.rs` embeds from `examples/` (M7 spec §6.6): each example's own regular `.md` and
//! `.yaml` files, never a symlink, a dotfile or the example's `README.md`, and a build error for
//! anything else.

#[path = "../build/examples.rs"]
mod examples;

use std::os::unix::fs::symlink;
use std::path::Path;

use tempfile::TempDir;

fn write(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, content).unwrap();
}

/// The embedded set, as (example, relative path) pairs.
fn names(root: &Path) -> Result<Vec<(String, String)>, String> {
    Ok(examples::examples(root)?
        .into_iter()
        .flat_map(|(name, files)| {
            files
                .into_iter()
                .map(move |(relative, _)| (name.clone(), relative))
        })
        .collect())
}

#[test]
fn embeds_each_examples_own_files_and_skips_dotfiles_and_its_readme() {
    let root = TempDir::new().unwrap();
    let r = root.path();
    write(r, "basic/escadre.yaml", "version: 1\n");
    write(r, "basic/README.md", "# basic\n");
    write(r, "basic/.gitignore", ".escadre/\n");
    write(r, "basic/.DS_Store", "\u{0}\u{1}");
    write(r, "basic/roles/reviewer.md", "Review.\n");
    write(r, "basic/skills/code-review/SKILL.md", "Skill.\n");
    write(r, "basic/skills/code-review/.gitignore", "x\n");
    write(
        r,
        "basic/skills/code-review/README.md",
        "kept: only the top README goes\n",
    );
    write(r, "basic/.hidden/secret.md", "never\n");
    write(r, "other/escadre.yaml", "version: 1\n");
    write(r, ".git/config", "never\n");
    write(r, "README.md", "not an example\n");
    assert_eq!(
        names(r).unwrap(),
        [
            ("basic".to_string(), "escadre.yaml".to_string()),
            ("basic".into(), "roles/reviewer.md".into()),
            ("basic".into(), "skills/code-review/README.md".into()),
            ("basic".into(), "skills/code-review/SKILL.md".into()),
            ("other".into(), "escadre.yaml".into()),
        ]
    );
    let (_, files) = &examples::examples(r).unwrap()[0];
    assert_eq!(files[0].1, r.join("basic/escadre.yaml"));
}

/// An example holding `.github` is a repository root to copy, with a workflow and a script that
/// `init --example` must never write (M9 spec §10).
#[test]
fn skips_an_example_that_holds_a_github_directory() {
    let root = TempDir::new().unwrap();
    let r = root.path();
    write(r, "basic/escadre.yaml", "version: 1\n");
    write(r, "github-actions/escadre.yaml", "version: 1\n");
    write(r, "github-actions/roles/reviewer.md", "Review.\n");
    write(
        r,
        "github-actions/.github/workflows/escadre.yml",
        "name: escadre\n",
    );
    write(
        r,
        "github-actions/.github/escadre/plan-comment.js",
        "module.exports = 1;\n",
    );
    assert_eq!(
        names(r).unwrap(),
        [("basic".to_string(), "escadre.yaml".to_string())]
    );
}

#[test]
fn refuses_a_symlink_anywhere_in_an_example() {
    let outside = TempDir::new().unwrap();
    write(outside.path(), "leak.md", "outside the repo\n");
    for (link, target) in [
        ("basic/leak.md", outside.path().join("leak.md")),
        ("basic/loop", ".".into()),
        ("basic/roles", outside.path().to_path_buf()),
        ("linked", outside.path().to_path_buf()),
    ] {
        let root = TempDir::new().unwrap();
        write(root.path(), "basic/escadre.yaml", "version: 1\n");
        symlink(&target, root.path().join(link)).unwrap();
        assert_eq!(
            names(root.path()),
            Err(format!(
                "{} is a symbolic link, and an example holds only its own files",
                root.path().join(link).display()
            )),
            "{link}"
        );
    }
}

#[test]
fn refuses_a_file_an_example_cant_hold() {
    let root = TempDir::new().unwrap();
    write(root.path(), "basic/escadre.yaml", "version: 1\n");
    write(root.path(), "basic/setup.sh", "#!/bin/sh\n");
    assert_eq!(
        names(root.path()),
        Err(format!(
            "{} isn't a .md or .yaml file, and an example holds only those",
            root.path().join("basic/setup.sh").display()
        ))
    );
}

#[test]
fn fails_when_examples_cant_be_read() {
    let root = TempDir::new().unwrap();
    let missing = root.path().join("examples");
    let error = names(&missing).unwrap_err();
    assert!(
        error.starts_with(&format!("can't read {}: ", missing.display())),
        "{error}"
    );
}
