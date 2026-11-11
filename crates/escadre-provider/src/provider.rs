use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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

/// The machine an agent runs on, as `render` sees it: that user's home and environment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    pub home: String,
    /// Set variables only.
    pub env: BTreeMap<String, String>,
}

pub struct ProviderContext<'a> {
    pub fs: &'a dyn FileSystem,
    /// Home directory of the user the agent runs as.
    pub home: String,
    /// That user's environment, set variables only.
    pub env: BTreeMap<String, String>,
}

impl ProviderContext<'_> {
    /// The home and environment of this context, for `render`.
    pub fn host(&self) -> HostInfo {
        HostInfo {
            home: self.home.clone(),
            env: self.env.clone(),
        }
    }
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
    /// The files (or other resources) this agent needs on `host`. Pure for built-in providers:
    /// no I/O, and the same input always gives the same output.
    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>>;
    /// A read-only look at the host. Never writes, never runs the agent, never contacts a model.
    /// An error diagnostic stops `plan`, `apply` and `destroy` before anything is written.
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
