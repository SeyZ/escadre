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

fn mode(path: &str) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn writes_private_files_with_mode_600_in_new_directories_with_mode_700() {
    let dir = write_fixture(&[("home/.openclaw-old/keep", "")]);
    let config = path(&dir, "home/.openclaw/openclaw.json");
    LocalFs.write_private(&config, "{}\n").unwrap();
    assert_eq!(LocalFs.read(&config), Ok(Some("{}\n".into())));
    assert_eq!(mode(&config), 0o600);
    assert_eq!(mode(&path(&dir, "home/.openclaw")), 0o700);
    // Directories that already exist keep their mode.
    assert_ne!(mode(&path(&dir, "home")), 0o700);
}

#[test]
fn replaces_a_readable_file_and_a_leftover_temp_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = write_fixture(&[
        ("openclaw.json", "{\"old\": true}\n"),
        ("openclaw.json.escadre-tmp", "half a write"),
    ]);
    let config = path(&dir, "openclaw.json");
    std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o644)).unwrap();
    LocalFs.write_private(&config, "{}\n").unwrap();
    assert_eq!(LocalFs.read(&config), Ok(Some("{}\n".into())));
    assert_eq!(mode(&config), 0o600);
    assert!(!dir.path().join("openclaw.json.escadre-tmp").exists());
}

#[test]
fn tells_whether_a_path_exists_without_reading_it() {
    let dir = write_fixture(&[("ws/SOUL.md", "x")]);
    std::os::unix::fs::symlink(dir.path().join("gone"), dir.path().join("dangling")).unwrap();
    assert_eq!(LocalFs.exists(&path(&dir, "ws/SOUL.md")), Ok(true));
    assert_eq!(LocalFs.exists(&path(&dir, "ws")), Ok(true));
    assert_eq!(LocalFs.exists(&path(&dir, "dangling")), Ok(true));
    assert_eq!(LocalFs.exists(&path(&dir, "ws/USER.md")), Ok(false));
}

#[test]
fn lists_a_directory_sorted_by_bytes() {
    let dir = write_fixture(&[
        ("home/.openclaw/openclaw.json", "{}"),
        ("home/.openclaw-dev/openclaw.json", "{}"),
        ("home/Notes", ""),
        ("home/a", ""),
    ]);
    assert_eq!(
        LocalFs.list_dir(&path(&dir, "home")),
        Ok(Some(vec![
            ".openclaw".to_string(),
            ".openclaw-dev".to_string(),
            "Notes".to_string(),
            "a".to_string()
        ]))
    );
    assert_eq!(LocalFs.list_dir(&path(&dir, "home/a")), Ok(None));
    assert_eq!(LocalFs.list_dir(&path(&dir, "nowhere")), Ok(None));
}

#[test]
fn refuses_to_write_over_a_directory() {
    let dir = write_fixture(&[("home/.openclaw/old", "")]);
    let target = path(&dir, "home/.openclaw");
    assert_eq!(
        LocalFs.write(&target, "oops"),
        Err(escadre_provider::Error::Message(format!(
            "{target} is a directory"
        )))
    );
    assert!(dir.path().join("home/.openclaw/old").exists());
}

#[test]
fn refuses_to_write_privately_over_a_directory() {
    let dir = write_fixture(&[("home/.openclaw/old", "")]);
    let target = path(&dir, "home/.openclaw");
    assert_eq!(
        LocalFs.write_private(&target, "oops"),
        Err(escadre_provider::Error::Message(format!(
            "{target} is a directory"
        )))
    );
    assert!(dir.path().join("home/.openclaw/old").exists());
    assert!(!dir.path().join("home/.openclaw.escadre-tmp").exists());
}

#[test]
fn removes_temp_file_when_private_write_fails() {
    use std::os::unix::fs::PermissionsExt;
    let dir = write_fixture(&[]);
    let parent = dir.path().join("readonly");
    std::fs::create_dir(&parent).unwrap();
    let target = parent.join("file");
    let target_str = target.to_string_lossy().into_owned();
    // Write successfully first to create the temp file pattern
    LocalFs.write_private(&target_str, "first write\n").unwrap();
    // Make parent read-only to force rename to fail
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o500)).unwrap();
    // This should fail and clean up the temp file
    assert!(
        LocalFs
            .write_private(&target_str, "second write\n")
            .is_err()
    );
    // Temp file should not exist
    assert!(!parent.join("file.escadre-tmp").exists());
    // Restore permissions for cleanup
    std::fs::set_permissions(&parent, std::fs::Permissions::from_mode(0o700)).unwrap();
}

#[test]
fn exists_returns_false_when_a_path_component_is_a_file() {
    let dir = write_fixture(&[("a", "file content")]);
    assert_eq!(LocalFs.exists(&path(&dir, "a")), Ok(true));
    assert_eq!(LocalFs.exists(&path(&dir, "a/b")), Ok(false));
    assert_eq!(LocalFs.exists(&path(&dir, "a/b/c")), Ok(false));
}
