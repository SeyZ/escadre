//! Conformance rules 14 and 15 (M8 spec §11, numbered 13 and 14 there), for providers that keep
//! an agent in its workspace. Call [`conformance_workspace`] from a `#[test]`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use super::MemoryFs;
use super::conformance::{Case, check_all};
use crate::kit::import::{HEADER, instruction_body};
use crate::kit::paths::ancestors;
use crate::kit::skills::split_front_matter;
use crate::{
    AgentSpec, DirEntry, FileSystem, HostInfo, InspectState, Provider, ProviderContext, ReadOnlyFs,
    Resource, Secret,
};

#[cfg(test)]
mod tests;

/// Runs everything [`conformance`](super::conformance) runs, then rules 14 and 15, case by case.
/// Panics with `<provider> conformance, <case>: rule <n>, <what failed>` at the first failure.
pub fn conformance_workspace(provider: &dyn Provider, cases: &[Case]) {
    if let Err(message) = check_all_workspace(provider, cases) {
        panic!("{message}");
    }
}

pub(crate) fn check_all_workspace(provider: &dyn Provider, cases: &[Case]) -> Result<(), String> {
    for case in cases {
        check_all(provider, std::slice::from_ref(case))?;
        check_workspace(provider, case)
            .map_err(|what| format!("{} conformance, {}: {what}", provider.name(), case.name))?;
    }
    Ok(())
}

/// The system root `inspect` gets in rule 14.
const SYSTEM_ROOT: &str = "/sys-root";

fn check_workspace(provider: &dyn Provider, case: &Case) -> Result<(), String> {
    let Some(w) = case.agent.workspace.as_deref() else {
        return Err("rule 14, the case has no workspace".into());
    };
    let w = w.trim_end_matches('/');
    let host = case.host.clone().unwrap_or_else(|| HostInfo {
        home: "/home/test".into(),
        env: BTreeMap::new(),
    });
    // The placeholder render, as state hashes it.
    let mut agent = case.agent.clone();
    agent.vars.clear();
    agent.vars = provider
        .materializes(&agent)
        .into_iter()
        .map(|name| {
            let value = Secret::placeholder(&name);
            (name, value)
        })
        .collect();
    let resources = provider
        .render(&agent, &host)
        .map_err(|e| format!("rule 1, render failed: {e}"))?;
    check_ids(provider, &resources, w)?;
    check_writes(provider, &resources, w, &host)?;
    check_inspect(provider, &agent, &resources, w, &host)?;
    check_files(&resources)
}

/// Rule 14: Every id is a file under `W`, and `owns` refuses one that leaves it or isn't a file.
fn check_ids(provider: &dyn Provider, resources: &[Resource], w: &str) -> Result<(), String> {
    for resource in resources {
        let Some(rel) = resource
            .id
            .strip_prefix("file:")
            .and_then(|path| relative(path, w))
            .filter(|rel| !rel.is_empty())
        else {
            return Err(format!("rule 14, {} isn't a file under {w}", resource.id));
        };
        let outside = format!("file:{w}/../{rel}");
        if provider.owns(&outside) {
            return Err(format!(
                "rule 14, {} owns {outside}, outside {w}",
                provider.name()
            ));
        }
        let bare = format!("{w}/{rel}");
        if provider.owns(&bare) {
            return Err(format!(
                "rule 14, {} owns {bare}, which isn't a file: id",
                provider.name()
            ));
        }
    }
    Ok(())
}

/// Rule 14: `write` and `remove` touch only paths under `W`. Rules 3 to 5 already require them to
/// succeed: this rule looks at what they touch.
fn check_writes(
    provider: &dyn Provider,
    resources: &[Resource],
    w: &str,
    host: &HostInfo,
) -> Result<(), String> {
    let fs = MemoryFs::new();
    let recording = Recording::new(&fs);
    let ctx = context(&recording, host, "/", None);
    for resource in resources {
        let _ = provider.write(resource, &ctx);
        if let Some(path) = recording.outside(w) {
            return Err(format!("rule 14, writing {} touched {path}", resource.id));
        }
    }
    for resource in resources {
        let _ = provider.remove(&resource.id, &ctx);
        if let Some(path) = recording.outside(w) {
            return Err(format!("rule 14, removing {} touched {path}", resource.id));
        }
    }
    Ok(())
}

