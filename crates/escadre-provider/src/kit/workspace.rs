//! The files Escadre writes in an agent's workspace, and what every M8 provider's `render`,
//! `owns`, `read`, `write` and `remove` share (M8 spec §2.2): every resource is a file under the
//! agent's workspace `W`, with the id `file:` + its absolute path, in one of the shapes its
//! provider declares.

use crate::{Error, ProviderContext, Resource, Result, SkillSpec};

/// The first line of every instruction file Escadre writes (M1 §6).
pub const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->";

/// The instruction file for `role` (M1 §6): the header, an empty line, the role without trailing
/// `\n`s, then one `\n`.
pub fn instruction(role: &str) -> String {
    format!("{HEADER}\n\n{}\n", role.trim_end_matches('\n'))
}

/// Whether `id` is a file of a skill under the skills directory `dir` (`.cursor/skills`):
/// `/<dir>/` after some workspace, then a skill folder (never a hidden one, DECISIONS 81) and a
/// path in it. A workspace that is itself such a directory keeps its own files' rules.
pub fn is_skill_file(id: &str, dir: &str) -> bool {
    let marker = format!("/{dir}/");
    id.match_indices(&marker).any(|(at, _)| {
        let rest = &id[at + marker.len()..];
        at > "file:".len()
            && rest.split_once('/').is_some_and(|(skill, path)| {
                !skill.is_empty() && !skill.starts_with('.') && !path.is_empty()
            })
    })
}

/// A JSON file: the bytes of `serde_json::to_string_pretty(value)`, then `\n`.
pub fn json(value: &serde_json::Value) -> String {
    format!("{value:#}\n")
}

/// The resource `file:<w>/<label>`.
pub fn file(w: &str, label: &str, content: String) -> Resource {
    Resource {
        id: format!("file:{}/{label}", w.trim_end_matches('/')),
        label: label.to_string(),
        content,
        channel: None,
        uploads: Vec::new(),
    }
}

/// Every file of every skill, copied as-is to `<dir>/<skill>/<path>` under `w`, in skills order.
pub fn skill_files(w: &str, dir: &str, skills: &[SkillSpec]) -> Vec<Resource> {
    skills
        .iter()
        .flat_map(|skill| {
            skill.files.iter().map(move |f| {
                file(
                    w,
                    &format!("{dir}/{}/{}", skill.name, f.path),
                    f.content.clone(),
                )
            })
        })
        .collect()
}

/// A kind of file a provider writes, relative to `W`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// A file at this path: `AGENTS.md`, `.cursor/cli.json`.
    File(&'static str),
    /// Any file of a skill folder in this directory: `.cursor/skills` covers
    /// `.cursor/skills/<skill>/<path>`, with at least a skill folder and a file.
    Skills(&'static str),
    /// A file directly in `dir` whose name is longer than `extension` and ends with it: Kimi's
    /// `.kimi-code/agents/<name>.md`.
    Named {
        dir: &'static str,
        extension: &'static str,
    },
}

impl Shape {
    /// The length of each `W` that makes `path` a file of this shape, and whether that file is
    /// in a subdirectory of `W`.
    fn workspaces(&self, path: &str) -> Vec<(usize, bool)> {
        match *self {
            Shape::File(rel) => match path.strip_suffix(rel).and_then(|w| w.strip_suffix('/')) {
                Some(w) if !w.is_empty() => vec![(w.len(), rel.contains('/'))],
                _ => Vec::new(),
            },
            Shape::Skills(dir) => {
                let marker = format!("/{dir}/");
                path.match_indices(&marker)
                    .map(|(at, _)| at)
                    .filter(|&at| at > 0 && path[at + marker.len()..].contains('/'))
                    .map(|at| (at, true))
                    .collect()
            }
            Shape::Named { dir, extension } => {
                let Some((parent, name)) = path.rsplit_once('/') else {
                    return Vec::new();
                };
                let named = name.len() > extension.len() && name.ends_with(extension);
                match parent.strip_suffix(dir).and_then(|w| w.strip_suffix('/')) {
                    Some(w) if named && !w.is_empty() => vec![(w.len(), true)],
                    _ => Vec::new(),
                }
            }
        }
    }
}

/// Where a provider id leads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target<'a> {
    /// The absolute path.
    pub path: &'a str,
    /// `W` for a file in a subdirectory of `W`, `None` for a file at its root (§2.2).
    pub prune_up_to: Option<&'a str>,
}

/// The files a provider writes, by shape.
#[derive(Clone, Copy, Debug)]
pub struct Layout {
    /// The provider, for `<p> doesn't manage <id>`.
    pub provider: &'static str,
    pub shapes: &'static [Shape],
}

impl Layout {
    /// Whether `id` is `file:` + an absolute path of one of the shapes, without `.`, `..` or
    /// empty components. No I/O.
    pub fn owns(&self, id: &str) -> bool {
        self.locate(id).is_some()
    }

    /// The path of `id` and how far `remove` prunes. Of the workspaces a path allows (`W` or a
    /// skill's files can hold the skills directory's name), the deepest: pruning then never
    /// removes a directory above the agent's workspace. Fails with `<p> doesn't manage <id>` for
    /// an id it doesn't own.
    pub fn target<'a>(&self, id: &'a str) -> Result<Target<'a>> {
        self.locate(id)
            .ok_or_else(|| Error::Message(format!("{} doesn't manage {id}", self.provider)))
    }

    pub fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        ctx.fs.read(self.target(id)?.path)
    }

    pub fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        ctx.fs
            .write(self.target(&resource.id)?.path, &resource.content)
    }

    pub fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        let target = self.target(id)?;
        ctx.fs.remove(target.path, target.prune_up_to)
    }

    fn locate<'a>(&self, id: &'a str) -> Option<Target<'a>> {
        let path = id.strip_prefix("file:")?;
        let normal = path
            .strip_prefix('/')
            .is_some_and(|rest| rest.split('/').all(|c| !matches!(c, "" | "." | "..")));
        if !normal {
            return None;
        }
        let (w, nested) = self
            .shapes
            .iter()
            .flat_map(|shape| shape.workspaces(path))
            .max_by_key(|(w, _)| *w)?;
        Some(Target {
            path,
            prune_up_to: nested.then(|| &path[..w]),
        })
    }
}
