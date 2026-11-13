//! Helpers for provider tests: an in-memory file system and the conformance suite.

mod conformance;

pub use conformance::{Case, conformance, conformance_api};

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};

use crate::{Error, FileSystem, Result};

/// The file system an account has: none. Every call fails, so a provider that reaches for one
/// fails its test instead of reading nothing.
pub struct NoFiles;

impl FileSystem for NoFiles {
    fn read(&self, path: &str) -> Result<Option<String>> {
        Err(Error::Message(format!("no file system: read {path}")))
    }
    fn write(&self, path: &str, _content: &str) -> Result<()> {
        Err(Error::Message(format!("no file system: write {path}")))
    }
    fn remove(&self, path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        Err(Error::Message(format!("no file system: remove {path}")))
    }
}

/// An in-memory [`FileSystem`] that records every write and remove.
#[derive(Debug, Default)]
pub struct MemoryFs {
    inner: Mutex<Inner>,
}

/// How a file was last written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `write` or `set`.
    Default,
    /// `write_private`: mode 600.
    Private,
}

#[derive(Debug, Default)]
struct Inner {
    files: BTreeMap<String, (String, Mode)>,
    dirs: BTreeSet<String>,
    failures: Vec<(String, String)>,
    ops: Vec<String>,
}

impl Inner {
    /// `Err` when `fail_on(path, op)` was called.
    fn check(&self, path: &str, op: &str) -> Result<()> {
        if self.failures.iter().any(|(p, o)| p == path && o == op) {
            return Err(Error::Message(format!("can't {op} {path}")));
        }
        Ok(())
    }

    fn is_dir(&self, path: &str) -> bool {
        let prefix = format!("{}/", path.trim_end_matches('/'));
        self.dirs.contains(path)
            || self.dirs.iter().any(|d| d.starts_with(&prefix))
            || self.files.keys().any(|f| f.starts_with(&prefix))
    }
}

impl MemoryFs {
    pub fn new() -> Self {
        Self::default()
    }

    /// A snapshot of every file.
    pub fn files(&self) -> BTreeMap<String, String> {
        self.lock()
            .files
            .iter()
            .map(|(path, (content, _))| (path.clone(), content.clone()))
            .collect()
    }

    /// Sets a file without recording an operation, like an edit made outside Escadre.
    pub fn set(&self, path: &str, content: &str) {
        self.lock()
            .files
            .insert(path.to_string(), (content.to_string(), Mode::Default));
    }

    /// How the file at `path` was last written; `None` if there's no file.
    pub fn mode(&self, path: &str) -> Option<Mode> {
        self.lock().files.get(path).map(|(_, mode)| *mode)
    }

    /// Makes `path` a directory for `exists` and `list_dir`, even without files in it.
    pub fn set_dir(&self, path: &str) {
        self.lock().dirs.insert(path.to_string());
    }

