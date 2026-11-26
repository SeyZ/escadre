//! What a command sets up before it reaches a tool, a host or an account: the current and home
//! directories, the secrets and providers a config needs, `ssh` and its master connections, and
//! this machine as providers see it. `plan`, `apply` and the other config commands, `import`,
//! `doctor` and `init` all start here, so each sets them up the same way.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use escadre_core::{
    Host, HostPool, LoadedConfig, ProviderResolver, Registry, Resolution, Secrets, SpawnSsh,
    SshRunner, State, StateConfig, VERSION_TIMEOUT, key_variables, known_values, referenced_names,
    ssh_exit_args, values_of_names, written_names,
};
use escadre_provider::{Diagnostic, FileSystem, ProviderContext};

use crate::mask::Masker;
use crate::paths::{local_fs, system_root};
use crate::providers::{Providers, registry};
use crate::report::Report;

/// Variables Claude tools read an Anthropic key from, whatever the config uses (M6 spec §3.6).
const ANTHROPIC_KEYS: [&str; 2] = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"];

/// The current directory, or `runtime/cwd`.
pub(crate) fn current_dir() -> Result<PathBuf, Box<Diagnostic>> {
    std::env::current_dir().map_err(|e| {
        Box::new(Diagnostic::error(
            "runtime/cwd",
            format!("can't read the current directory: {e}"),
        ))
    })
}

/// Your home directory, or `runtime/home`.
pub(crate) fn home_dir() -> Result<PathBuf, Box<Diagnostic>> {
    std::env::home_dir().ok_or_else(|| {
        Box::new(
            Diagnostic::error("runtime/home", "can't find your home directory")
                .with_fix("set HOME, then rerun"),
        )
    })
}

/// This machine as providers see it: its file system (in a debug build, jailed by
/// `ESCADRE_TEST_FS_ROOTS`), `home`, `env`, the name of every variable set here (`env_present`
/// reports names only, values ignored), and the system root `env` gives, which `HostPool` hands
/// every placement (M8 spec §3.2).
pub(crate) fn local_context(
    home: String,
    env: BTreeMap<String, String>,
) -> ProviderContext<'static> {
    // Chosen once per process: every command builds this context from the same environment.
    static FS: OnceLock<Box<dyn FileSystem>> = OnceLock::new();
    let system_root = system_root(&env);
    ProviderContext {
        fs: FS.get_or_init(|| local_fs(&env)).as_ref(),
        home,
        env,
        env_present: std::env::vars_os()
            .filter_map(|(key, _)| key.into_string().ok())
            .collect(),
        http: None,
        account: None,
        system_root,
        state: None,
    }
}

/// `hosts`, whose probe searches this process's `PATH` and waits `probe_timeout` for an answer:
/// the pool of a command that detects tools.
pub(crate) fn probing<'a>(hosts: HostPool<'a>, env: &BTreeMap<String, String>) -> HostPool<'a> {
    hosts
        .with_path(std::env::var_os("PATH"))
        .with_probe_timeout(probe_timeout(env))
}

/// What a command that loaded a config reads values and providers through.
pub(crate) struct Session<'a> {
    /// Secret values: this process's environment, then `.env` (M4 spec §2.1).
    pub(crate) secrets: Arc<Secrets>,
    /// Every variable that may hold a key whatever the config and state name.
    pub(crate) defaults: Vec<String>,
    pub(crate) providers: Providers<'a>,
}

impl<'a> Session<'a> {
    /// Plugins print masked with every value Escadre could know (DECISIONS 46, 60).
    pub(crate) fn new(
        config: &'a LoadedConfig,
        state: Option<&'a State>,
        env: &BTreeMap<String, String>,
        report: &Report,
        masker: &Masker,
    ) -> Session<'a> {
        Session::with(
            config,
            state,
            Secrets::new(env.clone(), config),
            report,
            masker,
        )
    }

    /// `plan --offline`'s: values come from this process's environment only, so neither a plugin
    /// start nor anything else opens `.env` (DECISIONS 129 R1).
    pub(crate) fn offline(
        config: &'a LoadedConfig,
        state: Option<&'a State>,
        env: &BTreeMap<String, String>,
        report: &Report,
        masker: &Masker,
    ) -> Session<'a> {
        Session::with(
            config,
            state,
            Secrets::env_only(env.clone()),
            report,
            masker,
        )
    }

    fn with(
        config: &'a LoadedConfig,
        state: Option<&'a State>,
        secrets: Secrets,
        report: &Report,
        masker: &Masker,
    ) -> Session<'a> {
        let secrets = Arc::new(secrets);
        let defaults = default_keys(&registry());
        let providers = Providers::new(
            std::env::var_os("PATH"),
            report.plugin_stderr(),
            masker.clone(),
            Box::new(known(config, state, secrets.clone(), defaults.clone())),
        );
        // With shared state, a provider only the state names is a built-in or one the config
        // declares (DECISIONS 154 (a)).
        let providers = match config.state_config() {
            StateConfig::Git { .. } => {
                providers.declaring(config.raw.agents.values().map(|a| a.provider.clone()))
            }
            StateConfig::Local => providers,
        };
        Session {
            secrets,
            defaults,
            providers,
        }
    }

    /// `ssh` as `host_ssh` sets it up, with one master connection per host when `env` allows.
    pub(crate) fn ssh(
        &self,
        config: &LoadedConfig,
        resolution: &Resolution,
        state: &State,
        masker: &Masker,
        env: &BTreeMap<String, String>,
    ) -> Ssh {
        Ssh {
            runner: host_ssh(
                config,
                resolution,
                state,
                &self.providers,
                &self.defaults,
                masker,
                &self.secrets,
            ),
            control_path: control_path(env),
        }
    }
}

