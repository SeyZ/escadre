use std::fs::{DirBuilder, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;
#[cfg(debug_assertions)]
use std::path::{Component, PathBuf};

use escadre_provider::{DirEntry, EntryKind, Error, FileSystem, Result};

/// The machine Escadre runs on.
pub struct LocalFs;

/// How [`replace`] creates what's missing: the private form (parents 700, file 600) or the
/// default one (parents and a new file as the umask says, a replaced file keeping its
/// permission bits; setuid, setgid and sticky aren't carried over, DECISIONS 180 (b)).
#[derive(Clone, Copy)]
enum Modes {
    Private,
    Default,
}

/// Writes `content` to a temp file next to `path`, created exclusively, then renames it over
/// `path`, so a link at `path` or at the temp path is replaced, never followed.
fn replace(
    path: &str,
    content: &str,
    modes: Modes,
    after_temp: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<()> {
    let failed = |e: std::io::Error| Error::Message(format!("can't write {path}: {e}"));
    if std::fs::metadata(path).is_ok_and(|m| m.is_dir()) {
        return Err(Error::Message(format!(
            "can't write {path}: is a directory"
        )));
    }
    if let Some(parent) = Path::new(path).parent() {
        let mut dirs = DirBuilder::new();
        dirs.recursive(true);
        if matches!(modes, Modes::Private) {
            dirs.mode(0o700);
        }
        dirs.create(parent).map_err(failed)?;
    }
    // The mode of the regular file being replaced (a link's target doesn't count).
    let kept = match modes {
        Modes::Private => None,
        Modes::Default => std::fs::symlink_metadata(path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.permissions().mode() & 0o777),
    };
    let temp = format!("{path}.escadre-tmp");
    let temp_path = Path::new(&temp);
    match std::fs::remove_file(temp_path) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(failed(e)),
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(match modes {
            Modes::Private => 0o600,
            Modes::Default => 0o666,
        })
        .open(temp_path)
        .map_err(failed)?;
    let cleanup = || {
        let _ = std::fs::remove_file(temp_path);
    };
    if let Some(mode) = kept
        && let Err(e) = file.set_permissions(std::fs::Permissions::from_mode(mode))
    {
        cleanup();
        return Err(failed(e));
    }
    if let Err(e) = file.write_all(content.as_bytes()) {
        cleanup();
        return Err(failed(e));
    }
    if let Err(e) = file.sync_all() {
        cleanup();
        return Err(failed(e));
    }
    drop(file);
    if let Err(e) = after_temp(temp_path) {
        cleanup();
        return Err(failed(e));
    }
    if let Err(e) = std::fs::rename(temp_path, path) {
        cleanup();
        return Err(failed(e));
    }
    Ok(())
}

impl FileSystem for LocalFs {
    fn read(&self, path: &str) -> Result<Option<String>> {
        match std::fs::read_to_string(path) {
            Ok(content) => Ok(Some(content)),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(Error::Message(format!("can't read {path}: {e}"))),
        }
    }

    /// A link at `path` is followed (a dotfiles setup keeps its link): its target is written
    /// through a temp file in the target's folder and a rename, keeping the target's mode.
    /// Missing parents are created. The core replaces a link in an agent's workspace before it
    /// writes there (DECISIONS 178 (b)).
    fn write(&self, path: &str, content: &str) -> Result<()> {
        let target = followed(Path::new(path));
        replace(&target.to_string_lossy(), content, Modes::Default, |_| {
            Ok(())
        })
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
        replace(path, content, Modes::Private, |_| Ok(()))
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

    /// Kinds from `symlink_metadata`, so a symlink is never followed.
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        let failed = |e: std::io::Error| Error::Message(format!("can't list {path}: {e}"));
        let found = match std::fs::read_dir(path) {
            Ok(found) => found,
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(None);
            }
            Err(e) => return Err(failed(e)),
        };
        let mut entries = Vec::new();
        for entry in found {
            let entry = entry.map_err(failed)?;
            let kind = match std::fs::symlink_metadata(entry.path()) {
                Ok(m) if m.file_type().is_symlink() => EntryKind::Symlink,
                Ok(m) if m.is_dir() => EntryKind::Dir,
                Ok(m) if m.is_file() => EntryKind::File,
                Ok(_) => EntryKind::Other,
                // Gone since `read_dir` saw it (a shared directory such as `$TMPDIR`): it isn't
                // there any more.
                Err(e) if e.kind() == ErrorKind::NotFound => continue,
                Err(e) => return Err(failed(e)),
            };
            entries.push(DirEntry::new(
                entry.file_name().to_string_lossy().into_owned(),
                kind,
            ));
        }
        entries.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
        Ok(Some(entries))
    }
}

/// `path` resolved by the file system, each component through the kernel, as `canonicalize`
/// does: a `..` is never folded as text, so one after a link goes up from the link's target. A
/// missing tail (a folder or file not there, or a dangling link) is kept as written under its
/// nearest existing ancestor. Fails for a path the kernel can't resolve otherwise, such as a link
/// that loops.
fn resolved(path: &Path) -> std::io::Result<std::path::PathBuf> {
    match std::fs::canonicalize(path) {
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            match (path.parent(), path.file_name()) {
                (Some(parent), Some(name)) => Ok(resolved(parent)?.join(name)),
                _ => Err(e),
            }
        }
        found => found,
    }
}

