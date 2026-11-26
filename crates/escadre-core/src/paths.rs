use std::path::{Component, Path, PathBuf};

/// `path` with `.` and `..` removed, without touching the disk. A relative path keeps the `..`
/// that lead out of it (`../shared/x`).
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                None | Some(Component::ParentDir) => out.push(".."),
                // `..` of the root is the root.
                Some(_) => {}
            },
            other => out.push(other),
        }
    }
    out
}

/// A path from `escadre.yaml`: `~/` expands to `home`, relative paths resolve against `dir`.
pub fn resolve_path(written: &str, dir: &Path, home: &str) -> PathBuf {
    let path = match written.strip_prefix("~/") {
        Some(rest) => Path::new(home).join(rest),
        None => dir.join(written),
    };
    normalize(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_written_paths() {
        let dir = Path::new("/team");
        assert_eq!(
            resolve_path("./agents/reviewer", dir, "/home/me"),
            PathBuf::from("/team/agents/reviewer")
        );
        assert_eq!(
            resolve_path("../shared/x/", dir, "/home/me"),
            PathBuf::from("/shared/x")
        );
        assert_eq!(
            resolve_path("~/agents/x", dir, "/home/me"),
            PathBuf::from("/home/me/agents/x")
        );
        assert_eq!(
            resolve_path("/abs/./w", dir, "/home/me"),
            PathBuf::from("/abs/w")
        );
    }

    #[test]
    fn keeps_the_parents_a_relative_path_leads_out_through() {
        for (path, normal) in [
            ("../shared/x", "../shared/x"),
            ("./../../a/./b", "../../a/b"),
            ("fleets/us/../shared/x.md", "fleets/shared/x.md"),
            ("a/../../b", "../b"),
            ("/../a", "/a"),
            ("/a/../../b", "/b"),
        ] {
            assert_eq!(normalize(Path::new(path)), PathBuf::from(normal), "{path}");
        }
    }
}