/// How a command reaches hosts: `ssh`, and the path of each host's master connection.
pub(crate) struct Ssh {
    runner: Arc<dyn SshRunner>,
    control_path: Option<String>,
}

impl Ssh {
    /// This machine and `hosts`, reached through this `ssh`.
    pub(crate) fn pool<'a>(&self, local: ProviderContext<'a>, hosts: Vec<Host>) -> HostPool<'a> {
        HostPool::new(local, hosts, self.runner.clone(), self.control_path.clone())
    }

    /// Closes the master connection of every host `hosts` reached, before exiting (M2 spec §4).
    pub(crate) fn close(&self, hosts: &HostPool) {
        if let Some(control_path) = &self.control_path {
            for host in hosts.contacted() {
                self.runner.run(&ssh_exit_args(host, control_path), None);
            }
        }
    }
}

/// Every variable that may hold a key whatever the config and state name: the default key
/// variable of each service in `registry`, then `ANTHROPIC_KEYS`, each once. What a plugin prints
/// never shows their values (DECISIONS 60), and `ssh` starts without them (M6 spec §3.6).
pub(crate) fn default_keys(registry: &Registry) -> Vec<String> {
    let defaults = registry.services().iter().map(|s| s.key_env);
    let mut names: Vec<String> = Vec::new();
    for name in defaults.chain(ANTHROPIC_KEYS) {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// What no `git` Escadre runs for the shared state may see (M9 spec §7.4), each once and in this
/// order: every variable `config` references, what it materializes (with a `resolution`), the
/// key variables of its accounts, then `defaults`. Git's environment is allowlisted anyway
/// (DECISIONS 131 (1)); this is what the masker learns before git runs, and the scrub kept on
/// top of the allowlist.
pub(crate) fn git_hidden(
    config: &LoadedConfig,
    resolution: Option<&Resolution>,
    state: &State,
    providers: &dyn ProviderResolver,
    defaults: &[String],
) -> Vec<String> {
    let written = resolution
        .map(|resolution| written_names(config, resolution, state))
        .unwrap_or_default();
    let mut hidden: Vec<String> = Vec::new();
    let names = referenced_names(config)
        .into_iter()
        .chain(written)
        .chain(key_variables(config, state, providers))
        .chain(defaults.iter().cloned());
    for name in names {
        if !hidden.contains(&name) {
            hidden.push(name);
        }
    }
    hidden
}

/// Every value Escadre could know before a plugin starts: the config's, state's and `.env`'s,
/// then those of `defaults` (DECISIONS 46, 60). `Providers` reads it when the first plugin starts,
/// so whatever one prints is masked whatever the command, API keys included.
fn known<'a>(
    config: &'a LoadedConfig,
    state: Option<&'a State>,
    secrets: Arc<Secrets>,
    defaults: Vec<String>,
) -> impl Fn() -> Vec<(String, String)> + 'a {
    move || {
        let mut known = known_values(config, state, &secrets);
        for pair in values_of_names(&defaults, &secrets) {
            if !known.contains(&pair) {
                known.push(pair);
            }
        }
        known
    }
}

/// `ssh` for a command that may reach hosts (M2 spec §4, M4 spec §2.4, M6 spec §3.6): started
/// without every variable whose value Escadre could have written on a host, so a `SendEnv` line
/// in your ssh config can't forward one, and what a host prints is masked with their values,
/// found the first time a host's line is shown. Nor any variable that may hold an API key
/// (`defaults` included): keys are never written to a host, so host output isn't masked with them.
fn host_ssh(
    config: &LoadedConfig,
    resolution: &Resolution,
    state: &State,
    providers: &dyn ProviderResolver,
    defaults: &[String],
    masker: &Masker,
    secrets: &Arc<Secrets>,
) -> Arc<dyn SshRunner> {
    let names = written_names(config, resolution, state);
    let mut hidden = names.clone();
    let keys = key_variables(config, state, providers);
    for name in keys.into_iter().chain(defaults.iter().cloned()) {
        if !hidden.contains(&name) {
            hidden.push(name);
        }
    }
    let shown = masker.clone();
    let ssh: Arc<dyn SshRunner> = Arc::new(
        SpawnSsh::default()
            .without_env(hidden)
            .masking(Arc::new(move |line: &str| shown.apply_to_host_output(line))),
    );
    let found = secrets.clone();
    masker.add_host_values_later(Box::new(move || values_of_names(&names, &found)));
    ssh
}

/// One master connection per host for the whole run, closed before exiting (M2 spec §4).
fn control_path(env: &BTreeMap<String, String>) -> Option<String> {
    (env.get("ESCADRE_SSH_MULTIPLEX").map(String::as_str) != Some("0"))
        .then(|| format!("/tmp/escadre-{}-%C", std::process::id()))
}

/// How long this machine's probe waits for `--version`: 5 seconds, or in a debug build the
/// seconds `ESCADRE_TEST_PROBE_TIMEOUT` gives, a test hook so a fake tool answers on a loaded
/// machine (DECISIONS 91 (i)). A release build never changes it.
#[cfg(debug_assertions)]
fn probe_timeout(env: &BTreeMap<String, String>) -> Duration {
    env.get("ESCADRE_TEST_PROBE_TIMEOUT")
        .and_then(|s| s.parse().ok())
        .map_or(VERSION_TIMEOUT, Duration::from_secs)
}

#[cfg(not(debug_assertions))]
fn probe_timeout(_env: &BTreeMap<String, String>) -> Duration {
    VERSION_TIMEOUT
}
