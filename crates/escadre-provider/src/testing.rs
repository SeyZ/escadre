//! Helpers for provider tests: an in-memory file system and the conformance suite.

mod conformance;

pub use conformance::{Case, conformance};

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard};

use crate::{FileSystem, Result};

/// An in-memory [`FileSystem`] that records every write and remove.
#[derive(Debug, Default)]
pub struct MemoryFs {
    inner: Mutex<Inner>,
}

#[derive(Debug, Default)]
struct Inner {
    files: BTreeMap<String, String>,
    ops: Vec<String>,
}

impl MemoryFs {
    pub fn new() -> Self {
        Self::default()
    }

    /// A snapshot of every file.
    pub fn files(&self) -> BTreeMap<String, String> {
        self.lock().files.clone()
    }

    /// Sets a file without recording an operation, like an edit made outside Escadre.
    pub fn set(&self, path: &str, content: &str) {
        self.lock()
            .files
            .insert(path.to_string(), content.to_string());
    }

    /// Deletes a file without recording an operation, like a deletion made outside Escadre.
    pub fn delete(&self, path: &str) {
        self.lock().files.remove(path);
    }

    /// `"write <path>"` and `"remove <path>"`, in call order.
    pub fn ops(&self) -> Vec<String> {
        self.lock().ops.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A panic while holding the lock can only come from a failing test.
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

impl FileSystem for MemoryFs {
    fn read(&self, path: &str) -> Result<Option<String>> {
        Ok(self.lock().files.get(path).cloned())
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        let mut inner = self.lock();
        inner.files.insert(path.to_string(), content.to_string());
        inner.ops.push(format!("write {path}"));
        Ok(())
    }

    fn remove(&self, path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        let mut inner = self.lock();
        inner.files.remove(path);
        inner.ops.push(format!("remove {path}"));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_files_in_memory_and_records_operations() {
        let fs = MemoryFs::new();
        fs.write("/a", "x").unwrap();
        assert_eq!(fs.read("/a").unwrap(), Some("x".to_string()));
        fs.remove("/a", None).unwrap();
        fs.remove("/missing", Some("/")).unwrap();
        assert_eq!(fs.read("/a").unwrap(), None);
        fs.set("/b", "y");
        fs.delete("/b");
        assert!(fs.files().is_empty());
        assert_eq!(fs.ops(), ["write /a", "remove /a", "remove /missing"]);
    }
}
