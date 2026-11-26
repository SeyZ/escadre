use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use clap::Parser;
use escadre_core::{
    Accounts, DriftKind, Hosts, LoadedConfig, LockInfo, PlanInputs, PlanMode, ProviderResolver,
    Render, Resolution, Secrets, ShowLine, Snapshot, State, StateConfig, StateStore, StoreSetup,
    ThreadSleeper, ValueMode, Values, accounts_in_use, agent_statuses, apply_through,
    compute_plan_with, config_files, config_keys, config_not_found, core_order, detect_drift_with,
    find_config, has_errors, imported_diagnostics, imported_view, known_hosts, load_config,
    open_store, owner_missing, plan_columns, plan_texts, read_state, resolve_config_with,
    resolve_values, state_keys, status_exit_code, values_of_names,
};
use escadre_provider::{Diagnostic, Error, HostInfo, ProviderContext};

use crate::api::UreqConnector;
use crate::cli::{Cli, Command};
use crate::color::color_enabled;
use crate::mask::{Masker, install_panic_hook};
use crate::paths::{absolutize, display_path};
use crate::prompt::confirm;
use crate::report::Report;
use crate::setup::{Session, current_dir, git_hidden, home_dir, local_context};

/// The accounts `command` reaches: `GET`s only for every command but `apply` and `destroy`, so a
/// command that reads can't change an account whatever a provider asks (DECISIONS 91 (f)).
fn accounts_for(command: &Command, accounts: Accounts) -> Accounts {
    match command {
        Command::Apply { .. } | Command::Destroy { .. } => accounts,
        _ => accounts.get_only(),
    }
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
    if cli.command == (Command::Plan { offline: true }) {
        report.mark_offline();
    }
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
            owner,
            ..
        } => {
            let args = crate::import::Args {
                names,
                provider: provider.as_deref(),
                on: on.as_deref(),
                paths: path,
                rename: rename.as_deref(),
                owner: owner.as_deref(),
            };
            crate::import::run(&cli, &args, env, &report, &masker)
        }
        Command::State { command } => crate::state::run(&cli, command, &env, &report, &masker),
        Command::Owners { add } => crate::owners::run(&cli, add, env, &report, &masker),
        _ => run(&cli, env, &report, &masker),
    };
    report.finish(code)
}

