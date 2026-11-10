use std::io::ErrorKind;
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