/// The real folder of the local resource `id` (DECISIONS 184 (a), 186 (a)), resolved by the file
/// system: for a managed block (an id with `#`), edited through a link at its file, the folder of
/// the file that link leads to; any other file is replaced or removed without following a link at
/// it, so its own folder. `None` for an id that names no local file. State records it when
/// Escadre writes the file, and a removal compares it again. A folder that doesn't exist resolves
/// through its nearest existing ancestor: a write then creates it there, and a removal finds
/// nothing in it to remove.
pub(crate) fn resolved_folder(id: &str) -> Option<std::io::Result<String>> {
    let path = Path::new(crate::plan::file_path(id)?);
    let folder = match id.contains('#') {
        true => resolved(path).map(|file| file.parent().map(Path::to_path_buf)),
        false => path.parent().map(resolved).transpose(),
    };
    let folder = folder.transpose()?;
    Some(folder.map(|f| f.to_string_lossy().into_owned()))
}

/// [`resolved_folder`] for what state records: `None` when it can't be resolved.
pub(crate) fn real_folder(id: &str) -> Option<String> {
    resolved_folder(id)?.ok()
}

/// Where `path` leads when it is a link, followed to the end as written (dangling or not), else
/// `path`. More than 40 links stop at the last one, whose write then fails.
fn followed(path: &Path) -> std::path::PathBuf {
    let mut at = path.to_path_buf();
    for _ in 0..40 {
        match std::fs::read_link(&at) {
            Ok(target) => at = at.parent().unwrap_or(Path::new("/")).join(target),
            Err(_) => break,
        }
    }
    at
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

/// [`LocalFs`] failing every access outside a set of roots, for tests (M8 spec §13). Debug builds
/// only: release builds have no such type, so `ESCADRE_TEST_FS_ROOTS` can't change what they do.
///
/// `write`, `write_private` and `remove` (its `prune_up_to` included) must stay under a root.
/// `read`, `exists`, `list_dir` and `entries` may also reach where `inspect` walks up from `W`
/// (M8 spec §2.5): an ancestor of a root, an entry directly in one (`A/GEMINI.md`, `A/.git`), or
/// an entry directly in a dot directory of one (`A/.opencode/opencode.json`).
///
/// A path counts by where it really leads, as the kernel resolves it: each symlink is followed
/// where it stands, a `..` after one goes up from its target, and a dangling link counts as its
/// target (so a write at it is refused when that target is outside, even though `write` replaces
/// the link rather than following it). Roots are resolved the same way, so a root given through
/// a symlink, or a path spelled through one (`/var` for `/private/var` on macOS), compares by its
/// real path. More than 40 links, or a path that isn't absolute, is
/// refused. Each check is made before the access, which gets the path as given.
///
/// A root inside `HOME`, or one that holds it (`/`, `/Users`), makes the jail refuse everything
/// (the home itself is fine): the walk rules, or the root itself, would open that home's own
/// files (DECISIONS 96). `HOME` is the one escadre runs with, the test's temp home in the CLI
/// tests; the harness's `jail_root_allowed` keeps roots away from the real home and the checkout.
///
/// It covers what providers read and write on this machine through [`FileSystem`]. Not jailed:
/// the core's own files (`escadre.yaml`, roles, skills, `.escadre/` state and locks), which go
/// through `std::fs` to the project, a temp dir in every test; and what hosts read and write
/// through the tests' fake `ssh`, which runs `sh` on this machine under the fake hosts' root.
#[cfg(debug_assertions)]
pub struct JailedFs {
    roots: Vec<PathBuf>,
    /// Why every access fails, when a root is inside `HOME` or holds it.
    refused: Option<String>,
}

#[cfg(debug_assertions)]
impl JailedFs {
    /// Jails [`LocalFs`] to `roots`, skipping any that isn't absolute; `home` is `HOME`.
    pub fn new<S: AsRef<str>>(roots: &[S], home: Option<&str>) -> JailedFs {
        let home = home.and_then(|given| Some((given, physical(Path::new(given))?)));
        let mut kept: Vec<PathBuf> = Vec::new();
        let mut refused = None;
        for given in roots.iter().map(AsRef::as_ref) {
            let Some(root) = physical(Path::new(given)) else {
                continue;
            };
            if let Some((home, real_home)) = &home
                && root != *real_home
            {
                if root.starts_with(real_home) {
                    refused.get_or_insert_with(|| {
                        format!("ESCADRE_TEST_FS_ROOTS holds {given}, inside HOME {home}")
                    });
                } else if real_home.starts_with(&root) {
                    refused.get_or_insert_with(|| {
                        format!("ESCADRE_TEST_FS_ROOTS holds {given}, which holds HOME {home}")
                    });
                }
            }
            if !kept.contains(&root) {
                kept.push(root);
            }
        }
        JailedFs {
            roots: kept,
            refused,
        }
    }

    /// `Ok` when `path` really leads under a root, or, unless `write`, where `inspect` walks up to.
    fn check(&self, verb: &str, path: &str, write: bool) -> Result<()> {
        if let Some(refused) = &self.refused {
            return Err(Error::Message(format!("can't {verb} {path}: {refused}")));
        }
        let allowed = physical(Path::new(path)).is_some_and(|real| {
            self.roots.iter().any(|root| real.starts_with(root)) || (!write && self.walked(&real))
        });
        if allowed {
            Ok(())
        } else {
            Err(Error::Message(format!(
                "can't {verb} {path}: it's outside ESCADRE_TEST_FS_ROOTS"
            )))
        }
    }

    /// `path` is an ancestor of a root, or directly in one, or directly in a dot directory of one.
    fn walked(&self, path: &Path) -> bool {
        let parent = path.parent();
        let in_dot_dir = parent
            .and_then(Path::file_name)
            .is_some_and(|name| name.as_encoded_bytes().starts_with(b"."));
        let grandparent = parent.and_then(Path::parent).filter(|_| in_dot_dir);
        // Allowed when one of these is a root or an ancestor of one.
        let candidates = [Some(path), parent, grandparent];
        self.roots.iter().any(|root| {
            candidates
                .iter()
                .flatten()
                .any(|candidate| root.starts_with(candidate))
        })
    }
}

/// Where an absolute `path` really leads, resolved one component at a time as the kernel does: a
/// symlink is replaced by its target (relative to where it stands), dangling or not, and `..`
/// goes up from what came before it, so `link/..` is the parent of the link's target. A part
/// that doesn't exist is taken as written. `None` for a relative path or more than 40 links.
#[cfg(debug_assertions)]
fn physical(path: &Path) -> Option<PathBuf> {
    if !path.is_absolute() {
        return None;
    }
    // What's left to walk, last component first.
    let mut todo: Vec<PathBuf> = steps(path);
    let mut out = PathBuf::from("/");
    let mut links = 0;
    while let Some(step) = todo.pop() {
        if step.as_os_str() == ".." {
            out.pop();
            continue;
        }
        let next = out.join(&step);
        match std::fs::read_link(&next) {
            Ok(target) => {
                links += 1;
                if links > 40 {
                    return None;
                }
                if target.is_absolute() {
                    out = PathBuf::from("/");
                }
                todo.extend(steps(&target));
            }
            Err(_) => out = next,
        }
    }
    Some(out)
}

/// `path`'s names and `..`s, last first, without the root and `.`.
#[cfg(debug_assertions)]
fn steps(path: &Path) -> Vec<PathBuf> {
    let mut steps: Vec<PathBuf> = path
        .components()
        .filter_map(|component| match component {
            Component::ParentDir => Some(PathBuf::from("..")),
            Component::Normal(name) => Some(PathBuf::from(name)),
            Component::RootDir | Component::CurDir | Component::Prefix(_) => None,
        })
        .collect();
    steps.reverse();
    steps
}

#[cfg(debug_assertions)]
impl FileSystem for JailedFs {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.check("read", path, false)?;
        LocalFs.read(path)
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.check("write", path, true)?;
        LocalFs.write(path, content)
    }

    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.check("remove", path, true)?;
        if let Some(boundary) = prune_up_to {
            self.check("remove", boundary, true)?;
        }
        LocalFs.remove(path, prune_up_to)
    }

    fn write_private(&self, path: &str, content: &str) -> Result<()> {
        self.check("write", path, true)?;
        LocalFs.write_private(path, content)
    }

    fn exists(&self, path: &str) -> Result<bool> {
        self.check("check", path, false)?;
        LocalFs.exists(path)
    }

    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.check("list", path, false)?;
        LocalFs.list_dir(path)
    }

    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        self.check("list", path, false)?;
        LocalFs.entries(path)
    }
}

