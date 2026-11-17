//! Creating files without ever overwriting one, and undoing what was created: what `init`
//! (M7 spec §6) and `import --yes` (§7.7) share.

use std::io::Write;
use std::path::{Path, PathBuf};

use escadre_provider::Diagnostic;

/// Creates the directories missing above `path`, outermost first, each once `allow` lets it,
/// recording each in `dirs` as soon as it exists.
pub(crate) fn create_parents(
    path: &Path,
    dirs: &mut Vec<PathBuf>,
    mut allow: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Ok(());
    };
    let missing: Vec<PathBuf> = parent
        .ancestors()
        .take_while(|a| a.symlink_metadata().is_err())
        .map(Path::to_path_buf)
        .collect();
    for made in missing.into_iter().rev() {
        allow()?;
        std::fs::create_dir(&made)?;
        dirs.push(made);
    }
    Ok(())
}

/// Creates `path` with `create_new`, so a file that exists is never overwritten, recording it in
/// `files` as soon as it exists, then writes `content`.
pub(crate) fn create_new(
    path: &Path,
    content: &str,
    files: &mut Vec<PathBuf>,
) -> std::io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    files.push(path.to_path_buf());
    file.write_all(content.as_bytes())
}

/// Deletes `files`, then `dirs`, newest first. Each one that stays gives `left_behind(name,
/// error)`, named relative to `dir`. `fault` makes a removal fail on purpose (a test hook).
pub(crate) fn remove_created(
    dir: &Path,
    files: &[PathBuf],
    dirs: &[PathBuf],
    fault: impl Fn() -> Option<std::io::Error>,
    left_behind: impl Fn(String, std::io::Error) -> Diagnostic,
) -> Vec<Diagnostic> {
    let remove = |path: &PathBuf, remove: fn(&Path) -> std::io::Result<()>| {
        let removed = match fault() {
            Some(error) => Err(error),
            None => remove(path),
        };
        let error = removed.err()?;
        let name = path.strip_prefix(dir).unwrap_or(path).display().to_string();
        Some(left_behind(name, error))
    };
    let mut left = Vec::new();
    for file in files.iter().rev() {
        left.extend(remove(file, |p| std::fs::remove_file(p)));
    }
    for made in dirs.iter().rev() {
        left.extend(remove(made, |p| std::fs::remove_dir(p)));
    }
    left
}
