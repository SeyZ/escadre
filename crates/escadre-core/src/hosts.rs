//! Where resources live: this machine, or one host of a target (M2 spec §5).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::OsString;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use escadre_provider::{Diagnostic, Error, Probe, Provider, ProviderContext, Result};

use crate::api::Accounts;
use crate::probe::{LocalProbe, VERSION_TIMEOUT};
use crate::shown::{self, Kind};
use crate::ssh::{SshFs, SshProbe, SshRunner, ssh_context};
use crate::state::State;
use crate::targets::{Host, ResolvedTarget, parse_host};

/// Gives each placement its `ProviderContext`, without a `state`: the core adds one for
/// `inspect` (M8 spec §3.2).
pub trait Hosts {
    /// The context of `host` (a host key; `None` is this machine). `env` holds only the
    /// `env_keys` that are set there, and `env_present` the `presence_keys` that are set.
    fn context(
        &self,
        host: Option<&str>,
        env_keys: &[String],
        presence_keys: &[String],
    ) -> Result<ProviderContext<'_>>;

    /// How the remote host `key` is reached, when this knows it.
    fn host(&self, _key: &str) -> Option<&Host> {
        None
    }

    /// The context of `provider`'s account whose key is in `key_var` (M6 spec §3.1).
    fn account(&self, provider: &str, key_var: &str) -> Result<ProviderContext<'_>> {
        Err(Error::Message(format!(
            "{key_var} isn't a known {provider} account"
        )))
    }

    /// M7: a fresh probe of `host` (`None` is this machine) for one `detect` (§3.1), so what one
    /// `detect` found is never something another can run.
    fn probe(&self, host: Option<&str>) -> Result<Box<dyn Probe + '_>> {
        Err(Error::Message(format!(
            "can't run anything on {}",
            host.unwrap_or("this machine")
        )))
    }
}

/// The context `provider` works in on `host` (a host key; `None` is this machine) for an agent
/// whose materialized variables are `materialized`. Locally those names are Escadre's own inputs,
/// not this machine's settings, so `env_present` leaves them out (M4 spec §4.5). Plan, apply and
/// drift all reach a host through here, so a provider sees one presence set in every call.
pub(crate) fn provider_context<'h>(
    hosts: &'h dyn Hosts,
    host: Option<&str>,
    provider: &dyn Provider,
    materialized: &[String],
) -> Result<ProviderContext<'h>> {
    let mut ctx = hosts.context(host, &provider.env(), &provider.env_presence())?;
    if host.is_none() {
        ctx.env_present.retain(|name| !materialized.contains(name));
    }
    Ok(ctx)
}

/// A bare context is this machine only, as in M1. Its `env` holds this machine's variables and
/// its `env_present` the names of any others that are set (values that aren't UTF-8); both are
/// filtered to the keys a provider declares. It keeps its `system_root`.
impl Hosts for ProviderContext<'_> {
    fn context(
        &self,
        host: Option<&str>,
        env_keys: &[String],
        presence_keys: &[String],
    ) -> Result<ProviderContext<'_>> {
        match host {
            None => Ok(ProviderContext {
                fs: self.fs,
                home: self.home.clone(),
                env: self
                    .env
                    .iter()
                    .filter(|(key, _)| env_keys.contains(key))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
                env_present: presence_keys
                    .iter()
                    .filter(|key| self.env.contains_key(*key) || self.env_present.contains(*key))
                    .cloned()
                    .collect(),
                http: None,
                account: None,
                system_root: self.system_root.clone(),
                state: None,
            }),
            Some(key) => Err(unknown_host(key)),
        }
    }
}

/// What one `ssh_context` invocation found: `$HOME`, the declared variables, the present names.
type Found = (String, BTreeMap<String, String>, BTreeSet<String>);
/// Each remote host's context, by host key, environment keys and presence keys.
type Contexts = HashMap<(String, Vec<String>, Vec<String>), Result<Found>>;

