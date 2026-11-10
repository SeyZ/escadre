use std::path::{Component, Path, PathBuf};

/// `path` with `.` and `..` removed, without touching the disk.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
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
}
