//! Paths as providers read and show them, and the paths an M8 `inspect` reads (M8 spec §2.5,
//! §3.2): `~` in messages, a workspace's ancestors and repository root, system paths under the
//! system root, home variables, and file names compared exactly.

use crate::{FileSystem, ProviderContext, Result};

/// `path` with a leading `home` written as `~`, as labels and messages show it.
pub fn tilde(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some("") if !home.is_empty() => "~".into(),
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// `value` with a leading `~/` (or a bare `~`) expanded against `home`.
pub fn expand(value: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match value.strip_prefix('~') {
        Some("") => home.to_string(),
        Some(rest) if rest.starts_with('/') => format!("{home}{rest}"),
        _ => value.to_string(),
    }
}

/// How a message names `path`: the home as `~`, and a path under the system root as the system
/// path it stands for (`/sys-root/etc/opencode` gives `/etc/opencode`), so messages read the
/// same whatever `ESCADRE_SYSTEM_ROOT` is.
pub fn shown(ctx: &ProviderContext, path: &str) -> String {
    let abbreviated = tilde(path, &ctx.home);
    if abbreviated != path {
        return abbreviated;
    }
    let root = ctx.system_root.trim_end_matches('/');
    match path.strip_prefix(root) {
        Some("") if !root.is_empty() => "/".into(),
        Some(rest) if !root.is_empty() && rest.starts_with('/') => rest.to_string(),
        _ => path.to_string(),
    }
}

/// `dir/name`, without doubling the `/` of the root.
pub fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

/// The absolute `path` with its `.` and empty parts dropped and each `..` taking off the part
/// before it, as a tool reads a relative home variable against the folder it runs in.
pub fn lexical(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// The strict parents of `path`, nearest first, ending at `/`.
pub fn ancestors(path: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = path.trim_end_matches('/');
    while let Some((parent, _)) = rest.rsplit_once('/') {
        let parent = parent.trim_end_matches('/');
        found.push(if parent.is_empty() { "/" } else { parent }.to_string());
        rest = parent;
    }
    found
}

/// The repository root `R`: the nearest of `w` and its ancestors holding a `.git` entry,
/// through `exists`.
pub fn repo_root(fs: &dyn FileSystem, w: &str) -> Result<Option<String>> {
    let w = w.trim_end_matches('/');
    for dir in std::iter::once(w.to_string()).chain(ancestors(w)) {
        if fs.exists(&join(&dir, ".git"))? {
            return Ok(Some(dir));
        }
    }
    Ok(None)
}

/// The ancestors of `w` up to the repository root `root`, nearest first and `root` included;
/// empty without a root, or when the root is `w` itself.
pub fn up_to(w: &str, root: Option<&str>) -> Vec<String> {
    let Some(root) = root else {
        return Vec::new();
    };
    let found = ancestors(w);
    match found.iter().position(|dir| dir == root) {
        Some(at) => found[..=at].to_vec(),
        None => Vec::new(),
    }
}

/// The absolute system path `path` (`/etc/opencode`) under `ctx.system_root`. A root of `/`
/// gives `path` itself.
pub fn system(ctx: &ProviderContext, path: &str) -> String {
    join(&ctx.system_root, path.trim_start_matches('/'))
}

/// A home variable as `inspect` reads it (§2.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HomeVar {
    /// Not set, or empty: the tool's default directory applies.
    Unset,
    /// An absolute path, `~/` expanded, without a trailing `/`.
    Path(String),
    /// Set to a path that isn't absolute: warn `<p>/relative-home` and skip what it locates.
    Relative,
}

/// The variable `name` of `ctx.env`, trimmed, with a leading `~/` (or a lone `~`) expanded
/// against the home.
pub fn home_var(ctx: &ProviderContext, name: &str) -> HomeVar {
    let value = ctx.env.get(name).map_or("", |value| value.trim());
    if value.is_empty() {
        return HomeVar::Unset;
    }
    // Without a home, `~` can't be expanded: fail closed.
    if value.starts_with('~') && ctx.home.trim_end_matches('/').is_empty() {
        return HomeVar::Relative;
    }
    let expanded = expand(value, &ctx.home);
    if !expanded.starts_with('/') {
        return HomeVar::Relative;
    }
    match expanded.trim_end_matches('/') {
        "" => HomeVar::Path("/".into()),
        trimmed => HomeVar::Path(trimmed.to_string()),
    }
}

/// The names of `names` that `dir` holds, in `names` order, compared bytewise with its
/// listing. Never `exists`, which ignores case on macOS (§2.5 "Exact names").
pub fn exact_names(fs: &dyn FileSystem, dir: &str, names: &[&str]) -> Result<Vec<String>> {
    let listed = fs.list_dir(dir)?.unwrap_or_default();
    Ok(names
        .iter()
        .filter(|name| listed.iter().any(|entry| entry == *name))
        .map(|name| name.to_string())
        .collect())
}

/// Whether `dir` holds an entry named exactly `name`.
pub fn has_exact_name(fs: &dyn FileSystem, dir: &str, name: &str) -> Result<bool> {
    Ok(!exact_names(fs, dir, &[name])?.is_empty())
}