    /// Makes every later `op` on `path` fail: `"write"` (both kinds) or `"remove"`. Panics on any
    /// other `op`, so a typo can't make a test pass without failing anything.
    pub fn fail_on(&self, path: &str, op: &str) {
        assert!(
            matches!(op, "write" | "remove"),
            "fail_on takes \"write\" or \"remove\", not {op:?}"
        );
        self.lock()
            .failures
            .push((path.to_string(), op.to_string()));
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

impl MemoryFs {
    fn store(&self, path: &str, content: &str, mode: Mode) -> Result<()> {
        let mut inner = self.lock();
        inner.check(path, "write")?;
        inner
            .files
            .insert(path.to_string(), (content.to_string(), mode));
        inner.ops.push(format!("write {path}"));
        Ok(())
    }
}

/// Failed operations aren't recorded. Directories are the ones `set_dir` made and the parents of
/// files.
impl FileSystem for MemoryFs {
    fn read(&self, path: &str) -> Result<Option<String>> {
        Ok(self
            .lock()
            .files
            .get(path)
            .map(|(content, _)| content.clone()))
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.store(path, content, Mode::Default)
    }

    fn remove(&self, path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        let mut inner = self.lock();
        inner.check(path, "remove")?;
        inner.files.remove(path);
        inner.ops.push(format!("remove {path}"));
        Ok(())
    }

    fn write_private(&self, path: &str, content: &str) -> Result<()> {
        self.store(path, content, Mode::Private)
    }

    fn exists(&self, path: &str) -> Result<bool> {
        let inner = self.lock();
        Ok(inner.files.contains_key(path) || inner.is_dir(path))
    }

    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        let inner = self.lock();
        if !inner.is_dir(path) {
            return Ok(None);
        }
        let prefix = format!("{}/", path.trim_end_matches('/'));
        let entries: BTreeSet<String> = inner
            .files
            .keys()
            .chain(inner.dirs.iter())
            .filter_map(|p| p.strip_prefix(&prefix))
            .filter_map(|rest| rest.split('/').next())
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        Ok(Some(entries.into_iter().collect()))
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

    #[test]
    fn records_private_writes_as_writes_and_keeps_their_mode() {
        let fs = MemoryFs::new();
        fs.write("/w/a", "x").unwrap();
        fs.write_private("/h/.openclaw/openclaw.json", "{}")
            .unwrap();
        assert_eq!(fs.mode("/w/a"), Some(Mode::Default));
        assert_eq!(fs.mode("/h/.openclaw/openclaw.json"), Some(Mode::Private));
        assert_eq!(fs.mode("/missing"), None);
        fs.write("/h/.openclaw/openclaw.json", "{}").unwrap();
        assert_eq!(fs.mode("/h/.openclaw/openclaw.json"), Some(Mode::Default));
        assert_eq!(
            fs.ops(),
            [
                "write /w/a",
                "write /h/.openclaw/openclaw.json",
                "write /h/.openclaw/openclaw.json"
            ]
        );
    }

    #[test]
    fn knows_directories_from_set_dir_and_from_files() {
        let fs = MemoryFs::new();
        fs.set("/h/.openclaw/openclaw.json", "{}");
        fs.set_dir("/h/.openclaw-dev");
        fs.set("/h/notes.txt", "");
        assert!(fs.exists("/h/.openclaw/openclaw.json").unwrap());
        assert!(fs.exists("/h/.openclaw").unwrap() && fs.exists("/h/.openclaw-dev").unwrap());
        assert!(!fs.exists("/h/.openclaw-x").unwrap() && !fs.exists("/h/.open").unwrap());
        assert_eq!(
            fs.list_dir("/h").unwrap(),
            Some(vec![
                ".openclaw".to_string(),
                ".openclaw-dev".to_string(),
                "notes.txt".to_string()
            ])
        );
        assert_eq!(fs.list_dir("/h/.openclaw-dev").unwrap(), Some(vec![]));
        assert_eq!(fs.list_dir("/h/notes.txt").unwrap(), None);
        assert_eq!(fs.list_dir("/nowhere").unwrap(), None);
    }

    #[test]
    fn fails_the_operations_a_test_asks_for() {
        let fs = MemoryFs::new();
        fs.set("/a", "x");
        fs.fail_on("/a", "remove");
        fs.fail_on("/b", "write");
        assert_eq!(
            fs.remove("/a", None),
            Err(Error::Message("can't remove /a".into()))
        );
        assert_eq!(
            fs.write("/b", "y"),
            Err(Error::Message("can't write /b".into()))
        );
        assert_eq!(
            fs.write_private("/b", "y"),
            Err(Error::Message("can't write /b".into()))
        );
        fs.write("/a", "z").unwrap();
        assert_eq!(fs.read("/a").unwrap(), Some("z".into()));
        assert_eq!(fs.ops(), ["write /a"]);
    }

    #[test]
    #[should_panic(expected = "fail_on takes \"write\" or \"remove\", not \"wirte\"")]
    fn refuses_an_operation_it_cant_fail() {
        MemoryFs::new().fail_on("/a", "wirte");
    }
}