fn run(cli: &Cli, env: BTreeMap<String, String>, report: &Report, masker: &Masker) -> u8 {
    let Some(config) = load(cli, report) else {
        return 1;
    };
    let home = match home_dir() {
        Ok(home) => home,
        Err(error) => return report.fail(*error),
    };
    // This machine, as local agents render for it (M3 spec §1).
    let host = HostInfo {
        home: home.to_string_lossy().into_owned(),
        env,
    };
    // Read quietly, without the lock, for what the session must know before the config resolves:
    // the state the command works on is read through the store below. A shared state is read
    // only there, once the config is valid, and the local file it ignores never is (M9 spec §7.1).
    let state = match config.state_config() {
        StateConfig::Local => read_state(&config.dir).ok(),
        StateConfig::Git { .. } => None,
    };
    // `plan --offline` reads no value, `.env` included, and renders nothing (M9 spec §6.2).
    let offline = cli.command == (Command::Plan { offline: true });
    let (session, render) = if offline {
        let session = Session::offline(&config, state.as_ref(), &host.env, report, masker);
        (session, Render::No)
    } else {
        let session = Session::new(&config, state.as_ref(), &host.env, report, masker);
        (session, Render::Yes)
    };
    let providers = &session.providers;
    let mut resolution = resolve_config_with(&config, providers, &host, render);
    // `owner/missing` (M9 spec §3.3) comes after the config's other diagnostics.
    if let Command::Validate { .. }
    | Command::Plan { .. }
    | Command::Apply { .. }
    | Command::Destroy { .. } = cli.command
    {
        let strict = matches!(cli.command, Command::Validate { strict: true });
        resolution
            .diagnostics
            .extend(owner_missing(&config, strict));
    }
    let checks = resolution.all_diagnostics();
    // Without errors, `plan`, `apply` and `status` show these with the secret checks, in M4 spec
    // §3's order.
    let later = matches!(
        cli.command,
        Command::Plan { .. } | Command::Apply { .. } | Command::Status
    ) && !has_errors(&checks);
    if !later {
        report.diagnostics(&checks);
        if has_errors(&checks) {
            return 1;
        }
    }
    if let Command::Validate { .. } = cli.command {
        let names = resolution.agents.iter().map(|a| a.spec.name.clone());
        report.valid(&config.file_name(), names.collect());
        return 0;
    }
    let setup = store_setup(
        cli,
        &config,
        &resolution,
        &session,
        &host.env,
        report,
        masker,
    );
    let mut store = Store::new(open_store(&config, setup));
    // M9 spec §7.1 steps 2 to 4, once the config is valid: `apply` and `destroy` lock before they
    // read the state, and hold the lock until they end, whatever the outcome.
    if cli.command.locks() && !store.lock_for(cli, &config, &host.env, report) {
        return 1;
    }
    let state = match store.state(report) {
        Ok(state) => state,
        Err(error) => {
            if later {
                report.diagnostics(&checks);
            }
            report.fail(*error);
            return store.release(1, report);
        }
    };
    // What `State.imported` holds (M9 spec §7.7): said right after the read, then every command
    // but `destroy` plans on the view, where a configured agent's imported record is its own.
    let configured: Vec<&str> = resolution
        .agents
        .iter()
        .map(|a| a.spec.name.as_str())
        .collect();
    let git = matches!(config.state_config(), StateConfig::Git { .. });
    let found = imported_diagnostics(
        &state,
        &configured,
        &store.inner.location(),
        git,
        &config.file_name(),
    );
    if has_errors(&found) {
        if later {
            report.diagnostics(&checks);
        }
        report.diagnostics(&found);
        return store.release(1, report);
    }
    report.diagnostics(&found);
    let (state, imported) = match cli.command {
        Command::Destroy { .. } => (state, Vec::new()),
        _ => imported_view(&state, &configured),
    };
    let state = &state;
    // Read as `plan` reads, through the store and unlocked; then nothing that could read `.env` or
    // reach a host or an account: no `ssh`, accounts or this machine's context.
    if offline {
        return plan_offline(&config, &resolution, state, providers, report);
    }
    let ssh = session.ssh(&config, &resolution, state, masker, &host.env);
    // Every account the command may reach, each with its own client (M6 spec §3.5). Base URL
    // overrides and proxies come from this process's environment, never from `.env`.
    let accounts = accounts_for(
        &cli.command,
        Accounts::new(
            accounts_in_use(&resolution.agents, state, providers),
            &host.env,
            Arc::new(UreqConnector::new(&host.env)),
            Arc::new(ThreadSleeper),
        ),
    );
    let local = local_context(host.home, host.env);
    let hosts = ssh
        .pool(local, known_hosts(&resolution.targets, state))
        .with_accounts(accounts);
    let run = Run {
        cli,
        config: &config,
        state,
        imported: &imported,
        providers,
        hosts: &hosts,
        accounts: hosts.accounts(),
        report,
        secrets: &session.secrets,
        masker,
    };
    let code = match cli.command {
        Command::Drift => run.drift(),
        Command::Status => run.status(&resolution, &store.inner.location()),
        Command::Destroy { .. } => run.change(None, &mut *store.inner),
        _ => run.change(Some(&resolution), &mut *store.inner),
    };
    ssh.close(&hosts);
    store.release(code, report)
}

/// What `config`'s store is opened with: with the git backend, the masker knows every value git
/// must never see before git runs, so a line it prints is masked before it's cut (M9 spec §7.4).
/// `plan --offline`'s secrets are the environment's only: `.env` stays closed (DECISIONS 129 R1).
pub(crate) fn store_setup<'a>(
    cli: &Cli,
    config: &LoadedConfig,
    resolution: &Resolution,
    session: &Session,
    env: &'a BTreeMap<String, String>,
    report: &Report,
    masker: &Masker,
) -> StoreSetup<'a> {
    let StateConfig::Git { remote, .. } = config.state_config() else {
        return StoreSetup {
            env,
            hidden: Vec::new(),
            init: false,
            take_over: false,
            mask: None,
        };
    };
    report.shared_state(&remote, config.locate(&["state".into()]));
    let hidden = git_hidden(
        config,
        Some(resolution),
        &State::empty(),
        &session.providers,
        &session.defaults,
    );
    masker.add_found(&values_of_names(&hidden, &session.secrets));
    StoreSetup {
        env,
        hidden,
        init: cli.command.init_state(),
        take_over: cli.command.takes_over(),
        mask: Some(masking(masker)),
    }
}

/// How the git backend shows a line git printed: through `masker`, before the line is cut.
pub(crate) fn masking(masker: &Masker) -> ShowLine {
    let masker = masker.clone();
    Arc::new(move |line: &str| masker.apply(line))
}

