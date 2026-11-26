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
            "can't write {target}: is a directory"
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
            "can't write {target}: is a directory"
        )))
    );
    assert!(dir.path().join("home/.openclaw/old").exists());
    assert!(!dir.path().join("home/.openclaw.escadre-tmp").exists());
}

#[test]
fn exists_returns_false_when_a_path_component_is_a_file() {
    let dir = write_fixture(&[("a", "file content")]);
    assert_eq!(LocalFs.exists(&path(&dir, "a")), Ok(true));
    assert_eq!(LocalFs.exists(&path(&dir, "a/b")), Ok(false));
    assert_eq!(LocalFs.exists(&path(&dir, "a/b/c")), Ok(false));
}

/// DECISIONS 178 (b): a link at the path is followed, as for your dotfiles: its target is
/// replaced in its own folder and keeps its mode; the link stays. (The core replaces a link in an
/// agent's workspace before it writes there.)
#[test]
fn writes_a_links_target_in_place_and_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let dir = write_fixture(&[("dotfiles/codex.toml", "mine\n"), ("home/.codex/keep", "")]);
    let target = dir.path().join("dotfiles/codex.toml");
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link = dir.path().join("home/.codex/config.toml");
    std::os::unix::fs::symlink("../../dotfiles/codex.toml", &link).unwrap();
    LocalFs
        .write(&path(&dir, "home/.codex/config.toml"), "managed\n")
        .unwrap();
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "managed\n");
    assert_eq!(mode(&target.to_string_lossy()), 0o600);
    assert!(!dir.path().join("dotfiles/codex.toml.escadre-tmp").exists());
    assert!(
        !dir.path()
            .join("home/.codex/config.toml.escadre-tmp")
            .exists()
    );
}

#[test]
fn writes_where_a_dangling_link_leads() {
    let dir = write_fixture(&[("home/.codex/keep", "")]);
    let link = dir.path().join("home/.codex/config.toml");
    std::os::unix::fs::symlink(dir.path().join("dotfiles/new.toml"), &link).unwrap();
    LocalFs
        .write(&path(&dir, "home/.codex/config.toml"), "managed\n")
        .unwrap();
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_to_string(dir.path().join("dotfiles/new.toml")).unwrap(),
        "managed\n"
    );
}

#[test]
fn refuses_a_link_planted_at_the_temp_path() {
    let dir = write_fixture(&[("outside/victim.txt", "mine\n"), ("ws/keep", "")]);
    std::os::unix::fs::symlink(
        dir.path().join("outside/victim.txt"),
        dir.path().join("ws/CLAUDE.md.escadre-tmp"),
    )
    .unwrap();
    LocalFs
        .write(&path(&dir, "ws/CLAUDE.md"), "managed\n")
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join("outside/victim.txt")).unwrap(),
        "mine\n"
    );
    assert_eq!(
        LocalFs.read(&path(&dir, "ws/CLAUDE.md")),
        Ok(Some("managed\n".into()))
    );
}

#[test]
fn keeps_the_mode_of_the_file_it_replaces() {
    use std::os::unix::fs::PermissionsExt;
    let dir = write_fixture(&[("ws/run.sh", "old\n")]);
    let script = path(&dir, "ws/run.sh");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o750)).unwrap();
    LocalFs.write(&script, "new\n").unwrap();
    assert_eq!(mode(&script), 0o750);
    let fresh = path(&dir, "ws/new.md");
    LocalFs.write(&fresh, "x\n").unwrap();
    assert_eq!(mode(&fresh) & 0o600, 0o600);
}

#[test]
fn keeps_only_the_permission_bits_of_the_file_it_replaces() {
    use std::os::unix::fs::PermissionsExt;
    for (before, after) in [(0o4755, 0o755), (0o2755, 0o755), (0o1755, 0o755)] {
        let dir = write_fixture(&[("ws/run.sh", "old\n")]);
        let script = path(&dir, "ws/run.sh");
        if std::fs::set_permissions(&script, std::fs::Permissions::from_mode(before)).is_err() {
            continue;
        }
        LocalFs.write(&script, "new\n").unwrap();
        let mode = std::fs::metadata(&script).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, after, "{before:o}");
    }
}
