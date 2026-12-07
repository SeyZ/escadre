//! Helpers for provider tests: an in-memory file system, a fake probe and the conformance suite.

mod conformance;
mod workspace;

pub use conformance::{Case, conformance, conformance_api};
pub use workspace::conformance_workspace;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard};

use crate::{DirEntry, EntryKind, Error, FileSystem, Probe, Result, VersionOutput, is_probe_name};

/// Makes a fixture executable without exposing a writable descriptor to parallel tests.
///
/// A concurrent fork can inherit a script's writable descriptor even after the writing test
/// closes it, causing ETXTBSY on Linux. Copying to a new inode in a child avoids that race.
pub fn executable_fixture(path: impl AsRef<std::path::Path>) {
    let path = path.as_ref();
    let status = std::process::Command::new("/bin/sh")
        .env_clear()
        .args([
            "-c",
            r#"set -eu
staged=$(/usr/bin/mktemp "$1.XXXXXX")
trap '/bin/rm -f "$staged"' EXIT
/bin/cp "$1" "$staged"
/bin/chmod 755 "$staged"
/bin/mv -f "$staged" "$1"
"#,
            "escadre-test-fixture",
        ])
        .arg(path)
        .status()
        .expect("prepare executable fixture");
    assert!(status.success(), "prepare fixture {}", path.display());
}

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

/// An in-memory [`FileSystem`] that records every write and remove. Paths are compared exactly,
/// unless it's [`MemoryFs::case_insensitive`].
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
    /// Symlink path to its target, as written.
    symlinks: BTreeMap<String, String>,
    failures: Vec<(String, String)>,
    ops: Vec<String>,
    /// Lookups ignore ASCII case, as on macOS.
    fold: bool,
}

impl Inner {
    /// `Err` when `fail_on(path, op)` was called.
    fn check(&self, path: &str, op: &str) -> Result<()> {
        let same = |p: &str| p == path || (self.fold && p.eq_ignore_ascii_case(path));
        if self.failures.iter().any(|(p, o)| same(p) && o == op) {
            return Err(Error::Message(format!("can't {op} {path}")));
        }
        Ok(())
    }

    fn is_dir(&self, path: &str) -> bool {
        let prefix = format!("{}/", path.trim_end_matches('/'));
        self.dirs.contains(path)
            || self.dirs.iter().any(|d| d.starts_with(&prefix))
            || self.files.keys().any(|f| f.starts_with(&prefix))
            || self.symlinks.keys().any(|l| l.starts_with(&prefix))
    }

    /// `path` with its symlinks followed, at most 40 of them, the way `read` sees it. Only a link
    /// that is the whole path is followed, never one in a parent directory.
    fn resolve(&self, path: &str) -> Option<String> {
        let mut current = path.to_string();
        for _ in 0..40 {
            let Some(target) = self.symlinks.get(&current) else {
                return Some(current);
            };
            let next = if target.starts_with('/') {
                target.clone()
            } else {
                let parent = current.rsplit_once('/').map_or("", |(dir, _)| dir);
                format!("{parent}/{target}")
            };
            current = self.canonical(&next);
        }
        None
    }

    /// `path` as stored: on a case-insensitive file system, each leading part that matches a
    /// stored path but for ASCII case is spelled as stored, so `/w/agents.md` finds
    /// `/w/AGENTS.md`. Every lookup goes through it.
    fn canonical(&self, path: &str) -> String {
        if !self.fold {
            return path.to_string();
        }
        let mut out = String::new();
        for (i, part) in path.split('/').enumerate() {
            if i > 0 {
                out.push('/');
            }
            out.push_str(part);
            let n = out.len();
            let stored = self
                .files
                .keys()
                .chain(&self.dirs)
                .chain(self.symlinks.keys())
                .find(|k| {
                    k.get(..n)
                        .is_some_and(|head| head.eq_ignore_ascii_case(&out))
                        && (k.len() == n || k.as_bytes()[n] == b'/')
                });
            if let Some(stored) = stored {
                out = stored[..n].to_string();
            }
        }
        out
    }
}

impl MemoryFs {
    pub fn new() -> Self {
        Self::default()
    }

    /// One whose lookups ignore ASCII case, as macOS file systems do: `exists("/w/Agents.md")`
    /// finds `/w/AGENTS.md`, and writing there rewrites it. `list_dir`, `entries` and `files`
    /// give names as stored, and `ops` the paths as given.
    pub fn case_insensitive() -> Self {
        let fs = Self::default();
        fs.lock().fold = true;
        fs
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
        let mut inner = self.lock();
        let path = inner.canonical(path);
        inner
            .files
            .insert(path, (content.to_string(), Mode::Default));
    }

    /// How the file at `path` was last written; `None` if there's no file.
    pub fn mode(&self, path: &str) -> Option<Mode> {
        let inner = self.lock();
        inner
            .files
            .get(&inner.canonical(path))
            .map(|(_, mode)| *mode)
    }

    /// Makes `path` a directory for `exists` and `list_dir`, even without files in it.
    pub fn set_dir(&self, path: &str) {
        let mut inner = self.lock();
        let path = inner.canonical(path);
        inner.dirs.insert(path);
    }

