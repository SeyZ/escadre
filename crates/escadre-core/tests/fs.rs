mod common;

use common::write_fixture;
use escadre_core::LocalFs;
use escadre_provider::FileSystem;

fn path(dir: &tempfile::TempDir, relative: &str) -> String {
    dir.path().join(relative).to_string_lossy().into_owned()
}

#[test]
fn reads_none_for_missing_files_and_creates_parents_on_write() {
    let dir = write_fixture(&[]);
    assert_eq!(LocalFs.read(&path(&dir, "nope.txt")), Ok(None));
    LocalFs.write(&path(&dir, "a/b/c.txt"), "hi\n").unwrap();
    assert_eq!(
        LocalFs.read(&path(&dir, "a/b/c.txt")),
        Ok(Some("hi\n".into()))
    );
}

#[test]
fn prunes_empty_parents_only_up_to_the_boundary() {
    let dir = write_fixture(&[
        ("ws/.claude/skills/x/SKILL.md", "x"),
        ("ws/.claude/keep.json", "{}"),
        ("ws/notes.md", "mine"),
    ]);
    let ws = path(&dir, "ws");
    LocalFs
        .remove(&path(&dir, "ws/.claude/skills/x/SKILL.md"), Some(&ws))
        .unwrap();
    assert!(!dir.path().join("ws/.claude/skills").exists());
    assert!(dir.path().join("ws/.claude/keep.json").exists());
    LocalFs
        .remove(&path(&dir, "ws/.claude/keep.json"), Some(&ws))
        .unwrap();
    assert!(!dir.path().join("ws/.claude").exists());
    assert!(dir.path().join("ws/notes.md").exists());
}

#[test]
fn never_removes_the_boundary_even_when_empty() {
    let dir = write_fixture(&[("ws/.claude/settings.json", "{}")]);
    let ws = path(&dir, "ws");
    LocalFs
        .remove(&path(&dir, "ws/.claude/settings.json"), Some(&ws))
        .unwrap();
    assert!(dir.path().join("ws").is_dir());
    assert!(!dir.path().join("ws/.claude").exists());
}

#[test]
fn ignores_missing_files_on_remove() {
    let dir = write_fixture(&[]);
    assert_eq!(LocalFs.remove(&path(&dir, "gone.txt"), None), Ok(()));
}