/// This machine, every host and every account a command may reach. Each remote context is
/// created once (one `ssh` invocation per host, set of environment keys and set of presence keys)
/// and reused, and so is each account's transport. Every context it gives has this machine's
/// `system_root` (M8 spec §3.2).
pub struct HostPool<'a> {
    local: ProviderContext<'a>,
    remotes: Vec<SshFs>,
    contexts: Mutex<Contexts>,
    accounts: Accounts,
    /// M7: the `PATH` this machine's probe searches; `None` finds nothing.
    path: Option<OsString>,
    /// How long this machine's probe waits for `--version`.
    probe_timeout: Duration,
}

impl<'a> HostPool<'a> {
    pub fn new(
        local: ProviderContext<'a>,
        hosts: Vec<Host>,
        run: Arc<dyn SshRunner>,
        control_path: Option<String>,
    ) -> HostPool<'a> {
        HostPool {
            local,
            remotes: hosts
                .into_iter()
                .map(|host| SshFs::new(host, run.clone(), control_path.clone()))
                .collect(),
            contexts: Mutex::new(HashMap::new()),
            accounts: Accounts::none(),
            path: None,
            probe_timeout: VERSION_TIMEOUT,
        }
    }

    /// The pool, probing this machine's `path` (the process's `PATH`).
    pub fn with_path(mut self, path: Option<OsString>) -> HostPool<'a> {
        self.path = path;
        self
    }

    /// The pool, whose local probe waits `timeout` for `--version` instead of 5 seconds: a test
    /// hook (DECISIONS 91 (i)).
    pub fn with_probe_timeout(mut self, timeout: Duration) -> HostPool<'a> {
        self.probe_timeout = timeout;
        self
    }

    /// M7: `ssh … true` on the host `key` (`doctor`'s check 4).
    pub fn answers(&self, key: &str) -> Result<()> {
        self.known_remote(key)?.answers()
    }

    /// The pool, reaching `accounts` too.
    pub fn with_accounts(mut self, accounts: Accounts) -> HostPool<'a> {
        self.accounts = accounts;
        self
    }

    pub fn accounts(&self) -> &Accounts {
        &self.accounts
    }

    /// The hosts `ssh` ran for, in the order the pool knows them.
    pub fn contacted(&self) -> Vec<&Host> {
        self.remotes
            .iter()
            .filter(|fs| fs.contacted())
            .map(SshFs::host)
            .collect()
    }

    fn remote(&self, key: &str) -> Option<&SshFs> {
        self.remotes.iter().find(|fs| fs.host().key == key)
    }

    fn known_remote(&self, key: &str) -> Result<&SshFs> {
        self.remote(key).ok_or_else(|| unknown_host(key))
    }
}

/// `<key> isn't a known host`. A key no host has comes from a state record the config lost, so
/// it's shown as `shown` shows it (DECISIONS 154).
fn unknown_host(key: &str) -> Error {
    Error::Message(format!(
        "{} isn't a known host",
        shown::name(Kind::Host, key)
    ))
}

impl Hosts for HostPool<'_> {
    fn context(
        &self,
        host: Option<&str>,
        env_keys: &[String],
        presence_keys: &[String],
    ) -> Result<ProviderContext<'_>> {
        let Some(key) = host else {
            return self.local.context(None, env_keys, presence_keys);
        };
        let fs = self.known_remote(key)?;
        let mut contexts = self
            .contexts
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let cache_key = (key.to_string(), env_keys.to_vec(), presence_keys.to_vec());
        let (home, env, env_present) = contexts
            .entry(cache_key)
            .or_insert_with(|| {
                ssh_context(fs, env_keys, presence_keys)
                    .map(|ctx| (ctx.home, ctx.env, ctx.env_present))
            })
            .clone()?;
        Ok(ProviderContext {
            fs,
            home,
            env,
            env_present,
            http: None,
            account: None,
            system_root: self.local.system_root.clone(),
            state: None,
        })
    }

    fn host(&self, key: &str) -> Option<&Host> {
        self.remote(key).map(SshFs::host)
    }

    fn account(&self, provider: &str, key_var: &str) -> Result<ProviderContext<'_>> {
        let mut ctx = self.accounts.context(provider, key_var)?;
        ctx.system_root = self.local.system_root.clone();
        Ok(ctx)
    }

    fn probe(&self, host: Option<&str>) -> Result<Box<dyn Probe + '_>> {
        match host {
            None => Ok(Box::new(
                LocalProbe::new(self.path.clone()).with_timeout(self.probe_timeout),
            )),
            Some(key) => Ok(Box::new(SshProbe::new(self.known_remote(key)?))),
        }
    }
}

