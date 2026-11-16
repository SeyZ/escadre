use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use clap::Parser;
use escadre_core::{
    Accounts, DriftKind, HostPool, Hosts, LoadedConfig, LocalFs, PlanInputs, ProviderResolver,
    Registry, Resolution, Secrets, SpawnSsh, SshRunner, State, StateLock, ThreadSleeper,
    VERSION_TIMEOUT, ValueMode, Values, accounts_in_use, agent_statuses, apply_plan_with,
    compute_plan_with, config_keys, config_not_found, core_order, detect_drift_with, find_config,
    has_errors, key_variables, known_hosts, known_values, load_config, plan_columns, plan_texts,
    read_state, resolve_config, resolve_values, ssh_exit_args, state_keys, status_exit_code,
    system_processes, values_of_names, written_names,
};
use escadre_provider::{Diagnostic, HostInfo, ProviderContext};

use crate::api::UreqConnector;
use crate::cli::{Cli, Command};
use crate::color::color_enabled;
use crate::mask::{Masker, install_panic_hook};
use crate::paths::{absolutize, display_path};
use crate::prompt::confirm;
use crate::providers::{Providers, registry};
use crate::report::Report;

/// Variables Claude tools read an Anthropic key from, whatever the config uses (M6 spec §3.6).
const ANTHROPIC_KEYS: [&str; 2] = ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"];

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