/// The config `--config` names, else the nearest `escadre.yaml`, loaded, with its diagnostics
/// reported. `None` once it can't be found or has errors, reported.
pub(crate) fn load(cli: &Cli, report: &Report) -> Option<LoadedConfig> {
    let cwd = match current_dir() {
        Ok(cwd) => cwd,
        Err(error) => {
            report.fail(*error);
            return None;
        }
    };
    let path: PathBuf = match &cli.config {
        Some(path) => absolutize(&cwd, path),
        None => match find_config(&cwd) {
            Some(path) => path,
            None => {
                report.fail(config_not_found());
                return None;
            }
        },
    };
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    let loaded = load_config(&path, &display_path(&cwd, &path));
    report.diagnostics(&loaded.diagnostics);
    loaded.config
}

/// The command's state store, which unlocks when it goes if the command locked it (M9 spec §7.1
/// step 10): `release` reports how the unlock went, and dropping the store without it unlocks
/// silently, so no early return or panic leaves this run's lock behind.
pub(crate) struct Store {
    pub(crate) inner: Box<dyn StateStore>,
    locked: bool,
}

impl Store {
    pub(crate) fn new(inner: Box<dyn StateStore>) -> Store {
        Store {
            inner,
            locked: false,
        }
    }

    /// Steps 2 to 4: check the checkout, remove the lock `--force-unlock` names, then lock with
    /// this run's record. `false` once one of them failed, reported.
    pub(crate) fn lock_for(
        &mut self,
        cli: &Cli,
        config: &LoadedConfig,
        env: &BTreeMap<String, String>,
        report: &Report,
    ) -> bool {
        self.check_checkout(config, report)
            && self.force_unlock(cli, report)
            && self.lock(cli, env, report)
    }

    /// Step 2: the checkout `config` is read from (§7.5 steps 1 to 3). `false` once it failed,
    /// reported.
    pub(crate) fn check_checkout(&mut self, config: &LoadedConfig, report: &Report) -> bool {
        // The files checked are the ones read only because `load` canonicalizes the config path
        // first: keep that for any new caller.
        match self.inner.check_checkout(&config_files(config)) {
            Ok(()) => true,
            Err(error) => {
                report.fail(error.into_diagnostic("state/git-failed"));
                false
            }
        }
    }

    /// Step 3: removes the lock `--force-unlock` names, if given. `false` once it failed,
    /// reported.
    pub(crate) fn force_unlock(&mut self, cli: &Cli, report: &Report) -> bool {
        if let Some(id) = cli.command.force_unlock() {
            match self.inner.force_unlock(id) {
                Ok(done) => report.diagnostics(&[done.diagnostic]),
                Err(error) => {
                    report.fail(error.into_diagnostic("state/unlock-failed"));
                    return false;
                }
            }
        }
        true
    }

    /// Step 4: locks with this run's record. `false` once it failed, reported.
    pub(crate) fn lock(
        &mut self,
        cli: &Cli,
        env: &BTreeMap<String, String>,
        report: &Report,
    ) -> bool {
        match self
            .inner
            .lock(LockInfo::this_run(cli.command.lock_command(), env))
        {
            Ok(warnings) => {
                self.locked = true;
                report.diagnostics(&warnings);
                true
            }
            // M7's code for a lock that can't be created; a held one is `state/locked` already.
            Err(error) => {
                report.fail(error.into_diagnostic("state/lock-failed"));
                false
            }
        }
    }

    /// Step 5: the state now, with what the read warns about reported. Read under the lock, it's
    /// also checked for where it came from (§7.5 step 4). Err: the error to report.
    fn state(&mut self, report: &Report) -> Result<State, Box<Diagnostic>> {
        self.snapshot(report, &[]).map(|snapshot| snapshot.state)
    }

    /// `state`, with the bytes and everything else the read found; what it warns about but
    /// `said` holds already isn't reported again.
    pub(crate) fn snapshot(
        &mut self,
        report: &Report,
        said: &[Diagnostic],
    ) -> Result<Snapshot, Box<Diagnostic>> {
        let snapshot = self
            .inner
            .read()
            .map_err(|e| self.failed(e.into_diagnostic("state/invalid")))?;
        let new: Vec<Diagnostic> = snapshot
            .diagnostics
            .iter()
            .filter(|d| !said.contains(d))
            .cloned()
            .collect();
        report.diagnostics(&new);
        if self.locked {
            self.inner
                .check_source(&snapshot)
                .map_err(|e| Box::new(e.into_diagnostic("state/git-failed")))?;
        }
        Ok(snapshot)
    }