    /// Makes `path` a symlink to `target` (absolute, or relative to its directory). `read`
    /// follows it; `exists`, `list_dir` and `entries` see the link itself.
    pub fn set_symlink(&self, path: &str, target: &str) {
        let mut inner = self.lock();
        let path = inner.canonical(path);
        inner.symlinks.insert(path, target.to_string());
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
        let mut inner = self.lock();
        let path = inner.canonical(path);
        inner.files.remove(&path);
    }

    /// `"write <path>"` and `"remove <path>"`, in call order.
    pub fn ops(&self) -> Vec<String> {
        self.lock().ops.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        lock(&self.inner)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic while holding the lock can only come from a failing test.
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

impl MemoryFs {
    fn store(&self, path: &str, content: &str, mode: Mode) -> Result<()> {
        let mut inner = self.lock();
        inner.check(path, "write")?;
        let stored = inner.canonical(path);
        inner.files.insert(stored, (content.to_string(), mode));
        inner.ops.push(format!("write {path}"));
        Ok(())
    }
}

/// Failed operations aren't recorded. Directories are the ones `set_dir` made and the parents of
/// files and symlinks.
impl FileSystem for MemoryFs {
    fn read(&self, path: &str) -> Result<Option<String>> {
        let inner = self.lock();
        let Some(path) = inner.resolve(&inner.canonical(path)) else {
            return Err(Error::Message(format!(
                "can't read {path}: too many levels of symbolic links"
            )));
        };
        Ok(inner.files.get(&path).map(|(content, _)| content.clone()))
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.store(path, content, Mode::Default)
    }

    fn remove(&self, path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        let mut inner = self.lock();
        inner.check(path, "remove")?;
        let stored = inner.canonical(path);
        inner.files.remove(&stored);
        inner.ops.push(format!("remove {path}"));
        Ok(())
    }

    fn write_private(&self, path: &str, content: &str) -> Result<()> {
        self.store(path, content, Mode::Private)
    }

    fn exists(&self, path: &str) -> Result<bool> {
        let inner = self.lock();
        let path = inner.canonical(path);
        Ok(inner.files.contains_key(&path)
            || inner.symlinks.contains_key(&path)
            || inner.is_dir(&path))
    }

    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        let inner = self.lock();
        let path = inner.canonical(path);
        let path = path.as_str();
        if !inner.is_dir(path) {
            return Ok(None);
        }
        let prefix = format!("{}/", path.trim_end_matches('/'));
        let entries: BTreeSet<String> = inner
            .files
            .keys()
            .chain(inner.dirs.iter())
            .chain(inner.symlinks.keys())
            .filter_map(|p| p.strip_prefix(&prefix))
            .filter_map(|rest| rest.split('/').next())
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        Ok(Some(entries.into_iter().collect()))
    }

    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        let Some(names) = self.list_dir(path)? else {
            return Ok(None);
        };
        let inner = self.lock();
        let dir = inner.canonical(path.trim_end_matches('/'));
        Ok(Some(
            names
                .into_iter()
                .map(|name| {
                    let full = format!("{dir}/{name}");
                    let kind = if inner.symlinks.contains_key(&full) {
                        EntryKind::Symlink
                    } else if inner.files.contains_key(&full) {
                        EntryKind::File
                    } else {
                        EntryKind::Dir
                    };
                    DirEntry::new(name, kind)
                })
                .collect(),
        ))
    }
}

/// A [`Probe`] over a fixed set of tools: `which` finds the ones `with_tool` added, `version`
/// gives their output, and only for a path `which` returned. Records every call.
#[derive(Debug, Default)]
pub struct FakeProbe {
    tools: BTreeMap<String, (String, VersionOutput)>,
    found: Mutex<BTreeSet<String>>,
    calls: Mutex<Vec<String>>,
}

impl FakeProbe {
    pub fn new() -> FakeProbe {
        FakeProbe::default()
    }

    /// `name` is installed at `path`, and `path --version` gives `output`.
    pub fn with_tool(mut self, name: &str, path: &str, output: VersionOutput) -> FakeProbe {
        self.tools
            .insert(name.to_string(), (path.to_string(), output));
        self
    }

    /// `which <name>` and `version <path>`, in call order.
    pub fn calls(&self) -> Vec<String> {
        lock(&self.calls).clone()
    }

    fn record(&self, call: String) {
        lock(&self.calls).push(call);
    }
}

impl Probe for FakeProbe {
    fn which(&self, name: &str) -> Result<Option<String>> {
        self.record(format!("which {name}"));
        if !is_probe_name(name) {
            return Err(Error::Message(format!("{name:?} isn't a tool name")));
        }
        let path = self.tools.get(name).map(|(path, _)| path.clone());
        if let Some(path) = &path {
            lock(&self.found).insert(path.clone());
        }
        Ok(path)
    }

    fn version(&self, path: &str) -> Result<VersionOutput> {
        self.record(format!("version {path}"));
        let found = lock(&self.found).contains(path);
        let output = self
            .tools
            .values()
            .find(|(p, _)| p == path)
            .map(|(_, output)| output.clone());
        match (found, output) {
            (true, Some(output)) => Ok(output),
            _ => Err(Error::Message(format!(
                "{path} isn't a path which returned"
            ))),
        }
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
