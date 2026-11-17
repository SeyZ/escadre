//! Walking a folder the way `import` reads skills (M7 spec §7.2): every file, never through a
//! symlink. Hidden entries are skipped, as `apply` never writes or removes them (DECISIONS 73,
//! R16), and what can't be read is named, never dropped and never quoted.

use crate::{DirEntry, EntryKind, FileSystem, SkillFile, SkillSpec, Unsupported};

/// What a walk found under a folder. Paths are posix and relative to the folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Walked {
    /// The regular files, sorted by path as strings, with their content.
    pub files: Vec<SkillFile>,
    /// The symlinks found, never followed.
    pub links: Vec<String>,
    /// What couldn't be listed (`Dir`, `""` for the folder itself) or read (`File`).
    pub unreadable: Vec<DirEntry>,
}

/// `dir/path`, or the one that isn't empty.
fn join(dir: &str, path: &str) -> String {
    if dir.is_empty() {
        path.to_string()
    } else if path.is_empty() {
        dir.to_string()
    } else {
        format!("{dir}/{path}")
    }
}

fn is_hidden(name: &str) -> bool {
    name.starts_with('.')
}

/// Every file under `dir`, through `fs.entries` and `fs.read` only. A missing `dir` is empty.
pub fn walk(fs: &dyn FileSystem, dir: &str) -> Walked {
    let mut walked = Walked::default();
    let mut stack = vec![String::new()];
    while let Some(prefix) = stack.pop() {
        let here = join(dir, &prefix);
        let Ok(entries) = fs.entries(&here) else {
            walked
                .unreadable
                .push(DirEntry::new(prefix.clone(), EntryKind::Dir));
            continue;
        };
        for entry in entries.unwrap_or_default() {
            if is_hidden(&entry.name) {
                continue;
            }
            let relative = join(&prefix, &entry.name);
            match entry.kind {
                EntryKind::Dir => stack.push(relative),
                EntryKind::File => match fs.read(&format!("{dir}/{relative}")) {
                    Ok(content) => walked.files.push(SkillFile {
                        path: relative,
                        content: content.unwrap_or_default(),
                    }),
                    Err(_) => walked
                        .unreadable
                        .push(DirEntry::new(relative, EntryKind::File)),
                },
                EntryKind::Symlink => walked.links.push(relative),
                EntryKind::Other => {}
            }
        }
    }
    walked.files.sort_by(|a, b| a.path.cmp(&b.path));
    walked.links.sort();
    walked
        .unreadable
        .sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    walked
}

/// `<label> is a symbolic link, and Escadre copies files` (§7.2).
pub fn symlink(label: &str) -> Unsupported {
    Unsupported::new(label, "is a symbolic link, and Escadre copies files")
        .with_fix("replace it with the file it points to, or remove it")
}

/// `<label> can't be read` (DECISIONS 43's wording, R17): one file or folder blocks only its
/// agent. Never says why, so no error text reaches the output.
pub fn unreadable(label: &str, kind: EntryKind) -> Unsupported {
    let what = match kind {
        EntryKind::Dir => "folder",
        _ => "file",
    };
    Unsupported::new(label, "can't be read")
        .with_fix(format!("make {label} a readable {what}, or remove it"))
}

/// What [`skills`] found under a skills folder.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Skills {
    /// One per folder that holds a `SKILL.md`, by name.
    pub skills: Vec<SkillSpec>,
    /// The provider id (`file:<path>`) of every file found, loose files and hidden folders at
    /// the root included, so the adoption check sees what Escadre wouldn't write.
    pub ids: Vec<String>,
    /// Why they can't be imported as they are.
    pub problems: Vec<Unsupported>,
}

/// Each skill folder under `root` (`label` is how messages name `root`, e.g. `.claude/skills`):
/// a folder that is a symlink or holds one, one without `SKILL.md`, and anything that can't be
/// read are problems. `root` itself being a symlink is one too, and it's never followed.
pub fn skills(fs: &dyn FileSystem, root: &str, label: &str) -> Skills {
    let mut found = Skills::default();
    let (parent, base) = root.rsplit_once('/').unwrap_or(("", root));
    let root_kind = match fs.entries(if parent.is_empty() { "/" } else { parent }) {
        Ok(entries) => entries
            .unwrap_or_default()
            .into_iter()
            .find(|e| e.name == base)
            .map(|e| e.kind),
        Err(_) => {
            found.problems.push(unreadable(label, EntryKind::Dir));
            return found;
        }
    };
    match root_kind {
        Some(EntryKind::Dir) => {}
        Some(EntryKind::Symlink) => {
            found.problems.push(symlink(label));
            return found;
        }
        _ => return found,
    }
    let Ok(entries) = fs.entries(root) else {
        found.problems.push(unreadable(label, EntryKind::Dir));
        return found;
    };
    for entry in entries.unwrap_or_default() {
        let here = format!("{root}/{}", entry.name);
        // A hidden folder here isn't a skill, but it may be one to the tool: its files are listed
        // so the adoption check names them. A hidden file here, like one inside a skill, is
        // ignored (R16, DECISIONS 81); a hidden symlink may lead to a folder, so it's named.
        if is_hidden(&entry.name) {
            match entry.kind {
                EntryKind::Dir => {
                    let walked = walk(fs, &here);
                    let paths = walked.files.iter().map(|f| f.path.as_str());
                    let mut paths: Vec<&str> = paths
                        .chain(walked.links.iter().map(String::as_str))
                        .collect();
                    paths.sort();
                    found
                        .ids
                        .extend(paths.into_iter().map(|p| format!("file:{here}/{p}")));
                }
                EntryKind::Symlink => found.ids.push(format!("file:{here}")),
                EntryKind::File | EntryKind::Other => {}
            }
            continue;
        }
        let shown = format!("{label}/{}", entry.name);
        match entry.kind {
            EntryKind::Symlink => {
                found.problems.push(symlink(&shown));
                found.ids.push(format!("file:{here}"));
            }
            EntryKind::File => found.ids.push(format!("file:{here}")),
            EntryKind::Other => {}
            EntryKind::Dir => {
                let walked = walk(fs, &here);
                let at = |path: &str| join(&shown, path);
                for path in &walked.links {
                    found.problems.push(symlink(&at(path)));
                    found.ids.push(format!("file:{here}/{path}"));
                }
                for entry in &walked.unreadable {
                    found
                        .problems
                        .push(unreadable(&at(&entry.name), entry.kind));
                }
                found.ids.extend(
                    walked
                        .files
                        .iter()
                        .map(|f| format!("file:{here}/{}", f.path)),
                );
                // A folder that can't be listed already has its row.
                if walked.unreadable.iter().any(|e| e.name.is_empty()) {
                    continue;
                }
                let has_skill_md = walked.files.iter().any(|f| f.path == "SKILL.md")
                    || walked.links.iter().any(|p| p == "SKILL.md")
                    || walked.unreadable.iter().any(|e| e.name == "SKILL.md");
                if !has_skill_md {
                    found.problems.push(
                        Unsupported::new(shown, "has no SKILL.md")
                            .with_fix("add one, or remove the folder"),
                    );
                    continue;
                }
                found.skills.push(SkillSpec {
                    name: entry.name,
                    files: walked.files,
                });
            }
        }
    }
    found
}
