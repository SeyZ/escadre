use std::path::{Component, Path, PathBuf};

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