#[cfg(all(test, debug_assertions))]
mod jail_tests {
    use super::*;

    /// A jail as the CLI tests set it, on paths no test creates: the checks read nothing (they
    /// only resolve symlinks, `/tmp` itself being one on macOS).
    fn jail() -> JailedFs {
        JailedFs::new(&["/tmp/project", "/tmp/home", "/tmp/system-root"], None)
    }

    #[test]
    fn allows_the_ancestor_walks_of_inspect_and_nothing_else_outside_the_roots() {
        let jail = jail();
        for path in [
            "/tmp/home/agents/reviewer/AGENTS.md",
            "/tmp/system-root/etc/opencode/opencode.json",
            "/tmp/home/agents/../.codex/config.toml",
            "/tmp",
            "/",
            "/tmp/GEMINI.md",
            "/tmp/.git",
            "/opencode.json",
            "/.opencode/opencode.json",
            "/tmp/.opencode/opencode.json",
            "/etc",
        ] {
            assert_eq!(jail.check("read", path, false), Ok(()), "{path}");
        }
        for path in [
            "/etc/opencode",
            "/etc/opencode/opencode.json",
            "/etc/hosts",
            "/Library/Application Support/Cursor/hooks.json",
            "/tmp/.opencode/agent/review.md",
            "/tmp/elsewhere/notes.md",
            "/tmp/home/../../etc/hosts",
            "/tmp/homework/notes.md",
            "home/AGENTS.md",
            "",
        ] {
            assert_eq!(
                jail.check("read", path, false),
                Err(Error::Message(format!(
                    "can't read {path}: it's outside ESCADRE_TEST_FS_ROOTS"
                ))),
                "{path}"
            );
        }
    }

    #[test]
    fn allows_writes_under_the_roots_only() {
        let jail = jail();
        for path in ["/tmp/home/agents/reviewer/AGENTS.md", "/tmp/project"] {
            assert_eq!(jail.check("write", path, true), Ok(()), "{path}");
        }
        for path in ["/tmp/GEMINI.md", "/opencode.json", "/tmp", "/tmp/.git"] {
            assert_eq!(
                jail.check("write", path, true),
                Err(Error::Message(format!(
                    "can't write {path}: it's outside ESCADRE_TEST_FS_ROOTS"
                ))),
                "{path}"
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;

    #[test]
    fn cleans_up_temp_file_when_hook_fails() {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("test.txt");
        let path_str = path.to_string_lossy();
        let temp = format!("{}.escadre-tmp", path_str);
        let temp_path = Path::new(&temp);

        // Inject an error after the temp file is created
        let result = replace(&path_str, "secret content", Modes::Private, |_| {
            Err(io::Error::other("injected failure"))
        });

        // Should return an error
        assert!(result.is_err());
        assert!(result.unwrap_err().to_string().contains("injected failure"));
        // Temp file should not exist
        assert!(!temp_path.exists());
        // Target should not have been created
        assert!(!path.exists());
    }
}