/// Rule 14: `inspect` on an empty file system, with no state, not managed and managed, writes nothing
/// and reads only the home, the system root, `W`, its ancestors, entries in an ancestor or in a
/// dot directory of one, and the absolute paths the host's variables hold.
fn check_inspect(
    provider: &dyn Provider,
    agent: &AgentSpec,
    resources: &[Resource],
    w: &str,
    host: &HostInfo,
) -> Result<(), String> {
    let up = ancestors(w);
    let roots: Vec<&str> = host
        .env
        .values()
        .map(|value| value.trim().trim_end_matches('/'))
        .filter(|value| value.starts_with('/'))
        .collect();
    let allowed = |path: &str| {
        let path = match path.trim_end_matches('/') {
            "" => "/",
            trimmed => trimmed,
        };
        [host.home.as_str(), SYSTEM_ROOT, w]
            .iter()
            .chain(&roots)
            .any(|root| inside(path, root))
            || up.iter().any(|dir| path == dir || entry_of(path, dir))
    };
    let recorded: BTreeSet<String> = resources.iter().map(|r| r.id.clone()).collect();
    let states = [
        ("no state", None),
        ("not managed", Some(InspectState::default())),
        (
            "managed",
            Some(InspectState {
                managed: true,
                recorded,
            }),
        ),
    ];
    for (label, state) in states {
        let fs = MemoryFs::new();
        let recording = inspect_fs(&fs, provider.name());
        let ctx = context(&recording, host, SYSTEM_ROOT, state);
        let inspected = provider.inspect(agent, &ctx);
        let touched = recording.take();
        if let Some((op, path)) = touched
            .iter()
            .find(|(op, _)| matches!(*op, "write" | "remove"))
        {
            return Err(format!("rule 14, inspect ({label}) tried to {op} {path}"));
        }
        inspected.map_err(|e| format!("rule 14, inspect ({label}) failed: {e}"))?;
        if let Some((_, path)) = touched.iter().find(|(_, path)| !allowed(path)) {
            return Err(format!("rule 14, inspect ({label}) touched {path}"));
        }
    }
    Ok(())
}

/// Rule 15: JSON and TOML parse, and instruction files start with the header, without front matter.
fn check_files(resources: &[Resource]) -> Result<(), String> {
    for resource in resources {
        let id = &resource.id;
        if id.ends_with(".json")
            && serde_json::from_str::<serde_json::Value>(&resource.content).is_err()
        {
            return Err(format!("rule 15, {id} isn't valid JSON"));
        }
        if id.ends_with(".toml") && resource.content.parse::<toml_edit::DocumentMut>().is_err() {
            return Err(format!("rule 15, {id} isn't valid TOML"));
        }
        if matches!(resource.label.as_str(), "AGENTS.md" | "GEMINI.md") {
            if !resource.content.starts_with(&format!("{HEADER}\n")) {
                return Err(format!("rule 15, {id} doesn't start with Escadre's header"));
            }
            if split_front_matter(instruction_body(&resource.content)).is_some() {
                return Err(format!("rule 15, {id} has front matter"));
            }
        }
    }
    Ok(())
}

/// `path` relative to `dir` (`""` for `dir` itself), when it's `dir` or under it with no `.`,
/// `..` or empty part.
fn relative<'a>(path: &'a str, dir: &str) -> Option<&'a str> {
    if dir.is_empty() {
        return None;
    }
    if path == dir {
        return Some("");
    }
    let rest = match dir {
        "/" => path.strip_prefix('/')?,
        _ => path.strip_prefix(dir)?.strip_prefix('/')?,
    };
    rest.split('/')
        .all(|part| !matches!(part, "" | "." | ".."))
        .then_some(rest)
}

