use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::http::HttpTransport;
use crate::{
    AgentSpec, Capabilities, DetectContext, Detection, Diagnostic, Error, ImportedAgent,
    ListContext, Resource, Result, Starter,
};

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
    /// M7: entries of a directory without "." and "..", sorted by name (bytewise), symlinks not
    /// followed; `None` if `path` isn't a directory.
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        Err(Error::Message(format!("can't list {path} here")))
    }
}

/// What a directory entry is, without following a symlink.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    pub name: String,
    pub kind: EntryKind,
}

impl DirEntry {
    pub fn new(name: impl Into<String>, kind: EntryKind) -> DirEntry {
        DirEntry {
            name: name.into(),
            kind,
        }
    }
}

/// The file system the core hands `detect` and `list` (M7 spec §3.4): reads go through, and every
/// write fails with `<provider> tried to write while <activity>`.
pub struct ReadOnlyFs<'a> {
    inner: &'a dyn FileSystem,
    refusal: String,
}

impl<'a> ReadOnlyFs<'a> {
    /// `activity` is `detecting` or `listing`.
    pub fn new(inner: &'a dyn FileSystem, provider: &str, activity: &str) -> ReadOnlyFs<'a> {
        ReadOnlyFs {
            inner,
            refusal: format!("{provider} tried to write while {activity}"),
        }
    }

    fn refuse(&self) -> Result<()> {
        Err(Error::Message(self.refusal.clone()))
    }
}

impl FileSystem for ReadOnlyFs<'_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.inner.read(path)
    }
    fn write(&self, _path: &str, _content: &str) -> Result<()> {
        self.refuse()
    }
    fn remove(&self, _path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        self.refuse()
    }
    fn write_private(&self, _path: &str, _content: &str) -> Result<()> {
        self.refuse()
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.inner.exists(path)
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.inner.list_dir(path)
    }
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        self.inner.entries(path)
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

/// M8 spec §3.2: what state knows about the agent `inspect` looks at, on this placement.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InspectState {
    /// State records this agent on this provider at this placement.
    pub managed: bool,
    /// The provider ids of the resources the agent's record and its retiring record hold here.
    pub recorded: BTreeSet<String>,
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
    /// M8: the prefix of absolute system paths (`/etc/...`), `/` unless `ESCADRE_SYSTEM_ROOT`
    /// sets one. The same on every placement.
    pub system_root: String,
    /// M8: what state knows about the agent here. `Some` for `inspect` only.
    pub state: Option<InspectState>,
}

impl ProviderContext<'_> {
    /// The home and environment of this context, for `render`.
    pub fn host(&self) -> HostInfo {
        HostInfo {
            home: self.home.clone(),
            env: self.env.clone(),
        }
    }

    /// The same placement seen through `fs`, such as a [`ReadOnlyFs`] over this one's. Keeps
    /// `http`, `account`, `system_root` and `state`; [`DetectContext::new`] drops `http`, so
    /// detecting sends nothing.
    pub fn with_fs<'b>(&'b self, fs: &'b dyn FileSystem) -> ProviderContext<'b> {
        ProviderContext {
            fs,
            home: self.home.clone(),
            env: self.env.clone(),
            env_present: self.env_present.clone(),
            http: self.http,
            account: self.account.clone(),
            system_root: self.system_root.clone(),
            state: self.state.clone(),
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
    /// M7: whether this provider's tool is installed on the placement (§3.1). Never fails: a probe
    /// error becomes a warning with its code. The default says it can't tell.
    fn detect(&self, _ctx: &DetectContext) -> Detection {
        no_detection(self.name())
    }
    /// M7: the agent `init` writes for this provider (§6.2).
    fn starter(&self) -> Option<Starter> {
        None
    }
    /// M7: the agents on the placement, for `import` (§3.3). Reads only through `ctx.host.fs`
    /// and, for API providers, `GET` requests; never runs anything.
    fn list(&self, _ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        Err(no_listing(self.name()))
    }
    /// M7: one read-only request proving an API account answers with its key. Never contacts a
    /// model.
    fn ping(&self, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    /// M7: the normal form of `text` as the content of resource `id` (§3.5, §4). Import only.
    /// Pure. An error fails closed: `import` never takes a text it couldn't normalize as
    /// equivalent.
    fn normalize(&self, _id: &str, text: &str) -> Result<String> {
        Ok(text.to_string())
    }
}

/// The default `detect` of provider `name`, which can't tell: installed, with a warning. Also what
/// a plugin that predates `detect` gets.
pub(crate) fn no_detection(name: &str) -> Detection {
    Detection {
        installed: true,
        version: None,
        diagnostics: vec![Diagnostic::warning(
            format!("{name}/no-detect"),
            format!("escadre-provider-{name} doesn't say whether its tool is installed"),
        )],
    }
}

/// The default `list` of provider `name`: `import/unsupported`. Also what a plugin that predates
/// `list` gets.
pub(crate) fn no_listing(name: &str) -> Error {
    Diagnostic::error(
        "import/unsupported",
        format!("escadre-provider-{name} can't list its agents"),
    )
    .into()
}