/// Every host a command may reach: the hosts of `targets` in config order, then the hosts state
/// records (a pending switch's included) that no target lists (`unlisted`). Those are reached
/// with the user and port the first resource on them recorded, else their key alone, and never
/// an identity, so `~/.ssh/config` still applies after a target is removed from the file.
pub fn known_hosts(targets: &[ResolvedTarget], state: &State) -> Vec<Host> {
    let mut hosts: Vec<Host> = Vec::new();
    let recorded = state
        .agents
        .values()
        .flat_map(|agent| agent.records())
        .flat_map(|record| record.resources.values())
        .filter_map(|resource| {
            let host = parse_host(resource.host.as_deref()?).ok()?;
            Some(Host {
                unlisted: true,
                ..host.with_defaults(resource.user.as_deref(), resource.port, None)
            })
        });
    for host in targets
        .iter()
        .flat_map(|t| t.hosts.iter().cloned())
        .chain(recorded)
    {
        if !hosts.iter().any(|h| h.key == host.key) {
            hosts.push(host);
        }
    }
    hosts
}

/// The state key of a resource: the provider id on this machine, `ssh://<host key>/<id>` on a host.
pub fn located_id(host: Option<&str>, id: &str) -> String {
    match host {
        Some(key) => format!("ssh://{key}/{id}"),
        None => id.to_string(),
    }
}

/// The provider id inside a located id.
pub fn provider_id<'a>(host: Option<&str>, located: &'a str) -> &'a str {
    host.and_then(|key| {
        located
            .strip_prefix("ssh://")?
            .strip_prefix(key)?
            .strip_prefix('/')
    })
    .unwrap_or(located)
}

/// The machine `host` reaches, whatever user its key names: the bare host name and the port, 22
/// unless set. `ci-1.internal` and `deploy@ci-1.internal` are one machine; `gateway:2201` and
/// `gateway:2202` are two.
pub(crate) fn machine(host: &Host) -> (String, u16) {
    (host.host.clone(), host.port.unwrap_or(22))
}

/// Where a resource sits: its machine (`None` for this one) and its provider id.
pub(crate) type Place = (Option<(String, u16)>, String);

/// The machine a host key names on `port`, else the key's own port, else 22.
pub(crate) fn key_machine(key: &str, port: Option<u16>) -> (String, u16) {
    match parse_host(key) {
        Ok(host) => (host.host, port.or(host.port).unwrap_or(22)),
        // No target can list such a key, so no rendered resource shares its machine.
        Err(_) => (key.to_string(), 22),
    }
}

/// Where the resource `located`, on `host` (a host key), is reached now: the machine the key's
/// connection reaches (from the key alone when `hosts` doesn't know it), and its provider id.
pub(crate) fn reached_place(hosts: &dyn Hosts, host: Option<&str>, located: &str) -> Place {
    let on = host.map(|key| {
        hosts
            .host(key)
            .map_or_else(|| key_machine(key, None), machine)
    });
    (on, provider_id(host, located).to_string())
}

/// How output names a resource: `<host key>:<label>` on a remote host, the label on this machine.
pub fn display_label(host: Option<&str>, label: &str) -> String {
    match host {
        Some(key) => format!("{key}:{label}"),
        None => label.to_string(),
    }
}

/// Keeps the first `ssh/unreachable` of each host: once a host is down, every later operation on
/// it fails the same way.
pub(crate) fn dedupe_unreachable(diagnostics: &mut Vec<Diagnostic>) {
    let mut seen = HashSet::new();
    diagnostics.retain(|d| {
        d.code != "ssh/unreachable" || d.host.as_ref().is_none_or(|h| seen.insert(h.clone()))
    });
}