fn inside(path: &str, dir: &str) -> bool {
    relative(path, dir).is_some()
}

/// `path` is an entry of `dir`, or of a dot directory in it: `/a/AGENTS.md`, `/a/.grok/config.toml`.
fn entry_of(path: &str, dir: &str) -> bool {
    let Some(rest) = relative(path, dir).filter(|rest| !rest.is_empty()) else {
        return false;
    };
    match rest.split_once('/') {
        None => true,
        Some((dot, name)) => dot.starts_with('.') && !name.contains('/'),
    }
}

fn context<'a>(
    fs: &'a dyn FileSystem,
    host: &HostInfo,
    system_root: &str,
    state: Option<InspectState>,
) -> ProviderContext<'a> {
    ProviderContext {
        fs,
        home: host.home.clone(),
        env: host.env.clone(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: system_root.into(),
        state,
    }
}

/// The file system rule 14 hands `inspect`, as the core does: `fs` behind a [`ReadOnlyFs`], with
/// every call noted before the refusal, so an attempted write is still reported.
pub(crate) fn inspect_fs<'a>(fs: &'a MemoryFs, provider: &str) -> Recording<'a> {
    Recording {
        read_only: Some(ReadOnlyFs::new(fs, provider, "inspecting")),
        ..Recording::new(fs)
    }
}

/// A file system that notes every path each call touches before passing it on: `read`, `write`
/// (both kinds), `remove` and its `prune_up_to`, `exists`, `list`.
pub(crate) struct Recording<'a> {
    inner: &'a dyn FileSystem,
    /// When set, calls go through it instead of `inner`.
    read_only: Option<ReadOnlyFs<'a>>,
    seen: Mutex<Vec<(&'static str, String)>>,
}

impl<'a> Recording<'a> {
    fn new(inner: &'a dyn FileSystem) -> Recording<'a> {
        Recording {
            inner,
            read_only: None,
            seen: Mutex::new(Vec::new()),
        }
    }

    fn fs(&self) -> &dyn FileSystem {
        match &self.read_only {
            Some(read_only) => read_only,
            None => self.inner,
        }
    }

    fn note(&self, op: &'static str, path: &str) {
        self.seen
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((op, path.to_string()));
    }

    /// What was touched since the last call, in call order.
    pub(crate) fn take(&self) -> Vec<(&'static str, String)> {
        std::mem::take(&mut *self.seen.lock().unwrap_or_else(|p| p.into_inner()))
    }

    /// The first path touched since the last call that isn't `dir` or under it.
    fn outside(&self, dir: &str) -> Option<String> {
        self.take()
            .into_iter()
            .map(|(_, path)| path)
            .find(|path| !inside(path, dir))
    }
}

impl FileSystem for Recording<'_> {
    fn read(&self, path: &str) -> crate::Result<Option<String>> {
        self.note("read", path);
        self.fs().read(path)
    }
    fn write(&self, path: &str, content: &str) -> crate::Result<()> {
        self.note("write", path);
        self.fs().write(path, content)
    }
    fn write_private(&self, path: &str, content: &str) -> crate::Result<()> {
        self.note("write", path);
        self.fs().write_private(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> crate::Result<()> {
        self.note("remove", path);
        if let Some(stop) = prune_up_to {
            self.note("prune", stop);
        }
        self.fs().remove(path, prune_up_to)
    }
    fn exists(&self, path: &str) -> crate::Result<bool> {
        self.note("exists", path);
        self.fs().exists(path)
    }
    fn list_dir(&self, path: &str) -> crate::Result<Option<Vec<String>>> {
        self.note("list", path);
        self.fs().list_dir(path)
    }
    fn entries(&self, path: &str) -> crate::Result<Option<Vec<DirEntry>>> {
        self.note("list", path);
        self.fs().entries(path)
    }
}