/// Every value Escadre could know before a plugin starts: the config's, state's and `.env`'s,
/// then those of `defaults` (DECISIONS 46, 60). `Providers` reads it when the first plugin starts,
/// so whatever one prints is masked whatever the command, API keys included.
pub(crate) fn known<'a>(
    config: &'a LoadedConfig,
    state: Option<&'a State>,
    secrets: &'a Secrets,
    defaults: &'a [String],
) -> impl Fn() -> Vec<(String, String)> + 'a {
    move || {
        let mut known = known_values(config, state, secrets);
        for pair in values_of_names(defaults, secrets) {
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
pub(crate) fn host_ssh(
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

/// The accounts `command` reaches: `GET`s only for every command but `apply` and `destroy`, so a
/// command that reads can't change an account whatever a provider asks (DECISIONS 91 (f)).
fn accounts_for(command: &Command, accounts: Accounts) -> Accounts {
    match command {
        Command::Apply { .. } | Command::Destroy => accounts,
        _ => accounts.get_only(),
    }
}

/// One master connection per host for the whole run, closed before exiting (M2 spec §4).
pub(crate) fn control_path(env: &BTreeMap<String, String>) -> Option<String> {
    (env.get("ESCADRE_SSH_MULTIPLEX").map(String::as_str) != Some("0"))
        .then(|| format!("/tmp/escadre-{}-%C", std::process::id()))
}

/// How long this machine's probe waits for `--version`: 5 seconds, or in a debug build the
/// seconds `ESCADRE_TEST_PROBE_TIMEOUT` gives, a test hook so a fake tool answers on a loaded
/// machine (DECISIONS 91 (i)). A release build never changes it.
#[cfg(debug_assertions)]
pub(crate) fn probe_timeout(env: &BTreeMap<String, String>) -> Duration {
    env.get("ESCADRE_TEST_PROBE_TIMEOUT")
        .and_then(|s| s.parse().ok())
        .map_or(VERSION_TIMEOUT, Duration::from_secs)
}

#[cfg(not(debug_assertions))]
pub(crate) fn probe_timeout(_env: &BTreeMap<String, String>) -> Duration {
    VERSION_TIMEOUT
}

/// Runs one command and returns the exit code: 0 success, 1 error, 2 drift found.
pub fn main(args: impl IntoIterator<Item = OsString>) -> u8 {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) => {
            let _ = error.print();
            // `--help` and `--version` go to stdout and succeed; usage errors exit 1, not clap's 2.
            return if error.use_stderr() { 1 } else { 0 };
        }
    };
    let env: BTreeMap<String, String> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    // One masker for stdout, stderr, the `--json` document, plugin stderr and panics, filled as
    // soon as values are resolved (M4 spec §2.4).
    let masker = Masker::default();
    install_panic_hook(masker.clone(), Arc::new(Mutex::new(std::io::stderr())));
    let report = if cli.json {
        Report::json(cli.command.name(), masker.clone())
    } else {
        let color = color_enabled(&env, std::io::stdout().is_terminal());
        Report::text(color, masker.clone())
    };
    // Every plugin is stopped, and its stderr read to the end, when `run` returns: only then
    // does the `--json` document get printed.
    let code = match &cli.command {
        Command::Init { example } => {
            crate::init::run(&cli, example.as_deref(), &env, &report, &masker)
        }
        Command::Doctor => crate::doctor::run(&cli, env, &report, &masker),
        Command::Import {
            names,
            provider,
            on,
            path,
            rename,
        } => {
            let args = crate::import::Args {
                names,
                provider: provider.as_deref(),
                on: on.as_deref(),
                paths: path,
                rename: rename.as_deref(),
            };
            crate::import::run(&cli, &args, env, &report, &masker)
        }
        _ => run(&cli, env, &report, &masker),
    };
    report.finish(code)
}

fn run(cli: &Cli, env: BTreeMap<String, String>, report: &Report, masker: &Masker) -> u8 {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(e) => {
            return report.fail(Diagnostic::error(
                "runtime/cwd",
                format!("can't read the current directory: {e}"),
            ));
        }
    };
    let path: PathBuf = match &cli.config {
        Some(path) => absolutize(&cwd, path),
        None => match find_config(&cwd) {
            Some(path) => path,
            None => return report.fail(config_not_found()),
        },
    };
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    let loaded = load_config(&path, &display_path(&cwd, &path));
    report.diagnostics(&loaded.diagnostics);
    let Some(config) = loaded.config else {
        return 1;
    };
    // `apply` and `destroy` hold the state lock from before they read state until they end, on
    // success or error (M7 spec §10). It drops last, once everything below is done.
    let _lock = match cli.command {
        Command::Apply { .. } | Command::Destroy => {
            match StateLock::acquire(&config.dir, cli.command.name(), &*system_processes()) {
                Ok((lock, warning)) => {
                    report.diagnostics(warning.as_slice());
                    Some(lock)
                }
                Err(error) => return report.fail(error.into_diagnostic("state/lock-failed")),
            }
        }
        _ => None,
    };
    let Some(home) = std::env::home_dir() else {
        return report.fail(
            Diagnostic::error("runtime/home", "can't find your home directory")
                .with_fix("set HOME, then rerun"),
        );
    };
    // This machine, as local agents render for it (M3 spec §1).
    let host = HostInfo {
        home: home.to_string_lossy().into_owned(),
        env,
    };
    // Secret values come from this process's environment, then `.env` (M4 spec §2.1).
    let secrets = Arc::new(Secrets::new(host.env.clone(), &config));
    let state = read_state(&config.dir);
    let defaults = default_keys(&registry());
    let providers = Providers::new(
        std::env::var_os("PATH"),
        report.plugin_stderr(),
        masker.clone(),
        Box::new(known(&config, state.as_ref().ok(), &secrets, &defaults)),
    );
    let resolution = resolve_config(&config, &providers, &host);
    let checks = resolution.all_diagnostics();
    // Without errors, `plan`, `apply` and `status` show these with the secret checks, in M4 spec
    // §3's order.
    let later = matches!(
        cli.command,
        Command::Plan | Command::Apply { .. } | Command::Status
    ) && !has_errors(&checks);
    if !later {
        report.diagnostics(&checks);
        if has_errors(&checks) {
            return 1;
        }
    }
    if cli.command == Command::Validate {
        let names = resolution.agents.iter().map(|a| a.spec.name.clone());
        report.valid(&config.file_name(), names.collect());
        return 0;
    }
    let state = match &state {
        Ok(state) => state,
        Err(error) => {
            if later {
                report.diagnostics(&checks);
            }
            return report.fail(error.clone().into_diagnostic("state/invalid"));
        }
    };
    let control_path = control_path(&host.env);
    let ssh = host_ssh(
        &config,
        &resolution,
        state,
        &providers,
        &defaults,
        masker,
        &secrets,
    );
    // Every variable set here, by name: `env_present` reports names only, values ignored.
    let present = std::env::vars_os()
        .filter_map(|(key, _)| key.into_string().ok())
        .collect();
    // Every account the command may reach, each with its own client (M6 spec §3.5). Base URL
    // overrides and proxies come from this process's environment, never from `.env`.
    let accounts = accounts_for(
        &cli.command,
        Accounts::new(
            accounts_in_use(&resolution.agents, state, &providers),
            &host.env,
            Arc::new(UreqConnector::new(&host.env)),
            Arc::new(ThreadSleeper),
        ),
    );
    let local = ProviderContext {
        fs: &LocalFs,
        home: host.home,
        env: host.env,
        env_present: present,
        http: None,
        account: None,
    };
    let hosts = HostPool::new(
        local,
        known_hosts(&resolution.targets, state),
        ssh.clone(),
        control_path.clone(),
    )
    .with_accounts(accounts);
    let run = Run {
        cli,
        config: &config,
        state,
        providers: &providers,
        hosts: &hosts,
        accounts: hosts.accounts(),
        report,
        secrets: &secrets,
        masker,
    };
    let code = match cli.command {
        Command::Drift => run.drift(),
        Command::Status => run.status(&resolution),
        Command::Destroy => run.change(None),
        _ => run.change(Some(&resolution)),
    };
    if let Some(control_path) = &control_path {
        for host in hosts.contacted() {
            ssh.run(&ssh_exit_args(host, control_path), None);
        }
    }
    code
}

