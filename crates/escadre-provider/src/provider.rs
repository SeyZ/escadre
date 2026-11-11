use std::collections::BTreeMap;

use crate::{AgentSpec, Diagnostic, Resource, Result};

/// Where providers read and write. Paths are absolute posix paths.
pub trait FileSystem: Send + Sync {
    /// `None` when the file doesn't exist.
    fn read(&self, path: &str) -> Result<Option<String>>;
    /// Creates parent directories.
    fn write(&self, path: &str, content: &str) -> Result<()>;
    /// No-op when the file is missing. With `prune_up_to`, also deletes the parent
    /// directories that are left empty, stopping before `prune_up_to`, which is never removed.
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()>;
}

pub struct ProviderContext<'a> {
    pub fs: &'a dyn FileSystem,
    /// Home directory of the user the agent runs as.
    pub home: String,
    /// That user's environment, set variables only.
    pub env: BTreeMap<String, String>,
}

pub trait Provider: Send + Sync {
    fn name(&self) -> &str;
    /// Environment variables this provider reads from `ctx.env`. On a remote host, `ctx.env`
    /// holds only these, when they are set there.
    fn env(&self) -> &[&str] {
        &[]
    }
    /// Static checks, no I/O.
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic>;
    /// The files (or other resources) this agent needs. Pure for built-in providers.
    fn render(&self, agent: &AgentSpec) -> Result<Vec<Resource>>;
    /// A read-only look at the host. Never writes, never runs the agent, never contacts a model.
    fn inspect(&self, _agent: &AgentSpec, _ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        Ok(Vec::new())
    }
    /// Whether this provider could have written `id`, without any I/O. Escadre checks it before
    /// deleting anything, so an id from a hand-edited state file never reaches `remove`.
    fn owns(&self, _id: &str) -> bool {
        true
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>>;
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()>;
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()>;
}