    /// Saves `state` under the lock. Err: the error to report; after `state/lock-lost` this run
    /// has no lock left to remove, as after a read.
    pub(crate) fn save(&mut self, state: &State) -> Result<(), Box<Diagnostic>> {
        self.inner
            .save(state)
            .map_err(|e| self.failed(e.into_diagnostic("state/write-failed")))
    }

    /// `d`, boxed, from a read or save under the lock. After `state/lock-lost` the lock is
    /// someone else's now, or gone: this run has none left to remove.
    fn failed(&mut self, d: Diagnostic) -> Box<Diagnostic> {
        if d.code == "state/lock-lost" {
            self.locked = false;
        }
        Box::new(d)
    }

    /// Unlocks if this run locked, and returns `code`, or 1 when the unlock fails
    /// (`state/unlock-failed`, after everything else the command printed).
    pub(crate) fn release(mut self, code: u8, report: &Report) -> u8 {
        if !std::mem::take(&mut self.locked) {
            return code;
        }
        match self.inner.unlock() {
            Ok(warnings) => {
                report.diagnostics(&warnings);
                code
            }
            Err(error) => report.fail(error.into_diagnostic("state/unlock-failed")),
        }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if self.locked {
            let _ = self.inner.unlock();
        }
    }
}

/// `plan --offline` (M9 spec §6.2): the config against the recorded state only, through hosts that
/// refuse everything. Its diagnostics come in `plan`'s order (M4 spec §3), without the secret
/// checks, since it reads no value.
fn plan_offline(
    config: &LoadedConfig,
    r: &Resolution,
    state: &State,
    providers: &dyn ProviderResolver,
    report: &Report,
) -> u8 {
    let inputs = PlanInputs {
        config: Some(config),
        mode: PlanMode::Offline,
        ..PlanInputs::default()
    };
    let out = compute_plan_with(&r.agents, state, providers, &NoHosts, &inputs);
    let mut core = r.channel_diagnostics.clone();
    core.extend(out.channel_diagnostics.iter().cloned());
    let mut found = core_order(core, &config.display_path);
    found.extend(r.diagnostics.iter().cloned());
    found.extend(out.diagnostics.iter().cloned());
    report.diagnostics(&found);
    if has_errors(&found) {
        return 1;
    }
    report.plan(&out.plan, &config.file_name());
    0
}

/// The hosts `plan --offline` can reach: none, this machine included.
struct NoHosts;

impl Hosts for NoHosts {
    fn context(
        &self,
        host: Option<&str>,
        _env_keys: &[String],
        _presence_keys: &[String],
    ) -> escadre_provider::Result<ProviderContext<'_>> {
        Err(Error::Message(format!(
            "plan --offline doesn't reach {}",
            host.unwrap_or("this machine")
        )))
    }
}

