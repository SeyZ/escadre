use std::fs::{DirBuilder, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::Path;

use escadre_provider::{Error, FileSystem, Result};

/// The machine Escadre runs on.
pub struct LocalFs;

impl FileSystem for LocalFs {
    fn read(&self, path: &str) -> Result<Option<String>> {
        match std::fs::read_to_string(path) {
            Ok(content) => Ok(Some(content)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::Message(format!("can't read {path}: {e}"))),
        }
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        let failed = |e: std::io::Error| Error::Message(format!("can't write {path}: {e}"));
        if std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
            return Err(Error::Message(format!("{path} is a directory")));
        }
        if let Some(parent) = Path::new(path).parent() {
            std::fs::create_dir_all(parent).map_err(failed)?;
        }
        std::fs::write(path, content).map_err(failed)
    }

    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        match std::fs::remove_file(path) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(Error::Message(format!("can't remove {path}: {e}"))),
        }
        if let Some(boundary) = prune_up_to {
            prune(Path::new(path), Path::new(boundary));
        }
        Ok(())
    }

    /// Missing parents are created with mode 700, then a temp file with mode 600 is written and
    /// renamed over `path`.
    fn write_private(&self, path: &str, content: &str) -> Result<()> {
        let failed = |e: std::io::Error| Error::Message(format!("can't write {path}: {e}"));
        if std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
            return Err(Error::Message(format!("{path} is a directory")));
        }
        if let Some(parent) = Path::new(path).parent() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(failed)?;
        }
        let temp = format!("{path}.escadre-tmp");
        match std::fs::remove_file(&temp) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => return Err(failed(e)),
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temp)
            .map_err(failed)?;
        let cleanup = || {
            let _ = std::fs::remove_file(&temp);
        };
        if let Err(e) = file.write_all(content.as_bytes()) {
            cleanup();
            return Err(failed(e));
        }
        if let Err(e) = file.sync_all() {
            cleanup();
            return Err(failed(e));
        }
        drop(file);
        if let Err(e) = std::fs::rename(&temp, path) {
            cleanup();
            return Err(failed(e));
        }
        Ok(())
    }

    fn exists(&self, path: &str) -> Result<bool> {
        match std::fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                Ok(false)
            }
            Err(e) => Err(Error::Message(format!("can't check {path}: {e}"))),
        }
    }

    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        let entries = match std::fs::read_dir(path) {
            Ok(entries) => entries,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(None);
            }
            Err(e) => return Err(Error::Message(format!("can't list {path}: {e}"))),
        };
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|e| Error::Message(format!("can't list {path}: {e}")))?;
            names.push(entry.file_name().to_string_lossy().into_owned());
        }
        names.sort();
        Ok(Some(names))
    }
}

/// Removes empty parents of `path` strictly inside `boundary`, nearest first, stopping at the
/// first directory that isn't empty. Never removes `boundary`, never fails.
fn prune(path: &Path, boundary: &Path) {
    let mut dir = path.parent();
    while let Some(current) = dir {
        if current == boundary || !current.starts_with(boundary) {
            break;
        }
        match std::fs::remove_dir(current) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(_) => break,
        }
        dir = current.parent();
    }
}
