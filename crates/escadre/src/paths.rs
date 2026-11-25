use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use escadre_core::LocalFs;
use escadre_provider::FileSystem;

/// The system root every placement gets (M8 spec §3.2): `/`, or in a debug build
/// `ESCADRE_SYSTEM_ROOT` when it's an absolute path, without its trailing `/`. A test hook, so a
/// test never reads this machine's system files; a release build never changes it (DECISIONS
/// 93, R5).
#[cfg(debug_assertions)]
pub fn system_root(env: &BTreeMap<String, String>) -> String {
    match env.get("ESCADRE_SYSTEM_ROOT") {
        Some(root) if root.starts_with('/') => match root.trim_end_matches('/') {
            "" => "/".to_string(),
            trimmed => trimmed.to_string(),
        },
        _ => "/".to_string(),
    }
}

#[cfg(not(debug_assertions))]
pub fn system_root(_env: &BTreeMap<String, String>) -> String {
    "/".to_string()
}

/// The file system providers get on this machine: [`LocalFs`], or in a debug build, when
/// `ESCADRE_TEST_FS_ROOTS` (`:`-separated absolute paths) isn't empty, `LocalFs` failing every
/// access outside those roots, so a test fails on any read outside its temp dirs (M8 spec §13).
/// A release build has no such switch.
#[cfg(debug_assertions)]
pub fn local_fs(env: &BTreeMap<String, String>) -> Box<dyn FileSystem> {
    match env
        .get("ESCADRE_TEST_FS_ROOTS")
        .filter(|roots| !roots.is_empty())
    {
        Some(roots) => Box::new(escadre_core::JailedFs::new(
            &roots.split(':').collect::<Vec<_>>(),
            env.get("HOME").map(String::as_str),
        )),
        None => Box::new(LocalFs),
    }
}

#[cfg(not(debug_assertions))]
pub fn local_fs(_env: &BTreeMap<String, String>) -> Box<dyn FileSystem> {
    Box::new(LocalFs)
}

/// `path` made absolute against `cwd`, with `.` and `..` removed.
pub fn absolutize(cwd: &Path, path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in cwd.join(path).components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// `path` relative to `cwd` (both absolute), the way diagnostics name the config file.
pub fn display_path(cwd: &Path, path: &Path) -> String {
    let base: Vec<Component> = cwd.components().collect();
    let target: Vec<Component> = path.components().collect();
    let common = base.iter().zip(&target).take_while(|(a, b)| a == b).count();
    let mut out = PathBuf::new();
    for _ in common..base.len() {
        out.push("..");
    }
    for component in &target[common..] {
        out.push(component);
    }
    out.to_string_lossy().into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_system_root_from_escadre_system_root_in_debug_builds_only() {
        let root = |value: Option<&str>| {
            let env: BTreeMap<String, String> = value
                .map(|v| ("ESCADRE_SYSTEM_ROOT".to_string(), v.to_string()))
                .into_iter()
                .collect();
            system_root(&env)
        };
        assert_eq!(root(None), "/");
        // A release build has no such switch (`cargo test --release` checks it).
        let set = |root: &'static str| if cfg!(debug_assertions) { root } else { "/" };
        assert_eq!(root(Some("/tmp/sys-root")), set("/tmp/sys-root"));
        assert_eq!(root(Some("/tmp/sys-root/")), set("/tmp/sys-root"));
        assert_eq!(root(Some("/")), "/");
        assert_eq!(root(Some("//")), "/");
        for ignored in ["", "sys-root", "./sys-root", "~/sys-root"] {
            assert_eq!(root(Some(ignored)), "/", "{ignored}");
        }
    }

    #[test]
    fn jails_local_reads_to_escadre_test_fs_roots_in_debug_builds_only() {
        let (inside, outside) = (
            tempfile::TempDir::new().unwrap(),
            tempfile::TempDir::new().unwrap(),
        );
        let notes = outside.path().join("drafts/notes.md");
        std::fs::create_dir_all(notes.parent().unwrap()).unwrap();
        std::fs::write(&notes, "mine\n").unwrap();
        let notes = notes.to_string_lossy().into_owned();
        let roots = format!("{}:relative", inside.path().display());
        let env = BTreeMap::from([("ESCADRE_TEST_FS_ROOTS".to_string(), roots)]);
        let jailed = local_fs(&env).read(&notes);
        // A release build has no such switch (`cargo test --release` checks it).
        if cfg!(debug_assertions) {
            assert_eq!(
                jailed,
                Err(escadre_provider::Error::Message(format!(
                    "can't read {notes}: it's outside ESCADRE_TEST_FS_ROOTS"
                )))
            );
        } else {
            assert_eq!(jailed, Ok(Some("mine\n".into())));
        }
        // A root inside `HOME` closes the jail (DECISIONS 96).
        let home = outside.path().to_string_lossy().into_owned();
        let inner = format!("{home}/drafts");
        let env = BTreeMap::from([
            ("ESCADRE_TEST_FS_ROOTS".to_string(), inner.clone()),
            ("HOME".to_string(), home.clone()),
        ]);
        let closed = local_fs(&env).read(&notes);
        if cfg!(debug_assertions) {
            assert_eq!(
                closed,
                Err(escadre_provider::Error::Message(format!(
                    "can't read {notes}: ESCADRE_TEST_FS_ROOTS holds {inner}, inside HOME {home}"
                )))
            );
        } else {
            assert_eq!(closed, Ok(Some("mine\n".into())));
        }
        for env in [
            BTreeMap::new(),
            BTreeMap::from([("ESCADRE_TEST_FS_ROOTS".to_string(), String::new())]),
        ] {
            assert_eq!(local_fs(&env).read(&notes), Ok(Some("mine\n".into())));
        }
    }

    #[test]
    fn names_the_config_relative_to_the_cwd() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(
            display_path(&p("/a/b"), &p("/a/b/escadre.yaml")),
            "escadre.yaml"
        );
        assert_eq!(
            display_path(&p("/a/b/notes"), &p("/a/b/escadre.yaml")),
            "../escadre.yaml"
        );
        assert_eq!(
            display_path(&p("/x/y"), &p("/a/escadre.yaml")),
            "../../a/escadre.yaml"
        );
        assert_eq!(
            absolutize(&p("/a/b"), &p("../c/./escadre.yaml")),
            p("/a/c/escadre.yaml")
        );
        assert_eq!(
            absolutize(&p("/a"), &p("/abs/escadre.yaml")),
            p("/abs/escadre.yaml")
        );
    }
}