/// What a command after `validate` works with.
struct Run<'a> {
    cli: &'a Cli,
    config: &'a LoadedConfig,
    state: &'a State,
    /// The agents whose record `state` took from `State.imported` (M9 spec §7.7).
    imported: &'a [String],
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
    fn status(&self, r: &Resolution, location: &str) -> u8 {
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
            ..PlanInputs::default()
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
        self.report.status(&lines, location);
        status_exit_code(&lines, &found)
    }

    /// `plan`, `apply` and, without a resolution, `destroy` (M1 spec §8, §9, §11, M4 spec §6).
    /// The changes are saved through `store`, which holds the lock (M9 spec §7.1).
    fn change(&self, resolution: Option<&Resolution>, store: &mut dyn StateStore) -> u8 {
        let (cli, config, state, report) = (self.cli, self.config, self.state, self.report);
        let apply = matches!(cli.command, Command::Apply { .. });
        let handover = matches!(cli.command, Command::Apply { handover: true, .. });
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
            ..PlanInputs::default()
        };
        let mut out = compute_plan_with(agents, state, self.providers, self.hosts, &inputs);
        out.plan.imported = self.imported.to_vec();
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
        if matches!(cli.command, Command::Plan { .. }) {
            return 0;
        }
        // With no changes there's nothing to confirm or report, but the hashes of files that
        // already match are still recorded.
        let silent = out.plan.changes.is_empty();
        let (verb, question) = match cli.command {
            Command::Destroy { .. } => ("destroy", "  Destroy these agents? (y/N) "),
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
        let result = apply_through(
            &out.plan,
            state,
            store,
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
        AgentState, ApiAuth, ApiClient, ApiService, Connector, HostPool, LocalStore, ResourceState,
        SshOutput, SshRunner, hash_content, resolve_config,
    };
    use escadre_provider::http::{HttpResponse, Method};
    use escadre_provider::testing::MemoryFs;
    use escadre_provider::{AgentSpec, Error, Provider, ProviderContext, Resource, Result};
    use tempfile::TempDir;

    use super::*;
    use crate::providers::{Providers, registry};
    use crate::setup::default_keys;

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
            system_root: "/".into(),
            state: None,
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
            imported: &[],
            providers: &providers,
            hosts: &hosts,
            accounts: hosts.accounts(),
            report: &report,
            secrets: &secrets,
            masker: &masker,
        };
        // `destroy` saves through a store that holds the lock, with a record of fake names.
        let mut store = LocalStore::new(dir.path());
        let record = LockInfo::new(
            "destroy",
            "tester@test-host".into(),
            "test-host".into(),
            None,
            std::time::SystemTime::now(),
            std::process::id(),
        );
        store.lock(record).unwrap();
        let code = match cli.command {
            Command::Drift => run.drift(),
            _ => run.change(None, &mut store),
        };
        store.unlock().unwrap();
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
        for command in [
            Command::Plan { offline: false },
            Command::Drift,
            Command::Status,
        ] {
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

    /// A store that only counts its unlocks, and whose save finds the lock lost when `.1`.
    struct Unlocks(Arc<Mutex<u32>>, bool);

    impl StateStore for Unlocks {
        fn location(&self) -> String {
            ".escadre/state.json".into()
        }
        fn read(&mut self) -> Result<escadre_core::Snapshot> {
            unreachable!("never read")
        }
        fn check_checkout(&mut self, _files: &[PathBuf]) -> Result<()> {
            Ok(())
        }
        fn lock(&mut self, _lock: LockInfo) -> Result<Vec<Diagnostic>> {
            Ok(Vec::new())
        }
        fn check_source(&mut self, _snapshot: &escadre_core::Snapshot) -> Result<()> {
            Ok(())
        }
        fn save(&mut self, _state: &State) -> Result<()> {
            if self.1 {
                return Err(
                    Diagnostic::error("state/lock-lost", "this run's lock was removed").into(),
                );
            }
            Ok(())
        }
        fn remove_started(&mut self) -> std::result::Result<(), Box<Diagnostic>> {
            unreachable!("never saved")
        }
        fn unlock(&mut self) -> Result<Vec<Diagnostic>> {
            *self.0.lock().unwrap() += 1;
            Ok(Vec::new())
        }
        fn force_unlock(&mut self, _id: &str) -> Result<escadre_core::Unlocked> {
            unreachable!("never forced")
        }
    }

    /// A `Store` over `Unlocks`, locked or not, and its count.
    fn counted(locked: bool) -> (Store, Arc<Mutex<u32>>) {
        let count = Arc::new(Mutex::new(0));
        let mut store = Store::new(Box::new(Unlocks(count.clone(), false)));
        store.locked = locked;
        (store, count)
    }

    /// M9 spec §7.1 step 10: a run that ends without `release` (an early return, a panic that
    /// unwinds) still unlocks, once, when its `Store` goes; one that never locked doesn't.
    #[test]
    fn unlocks_once_when_the_store_goes_without_release() {
        let (store, count) = counted(true);
        drop(store);
        assert_eq!(*count.lock().unwrap(), 1, "dropped while locked");

        let (store, count) = counted(true);
        let report = Report::json("apply", Masker::default());
        assert_eq!(store.release(0, &report), 0);
        assert_eq!(*count.lock().unwrap(), 1, "released, then dropped");

        let (store, count) = counted(false);
        drop(store);
        assert_eq!(*count.lock().unwrap(), 0, "never locked");

        let (store, count) = counted(true);
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _store = store;
            panic!("a bug under the lock");
        }));
        assert!(unwound.is_err());
        assert_eq!(*count.lock().unwrap(), 1, "unwound while locked");
    }

    /// DECISIONS 155 (b): a save that finds the lock lost leaves this run no lock to remove, as a
    /// read that finds it lost does.
    #[test]
    fn keeps_no_lock_after_a_save_finds_it_lost() {
        let count = Arc::new(Mutex::new(0));
        let mut store = Store::new(Box::new(Unlocks(count.clone(), true)));
        store.locked = true;
        let error = store.save(&State::empty()).unwrap_err();
        assert_eq!(error.code, "state/lock-lost");
        let report = Report::json("state push", Masker::default());
        assert_eq!(store.release(1, &report), 1);
        assert_eq!(*count.lock().unwrap(), 0, "nothing to unlock");
    }
}