/// What a command after `validate` works with.
struct Run<'a> {
    cli: &'a Cli,
    config: &'a LoadedConfig,
    state: &'a State,
    providers: &'a dyn ProviderResolver,
    hosts: &'a dyn Hosts,
    /// The accounts `hosts` reaches: they get the keys a command resolves.
    accounts: &'a Accounts,
    report: &'a Report,
    secrets: &'a Secrets,
    masker: &'a Masker,
}

impl Run<'_> {
    /// `drift` (M1 spec §10), through the values of the variables state records (M4 spec §6.7).
    fn drift(&self) -> u8 {
        let mut values = Values::default();
        let broken = values.add_recorded(self.state, self.secrets);
        self.masker.add(&values.values);
        self.accounts.add_keys(&values.values);
        // A broken `.env` stops here: the values it holds aren't unset, they're unknown. So does a
        // value that breaks a rule: it's set, so "isn't set" would be wrong. And so does a key
        // found in what drift prints, which it masks from then on.
        let collisions = values.key_collisions(self.state, self.config);
        let mut found = values.diagnostics;
        found.extend(broken);
        found.extend(collisions);
        self.report.diagnostics(&found);
        if has_errors(&found) {
            return 1;
        }
        let out = detect_drift_with(self.state, self.providers, self.hosts, &values.values);
        self.report.diagnostics(&out.diagnostics);
        if has_errors(&out.diagnostics) {
            return 1;
        }
        self.report.drift(&out.items);
        // Only what changed exits 2; a resource left unchecked doesn't.
        let changed = out.items.iter().any(|i| i.kind != DriftKind::Unchecked);
        if changed { 2 } else { 0 }
    }

    /// `status` (M7 spec §8): what `plan` and `drift` would find, one word per agent. It reads
    /// like `plan` (values in plan mode, the keys of configured accounts, recorded values) and
    /// never writes, locks, prompts or makes the value render.
    fn status(&self, r: &Resolution) -> u8 {
        let (config, state) = (self.config, self.state);
        let mut values = resolve_values(r, config, self.secrets, ValueMode::Plan);
        let keys = config_keys(r, self.providers);
        values.resolve_keys(&keys, self.secrets, ValueMode::Plan, config);
        // Reported as `drift` reports it: a recorded value that breaks a rule isn't used.
        let broken = values.add_recorded(state, self.secrets);
        self.masker.add(&values.values);
        self.accounts.add_keys(&values.values);
        let mut core = r.channel_diagnostics.clone();
        core.extend(values.diagnostics.iter().cloned());
        let inputs = PlanInputs {
            values: values.values.clone(),
            refuse_handovers: false,
            for_apply: false,
            config: Some(config),
        };
        let plan = compute_plan_with(&r.agents, state, self.providers, self.hosts, &inputs);
        core.extend(plan.channel_diagnostics.iter().cloned());
        let texts = plan_texts(config, &r.agents, &plan.plan, state);
        core.extend(values.collisions(texts.iter().map(String::as_str), config));
        let mut found = core_order(core, &config.display_path);
        found.extend(r.diagnostics.iter().cloned());
        found.extend(plan.diagnostics.iter().cloned());
        let drift = detect_drift_with(state, self.providers, self.hosts, &values.values);
        // Then what only `drift` finds, each once. `plan` and `drift` each name the first agent
        // a down host or failing account stops, and config and state may list them in another
        // order: the same failure for another agent isn't new.
        let anyone = |d: &Diagnostic| Diagnostic {
            agent: None,
            ..d.clone()
        };
        let drifted = broken
            .into_iter()
            .chain(values.key_collisions(state, config))
            .chain(drift.diagnostics.iter().cloned());
        for d in drifted {
            if !found.iter().any(|f| anyone(f) == anyone(&d)) {
                found.push(d);
            }
        }
        self.report.diagnostics(&found);
        let lines = agent_statuses(&r.agents, state, &plan, &drift, &found, &values.unusable);
        self.report.status(&lines);
        status_exit_code(&lines, &found)
    }

    /// `plan`, `apply` and, without a resolution, `destroy` (M1 spec §8, §9, §11, M4 spec §6).
    fn change(&self, resolution: Option<&Resolution>) -> u8 {
        let (cli, config, state, report) = (self.cli, self.config, self.state, self.report);
        let apply = matches!(cli.command, Command::Apply { .. });
        let handover = matches!(cli.command, Command::Apply { handover: true });
        // `destroy` reads no values, only the keys of the accounts it may remove from (M6 spec
        // §3.2, DECISIONS 60).
        let mut values = Values::default();
        let recorded_keys = state_keys(state, config, self.providers);
        let (agents, mut core, mut checks) = match resolution {
            Some(r) => {
                let mode = if apply {
                    ValueMode::Apply
                } else {
                    ValueMode::Plan
                };
                values = resolve_values(r, config, self.secrets, mode);
                let mut keys = config_keys(r, self.providers);
                // `apply` may reach every account state records (a move, a removal), so it needs
                // their keys before anything is sent; `plan` reads those below, quietly.
                if apply {
                    keys.extend(recorded_keys);
                }
                values.resolve_keys(&keys, self.secrets, mode, config);
                // Quietly: no agent in the config asks for these, and one that breaks a rule is
                // just not used.
                let _ = values.add_recorded(state, self.secrets);
                (
                    r.agents.as_slice(),
                    r.channel_diagnostics.clone(),
                    r.diagnostics.clone(),
                )
            }
            None => {
                values.resolve_keys(&recorded_keys, self.secrets, ValueMode::Apply, config);
                (&[][..], Vec::new(), Vec::new())
            }
        };
        self.masker.add(&values.values);
        self.accounts.add_keys(&values.values);
        core.extend(values.diagnostics.iter().cloned());
        let inputs = PlanInputs {
            values: values.values.clone(),
            refuse_handovers: apply && !handover,
            for_apply: apply,
            config: Some(config),
        };
        let out = compute_plan_with(agents, state, self.providers, self.hosts, &inputs);
        core.extend(out.channel_diagnostics.iter().cloned());
        // The recorded values and the keys are masked with too, so they're checked like the
        // others: in `destroy` too, which reads keys.
        let texts = plan_texts(config, agents, &out.plan, state);
        core.extend(values.collisions(texts.iter().map(String::as_str), config));
        let mut found = core_order(core, &config.display_path);
        found.append(&mut checks);
        found.extend(out.diagnostics.iter().cloned());
        report.diagnostics(&found);
        // Never applied with an error, whoever found it: a provider failing to name its gateway
        // or give its hint or fix included.
        if has_errors(&found) {
            return 1;
        }
        report.plan(&out.plan, &config.file_name());
        if cli.command == Command::Plan {
            return 0;
        }
        // With no changes there's nothing to confirm or report, but the hashes of files that
        // already match are still recorded.
        let silent = out.plan.changes.is_empty();
        let (verb, question) = match cli.command {
            Command::Destroy => ("destroy", "  Destroy these agents? (y/N) "),
            _ => ("apply", "  Apply these changes? (y/N) "),
        };
        if !cli.yes && !silent {
            // `--json` never prompts, and neither does a pipe.
            if report.is_json()
                || !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
            {
                return report.fail(
                    Diagnostic::error(
                        format!("{verb}/needs-confirmation"),
                        format!("refusing to {verb} without confirmation"),
                    )
                    .with_fix(format!("run escadre {verb} --yes")),
                );
            }
            report.out("\n");
            let confirmed = confirm(
                question,
                &mut std::io::stdin().lock(),
                &mut std::io::stdout(),
            )
            .unwrap_or(false);
            if !confirmed {
                report.out("  Nothing changed.\n");
                return 0;
            }
        }
        if !silent {
            report.applying();
        }
        let columns = plan_columns(&out.plan);
        let result = apply_plan_with(
            &out.plan,
            state,
            &config.dir,
            self.providers,
            self.hosts,
            &mut |c, after| {
                // A provider's warnings point into escadre.yaml like its checks do, when the
                // agent is still there: one only state records has no place in it.
                let mut after = after.clone();
                if config.raw.agents.contains_key(&c.agent) {
                    for d in &mut after.warnings {
                        if d.location.is_none() && !d.path.is_empty() {
                            d.location = Some(config.locate(&d.path));
                        }
                    }
                }
                report.applied(c, &columns, &after)
            },
        );
        match result {
            Ok(_) if silent => 0,
            Ok(_) => {
                report.done(&out.plan);
                0
            }
            Err(error) => report.fail(error.into_diagnostic("apply/failed")),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use escadre_core::{
        AgentState, ApiAuth, ApiClient, ApiService, Connector, ResourceState, SshOutput,
        hash_content,
    };
    use escadre_provider::http::{HttpResponse, Method};
    use escadre_provider::testing::MemoryFs;
    use escadre_provider::{AgentSpec, Error, Provider, Resource, Result};
    use tempfile::TempDir;

    use super::*;

    const CLOUD: ApiService = ApiService {
        provider: "cloud",
        base_url: "https://api.cloud.test",
        base_url_env: "ESCADRE_CLOUD_BASE_URL",
        key_env: "CLOUD_API_KEY",
        auth: ApiAuth::Bearer,
        routes: &["/v1/agents"],
    };

    /// An API provider that logs each call it gets, and whether its account could be reached.
    #[derive(Default)]
    struct Cloud {
        calls: Mutex<Vec<String>>,
    }

    impl Cloud {
        fn log(&self, call: &str, ctx: &ProviderContext) {
            let how = match ctx.http {
                Some(_) => "with the key",
                None => "without it",
            };
            self.calls.lock().unwrap().push(format!("{call} {how}"));
        }
    }

    impl Provider for Cloud {
        fn name(&self) -> &str {
            "cloud"
        }
        fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
            Vec::new()
        }
        fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
            Ok(Vec::new())
        }
        fn read(&self, _id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
            self.log("read", ctx);
            Ok(Some("Research.\n".into()))
        }
        fn write(&self, _resource: &Resource, ctx: &ProviderContext) -> Result<()> {
            self.log("write", ctx);
            Ok(())
        }
        fn remove(&self, _id: &str, ctx: &ProviderContext) -> Result<()> {
            self.log("remove", ctx);
            Ok(())
        }
    }

    /// `Cloud`, registered as an API provider.
    struct Resolver(Arc<Cloud>);

    impl ProviderResolver for Resolver {
        fn builtins(&self) -> Vec<String> {
            vec!["cloud".into()]
        }
        fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
            let cloud: Arc<dyn Provider> = self.0.clone();
            Ok((name == "cloud").then_some(cloud))
        }
        fn api_service(&self, provider: &str) -> Option<ApiService> {
            (provider == "cloud").then_some(CLOUD)
        }
    }

    /// Clients that send nothing: `Cloud` never sends.
    struct Offline;

    impl ApiClient for Offline {
        fn exchange(
            &self,
            _method: Method,
            _url: &str,
            _headers: &[(String, String)],
            _body: &[u8],
        ) -> std::result::Result<HttpResponse, String> {
            Err("offline".into())
        }
    }

    impl Connector for Offline {
        fn connect(&self, _base_url: &str) -> Result<Box<dyn ApiClient>> {
            Ok(Box::new(Offline))
        }
    }

    /// Runs `args` with `researcher` recorded in the account whose key `CLOUD_API_KEY` holds, set
    /// in the environment, and returns the calls `Cloud` got.
    fn calls(args: &[&str]) -> Vec<String> {
        let dir = TempDir::new().unwrap();
        let path = dir.path().join("escadre.yaml");
        std::fs::write(&path, "agents: {}\n").unwrap();
        let config = load_config(&path, "escadre.yaml").config.unwrap();
        let mut state = State::empty();
        let resource = ResourceState {
            label: "agents/researcher".into(),
            account: Some("CLOUD_API_KEY".into()),
            hash: hash_content("Research.\n"),
            ..ResourceState::default()
        };
        let id = "api://CLOUD_API_KEY/cloud://agents/researcher".to_string();
        let record = AgentState {
            provider: "cloud".into(),
            resources: [(id, resource)].into_iter().collect(),
            ..AgentState::default()
        };
        state.agents.insert("researcher".into(), record);
        let cloud = Arc::new(Cloud::default());
        let providers = Resolver(cloud.clone());
        let env = BTreeMap::from([
            ("CLOUD_API_KEY".to_string(), "sk-canary-31d0a2".to_string()),
            (
                CLOUD.base_url_env.to_string(),
                "http://127.0.0.1:9".to_string(),
            ),
        ]);
        let secrets = Secrets::new(env.clone(), &config);
        let accounts = Accounts::new(
            accounts_in_use(&[], &state, &providers),
            &env,
            Arc::new(Offline),
            Arc::new(ThreadSleeper),
        );
        let fs = MemoryFs::new();
        let local = ProviderContext {
            fs: &fs,
            home: String::new(),
            env: BTreeMap::new(),
            env_present: Default::default(),
            http: None,
            account: None,
        };
        let ssh: Arc<dyn SshRunner> =
            Arc::new(|_: &[String], _: Option<&str>| -> SshOutput { unreachable!("no host") });
        let hosts = HostPool::new(local, vec![], ssh, None).with_accounts(accounts);
        let cli = Cli::try_parse_from(args).unwrap();
        let masker = Masker::default();
        let report = Report::json(cli.command.name(), masker.clone());
        let run = Run {
            cli: &cli,
            config: &config,
            state: &state,
            providers: &providers,
            hosts: &hosts,
            accounts: hosts.accounts(),
            report: &report,
            secrets: &secrets,
            masker: &masker,
        };
        let code = match cli.command {
            Command::Drift => run.drift(),
            _ => run.change(None),
        };
        assert_eq!(code, 0, "{args:?}");
        cloud.calls.lock().unwrap().clone()
    }

    #[test]
    fn gives_accounts_the_keys_each_command_resolves() {
        assert_eq!(calls(&["escadre", "drift"]), ["read with the key"]);
        assert_eq!(
            calls(&["escadre", "destroy", "--yes"]),
            ["remove with the key"]
        );
    }

    #[test]
    fn hides_and_masks_the_default_key_of_every_registered_service() {
        assert_eq!(
            default_keys(&registry()),
            ["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN"]
        );
        let mut more = registry();
        more.register_api(CLOUD);
        assert_eq!(
            default_keys(&more),
            ["ANTHROPIC_API_KEY", "CLOUD_API_KEY", "ANTHROPIC_AUTH_TOKEN"]
        );
    }

    /// DECISIONS 65: an agent on the default account, with no base URL override, while tests ask
    /// for loopback only. Its client is refused before it's built, and nothing is ever sent:
    /// `context` builds a client, never a request.
    #[test]
    fn refuses_the_default_base_url_before_connecting_while_tests_run() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("researcher.md"), "Research.\n").unwrap();
        let path = dir.path().join("escadre.yaml");
        std::fs::write(
            &path,
            "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./researcher.md\n",
        )
        .unwrap();
        let config = load_config(&path, "escadre.yaml").config.unwrap();
        let masker = Masker::default();
        let report = Report::json("plan", masker.clone());
        let providers = Providers::new(None, report.plugin_stderr(), masker, Box::new(Vec::new));
        let resolution = resolve_config(&config, &providers, &HostInfo::default());
        assert_eq!(resolution.all_diagnostics(), []);
        let env = BTreeMap::from([("ESCADRE_TEST_LOOPBACK_ONLY".to_string(), "1".to_string())]);
        let accounts = Accounts::new(
            accounts_in_use(&resolution.agents, &State::empty(), &providers),
            &env,
            Arc::new(UreqConnector::new(&env)),
            Arc::new(ThreadSleeper),
        );
        accounts.add_keys(&BTreeMap::from([(
            "ANTHROPIC_API_KEY".to_string(),
            "sk-ant-canary-5e1b7c".to_string(),
        )]));
        let refused = accounts
            .context("claude-managed-agents", "ANTHROPIC_API_KEY")
            .err();
        assert_eq!(
            refused,
            Some(Error::from(
                Diagnostic::error(
                    "api/unreachable",
                    "can't reach https://api.anthropic.com: ESCADRE_TEST_LOOPBACK_ONLY is set, so only 127.0.0.1 and [::1] are reachable",
                )
                .with_fix("check your network connection, and ESCADRE_ANTHROPIC_BASE_URL if you set it")
            ))
        );
    }

    /// DECISIONS 91 (f): `plan`, `drift` and `status` reach accounts through transports that
    /// refuse anything but a `GET` before sending it, as `import` and `doctor` do.
    #[test]
    fn reads_accounts_with_gets_only_unless_it_applies_or_destroys() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("researcher.md"), "Research.\n").unwrap();
        let path = dir.path().join("escadre.yaml");
        std::fs::write(
            &path,
            "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./researcher.md\n",
        )
        .unwrap();
        let config = load_config(&path, "escadre.yaml").config.unwrap();
        let masker = Masker::default();
        let report = Report::json("plan", masker.clone());
        let providers = Providers::new(None, report.plugin_stderr(), masker, Box::new(Vec::new));
        let resolution = resolve_config(&config, &providers, &HostInfo::default());
        // A closed loopback port: nothing answers there.
        let env = BTreeMap::from([
            ("ESCADRE_TEST_LOOPBACK_ONLY".to_string(), "1".to_string()),
            (
                "ESCADRE_ANTHROPIC_BASE_URL".to_string(),
                "http://127.0.0.1:9".to_string(),
            ),
        ]);
        let post = escadre_provider::http::HttpRequest {
            method: escadre_provider::http::Method::Post,
            path: "/v1/agents".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        for command in [Command::Plan, Command::Drift, Command::Status] {
            let accounts = accounts_for(
                &command,
                Accounts::new(
                    accounts_in_use(&resolution.agents, &State::empty(), &providers),
                    &env,
                    Arc::new(UreqConnector::new(&env)),
                    Arc::new(ThreadSleeper),
                ),
            );
            accounts.add_keys(&BTreeMap::from([(
                "ANTHROPIC_API_KEY".to_string(),
                "sk-ant-canary-5e1b7c".to_string(),
            )]));
            let ctx = accounts
                .context("claude-managed-agents", "ANTHROPIC_API_KEY")
                .unwrap();
            let refused = ctx
                .http
                .unwrap()
                .send(&post)
                .err()
                .map(|e: Error| e.to_string());
            assert_eq!(
                refused.as_deref(),
                Some("claude-managed-agents sent a POST request, and this command only reads"),
                "{command:?}"
            );
        }
    }
}
