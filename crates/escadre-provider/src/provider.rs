use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::http::HttpTransport;
use crate::{AgentSpec, Capabilities, Diagnostic, Error, Resource, Result};

/// What an applied change did to an agent, for `Provider::gateway_hint`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChangeAction {
    Create,
    Update,
    Destroy,
}

/// Where providers read and write. Paths are absolute posix paths.
pub trait FileSystem: Send + Sync {
    /// `None` when the file doesn't exist.
    fn read(&self, path: &str) -> Result<Option<String>>;
    /// Creates parent directories.
    fn write(&self, path: &str, content: &str) -> Result<()>;
    /// No-op when the file is missing. With `prune_up_to`, also deletes the parent
    /// directories that are left empty, stopping before `prune_up_to`, which is never removed.
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()>;
    /// Like `write`, but the file is created with mode 600 and new parent directories with 700.
    /// For files that hold secret values. A file system that can't do that refuses.
    fn write_private(&self, path: &str, _content: &str) -> Result<()> {
        Err(Error::Message(format!("can't write {path} privately here")))
    }
    /// True if a file or directory exists at `path`. Never reads it.
    fn exists(&self, path: &str) -> Result<bool> {
        Err(Error::Message(format!("can't check {path} here")))
    }
    /// Entry names of a directory, sorted by bytes; `None` if it isn't a directory.
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        Err(Error::Message(format!("can't list {path} here")))
    }
}

/// The machine an agent runs on, as `render` sees it: that user's home and environment.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    pub home: String,
    /// Set variables only.
    pub env: BTreeMap<String, String>,
}

/// The account an API placement reaches (M6 spec §4.2): who holds its key, and where requests go.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    /// `None`: the provider's default account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// The variable holding the key, e.g. `PROD_ANTHROPIC_API_KEY`. Never its value.
    pub key_var: String,
    /// Effective, without a trailing `/`.
    pub base_url: String,
}

pub struct ProviderContext<'a> {
    pub fs: &'a dyn FileSystem,
    /// Home directory of the user the agent runs as.
    pub home: String,
    /// That user's environment: the provider's declared `env` keys that are set.
    pub env: BTreeMap<String, String>,
    /// Names from the provider's `env_presence()` that are set on the host. Never values.
    pub env_present: BTreeSet<String>,
    /// M6: the account's transport, for API placements only; `None` in `plan` without the key.
    pub http: Option<&'a dyn HttpTransport>,
    /// M6: the account, for API placements only.
    pub account: Option<Account>,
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
    /// Environment variables this provider reads. The names returned here will be available
    /// in `ctx.env` when set on the host.
    fn env(&self) -> Vec<String> {
        Vec::new()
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
    /// What this provider can enforce. The default has no channels.
    fn capabilities(&self) -> Capabilities {
        Capabilities::default()
    }
    /// Variables whose values this provider writes to the host for `agent`, in first-use order.
    /// Only names the agent's channels or tools reference.
    fn materializes(&self, _agent: &AgentSpec) -> Vec<String> {
        Vec::new()
    }
    /// Host variables whose presence (never value) `inspect` needs to check.
    fn env_presence(&self) -> Vec<String> {
        Vec::new()
    }
    /// How to name what serves the agent's channels, e.g. `the OpenClaw gateway`. `None`:
    /// `the <provider> gateway for <agent>`. An error stops the plan before anything is written.
    fn gateway_name(&self, _agent: &str) -> Result<Option<String>> {
        Ok(None)
    }
    /// One line printed after an applied change of an agent with channels. An error stops the plan
    /// before anything is written.
    fn gateway_hint(&self, _agent: &str, _action: ChangeAction) -> Result<Option<String>> {
        Ok(None)
    }
    /// The fix of `resource/unmanaged` for this resource; `None` keeps M1's. An error stops the
    /// plan before anything is written.
    fn unmanaged_fix(&self, _agent: &AgentSpec, _resource: &Resource) -> Result<Option<String>> {
        Ok(None)
    }
    /// One line printed after an applied change of any agent (M6 spec §3.7). Called after the
    /// write, with the context of the agent's placement. A plugin gets an empty context instead:
    /// no home, no environment, and a file system that refuses every call.
    fn apply_note(
        &self,
        _agent: &str,
        _action: ChangeAction,
        _ctx: &ProviderContext,
    ) -> Result<Option<String>> {
        Ok(None)
    }
    /// Warnings from the last write or remove that succeeded anyway. Called after each change.
    fn take_warnings(&self) -> Vec<Diagnostic> {
        Vec::new()
    }
}
