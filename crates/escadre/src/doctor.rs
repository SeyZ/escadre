//! `escadre doctor` (M7 spec §9): six checks in order, each printing where it finds something.
//! It never writes, never repairs, never takes or removes the lock, never plans and never
//! contacts a model: it runs `ssh … true`, the `--version` probes and `ps`, and sends accounts
//! `GET`s only (`ping`, and the reads `inspect` makes).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use escadre_core::{
    Accounts, Connector, Hosts, LoadedConfig, LockStatus, Placement, Plan, ProviderResolver,
    Resolution, State, StateConfig, StoreSetup, ThreadSleeper, ValueMode, accounts_in_use,
    agent_placements, config_keys, config_not_found, detect_account, detect_on, doctor_locked,
    find_config, has_errors, imported_diagnostics, imported_view, inspect_on, known_hosts,
    load_config, lock_status, locked, names_git_backend, open_store, plan_texts, read_state,
    resolve_config, resolve_values, system_processes, takeover_status, values_of_names,
    variables_in,
};
use escadre_provider::kit::rights::{Level, level};
use escadre_provider::{Diagnostic, HostInfo, PathSegment, Result, Right, Severity, ToolSpec};

use crate::api::UreqConnector;
use crate::cli::Cli;
use crate::mask::Masker;
use crate::paths::{absolutize, display_path};
use crate::report::{JsonCheck, Report};
use crate::run::masking;
use crate::setup::{Session, current_dir, git_hidden, home_dir, local_context, probing};

/// The report as it goes: counts and the `--json` checks.
struct Checks<'a> {
    report: &'a Report,
    failed: usize,
    warnings: usize,
    json: Vec<JsonCheck>,
}

impl Checks<'_> {
    fn pass(
        &mut self,
        check: &'static str,
        text: String,
        provider: Option<&str>,
        host: Option<&str>,
    ) {
        self.report.doctor_pass(&text);
        self.json.push(JsonCheck {
            check,
            status: "ok",
            message: text,
            fix: None,
            agent: None,
            host: host.map(String::from),
            provider: provider.map(String::from),
        });
    }

    /// A check that didn't run, and why: never counted.
    fn skip(&mut self, check: &'static str, text: String) {
        self.report.doctor_skip(check, &text);
        self.json.push(JsonCheck {
            check,
            status: "skipped",
            message: text,
            fix: None,
            agent: None,
            host: None,
            provider: None,
        });
    }

    fn found(&mut self, check: &'static str, d: Diagnostic, provider: Option<&str>) {
        self.found_on(check, d, provider, None);
    }

    /// `found` for a check of the host `host`: the `--json` check names it even when the
    /// diagnostic doesn't, whose text then has no `<host>:` prefix (§9.1).
    fn found_on(
        &mut self,
        check: &'static str,
        d: Diagnostic,
        provider: Option<&str>,
        host: Option<&str>,
    ) {
        // As the backend names the state (M9 spec §4.3).
        let d = self.report.worded(&d);
        let status = if d.is_error() {
            self.failed += 1;
            "failed"
        } else {
            self.warnings += 1;
            "warning"
        };
        self.json.push(JsonCheck {
            check,
            status,
            message: d.message.clone(),
            fix: d.fix.clone(),
            agent: d.agent.clone(),
            host: d.host.clone().or(host.map(String::from)),
            provider: provider.map(String::from),
        });
        self.report.doctor_found(d);
    }

    /// §9.2's last line (R23: no warning count when there's none and a check failed); the exit
    /// code.
    fn finish(self) -> u8 {
        let warnings = plural(self.warnings, "warning", "warnings");
        let line = match (self.failed, self.warnings) {
            (0, 0) => "All checks passed.".to_string(),
            (0, _) => format!("All checks passed, {warnings}."),
            (n, 0) => format!("{} failed.", plural(n, "check", "checks")),
            (n, _) => format!("{} failed, {warnings}.", plural(n, "check", "checks")),
        };
        let code = u8::from(self.failed > 0);
        self.report.doctor_end(&line, self.json);
        code
    }
}

/// `1 agent`, `2 agents`.
fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn run(cli: &Cli, env: BTreeMap<String, String>, report: &Report, masker: &Masker) -> u8 {
    let mut checks = Checks {
        report,
        failed: 0,
        warnings: 0,
        json: Vec::new(),
    };
    report.doctor_start();
    let cwd = match current_dir() {
        Ok(cwd) => cwd,
        Err(error) => {
            checks.found("config", *error, None);
            return checks.finish();
        }
    };
    let home = match home_dir() {
        Ok(home) => home,
        Err(error) => {
            checks.found("config", *error, None);
            return checks.finish();
        }
    };
    // 1. The config, as `validate` checks it.
    let path: Option<PathBuf> = match &cli.config {
        Some(path) => Some(absolutize(&cwd, path)),
        None => find_config(&cwd),
    };
    let path = path.map(|path| std::fs::canonicalize(&path).unwrap_or(path));
    let config = match &path {
        None => {
            checks.found("config", config_not_found(), None);
            None
        }
        Some(path) => {
            let loaded = load_config(path, &display_path(&cwd, path));
            for d in loaded.diagnostics {
                checks.found("config", d, None);
            }
            loaded.config
        }
    };
    let dir = match (&config, &path) {
        (Some(config), _) => config.dir.clone(),
        (None, Some(path)) => path.parent().map_or(cwd.clone(), Path::to_path_buf),
        (None, None) => cwd.clone(),
    };
    // With the git backend, `.escadre/state.json` is never read, even when the config doesn't
    // load (M9 spec §7.9, DECISIONS 150 (b)).
    let git = match &config {
        Some(config) => matches!(config.state_config(), StateConfig::Git { .. }),
        None => path.as_deref().is_some_and(names_git_backend),
    };
    let state = (!git).then(|| read_state(&dir));
    // Check 2 with git and a config with errors: its `state` section may be what's wrong, so
    // git never runs (DECISIONS 157 (a), (b)).
    let skipped = |checks: &mut Checks, name: &str| {
        checks.skip("state", format!("skipped, since {name} has errors"));
    };
    let Some(config) = config else {
        match &state {
            Some(state) => check_state(&mut checks, &dir, state),
            None => skipped(
                &mut checks,
                &display_path(&cwd, path.as_deref().unwrap_or(&dir)),
            ),
        }
        return checks.finish();
    };
    let host = HostInfo {
        home: home.to_string_lossy().into_owned(),
        env: env.clone(),
    };
    // As `run` sets them up: plugins print masked with every value Escadre could know.
    let local = state.as_ref().and_then(|state| state.as_ref().ok());
    let session = Session::new(&config, local, &env, report, masker);
    let (secrets, providers) = (&session.secrets, &session.providers);
    let r = resolve_config(&config, providers, &host);
    let all = r.all_diagnostics();
    let valid = !has_errors(&all);
    if valid {
        let agents = plural(r.agents.len(), "agent", "agents");
        let text = format!("{} is valid ({agents})", config.file_name());
        checks.pass("config", text, None, None);
    }
    for d in all {
        checks.found("config", d, None);
    }
    // 2. The state and its lock. A config with errors never runs git: its `state` section may be
    // what's wrong.
    let shared = match &state {
        Some(state) => {
            check_state(&mut checks, &dir, state);
            None
        }
        None if valid => Some(check_shared_state(
            &mut checks,
            &config,
            &r,
            &session,
            &env,
            masker,
        )),
        None => {
            skipped(&mut checks, &config.display_path);
            None
        }
    };
    if !valid {
        return checks.finish();
    }
    // Checks 3 to 6 go on without a state that can't be read: they check the config.
    let empty = State::empty();
    let state = match (&state, &shared) {
        (Some(Ok(state)), _) | (_, Some(state)) => state,
        _ => &empty,
    };
    // 3. The variables `apply` will need, read as `apply` reads them.
    let mut values = resolve_values(&r, &config, secrets, ValueMode::Apply);
    let keys = config_keys(&r, providers);
    values.resolve_keys(&keys, secrets, ValueMode::Apply, &config);
    masker.add(&values.values);
    let mut needed: Vec<String> = Vec::new();
    let named = r.agents.iter().flat_map(|a| a.materialized.iter());
    for name in named.chain(keys.iter().map(|k| &k.var)) {
        if !needed.contains(name) {
            needed.push(name.clone());
        }
    }
    // `doctor` never plans (§9.1): the texts a plan prints without its changes.
    let texts = plan_texts(&config, &r.agents, &Plan::default(), state);
    let collides = |name: &str| {
        values
            .values
            .get(name)
            .is_some_and(|value| texts.iter().any(|t| t.contains(value.as_str())))
    };
    // Channel secrets holding the value another one holds: `channel/shared-token`.
    let channel_vars: Vec<&str> = r
        .agents
        .iter()
        .flat_map(|a| a.spec.channels.iter().flat_map(|c| c.secret_vars()))
        .collect();
    let shared = |name: &str| {
        let value = values.values.get(name);
        value.is_some()
            && channel_vars.contains(&name)
            && channel_vars
                .iter()
                .any(|other| *other != name && values.values.get(*other) == value)
    };
    // A variable that's unset, unusable, shared by two channels or found where Escadre prints:
    // what needs it isn't checked further.
    let bad: HashSet<&str> = needed
        .iter()
        .map(String::as_str)
        .filter(|n| !values.values.contains_key(*n) || collides(n) || shared(n))
        .collect();
    let set: Vec<&str> = needed
        .iter()
        .map(String::as_str)
        .filter(|n| values.values.contains_key(*n))
        .collect();
    if !set.is_empty() {
        let text = format!("variables are set: {}", set.join(", "));
        checks.pass("variables", text, None, None);
    }
    let collisions = values.collisions(texts.iter().map(String::as_str), &config);
    for d in values.diagnostics.iter().cloned().chain(collisions) {
        checks.found("variables", d, None);
    }
    for d in runtime_variables(&r, &env, &config) {
        checks.found("variables", d, None);
    }
    // 4. Each host some agent uses, in config and `hosts` order.
    let ssh = session.ssh(&config, &r, state, masker, &env);
    let accounts = reading_accounts(&r, providers, &env, Arc::new(UreqConnector::new(&env)));
    accounts.add_keys(&values.values);
    let local = local_context(host.home, host.env);
    let hosts = probing(
        ssh.pool(local, known_hosts(&r.targets, &State::empty()))
            .with_accounts(accounts),
        &env,
    );
    let mut answered: HashSet<&str> = HashSet::new();
    let mut tried: HashSet<&str> = HashSet::new();
    for target in &r.targets {
        let used = r
            .agents
            .iter()
            .any(|a| a.target.as_ref().is_some_and(|t| t.name == target.name));
        for h in target.hosts.iter().filter(|_| used) {
            if !tried.insert(&h.key) {
                continue;
            }
            match hosts.answers(&h.key) {
                Ok(()) => {
                    answered.insert(&h.key);
                    let text = format!("{} answers over SSH", h.key);
                    checks.pass("ssh", text, None, Some(&h.key));
                }
                Err(error) => checks.found("ssh", unreachable(error), None),
            }
        }
    }
    // 5. The providers each placement uses: this machine, the hosts that answered, the accounts
    // whose key passed 3; built-ins in built-in order, then plugins.
    let builtins = providers.builtins();
    let mut places: Vec<(Placement, Vec<&str>)> = Vec::new();
    for agent in &r.agents {
        for place in agent_placements(agent, providers) {
            let reachable = match &place {
                Placement::Local => true,
                Placement::Host(key) => answered.contains(key.as_str()),
                Placement::Account(var) => !bad.contains(var.as_str()),
            };
            if !reachable {
                continue;
            }
            let provider = agent.spec.provider.as_str();
            match places.iter_mut().find(|(p, _)| *p == place) {
                Some((_, used)) if used.contains(&provider) => {}
                Some((_, used)) => used.push(provider),
                None => places.push((place, vec![provider])),
            }
        }
    }
    places.sort_by_key(|(place, _)| match place {
        Placement::Local => 0,
        Placement::Host(_) => 1,
        Placement::Account(_) => 2,
    });
    let mut ready: HashSet<(Placement, &str)> = HashSet::new();
    for (place, mut used) in places {
        used.sort_by_key(|name| {
            builtins
                .iter()
                .position(|b| b == name)
                .unwrap_or(usize::MAX)
        });
        for name in used {
            let Ok(Some(provider)) = providers.resolve(name) else {
                continue;
            };
            let ok = match &place {
                Placement::Account(var) => {
                    let Some(service) = providers.api_service(name) else {
                        continue;
                    };
                    let detection = detect_account(provider.as_ref(), &service, &hosts, var);
                    let pinged = hosts
                        .account(name, var)
                        .and_then(|ctx| provider.ping(&ctx).map(|()| ctx.account));
                    let ok = match pinged {
                        Ok(account) => {
                            // The base URL only when an override set it.
                            let overridden = detection
                                .diagnostics
                                .iter()
                                .any(|d| d.code.ends_with("/base-url"));
                            let at = account
                                .filter(|_| overridden)
                                .map(|a| format!(" at {}", a.base_url))
                                .unwrap_or_default();
                            let text = format!("{name} answers with {var}{at}");
                            checks.pass("provider", text, Some(name), None);
                            true
                        }
                        Err(error) => {
                            let d = error.into_diagnostic("provider/failed");
                            checks.found("provider", d, Some(name));
                            false
                        }
                    };
                    for d in detection.diagnostics {
                        checks.found("provider", d, Some(name));
                    }
                    ok
                }
                Placement::Local | Placement::Host(_) => {
                    let key = match &place {
                        Placement::Host(key) => Some(key.as_str()),
                        _ => None,
                    };
                    let detection = detect_on(provider.as_ref(), &hosts, key);
                    let on = key.unwrap_or("this machine");
                    if detection.installed {
                        let version = detection
                            .version
                            .as_ref()
                            .map(|v| format!(" {v}"))
                            .unwrap_or_default();
                        checks.pass(
                            "provider",
                            format!("{name}{version} on {on}"),
                            Some(name),
                            key,
                        );
                    } else {
                        let users: Vec<&str> = r
                            .agents
                            .iter()
                            .filter(|a| {
                                a.spec.provider == name
                                    && agent_placements(a, providers).contains(&place)
                            })
                            .map(|a| a.spec.name.as_str())
                            .collect();
                        let d = not_installed(name, on, key.is_some(), &users);
                        checks.found_on("provider", d, Some(name), key);
                    }
                    for d in detection.diagnostics {
                        checks.found_on("provider", d, Some(name), key);
                    }
                    detection.installed
                }
            };
            if ok {
                ready.insert((place.clone(), name));
            }
        }
    }
    // 6. Each agent where it runs, once every placement and variable it needs passed.
    let mut inspected = 0;
    let mut reported = false;
    for agent in &r.agents {
        let places = agent_placements(agent, providers);
        let provider = agent.spec.provider.as_str();
        let ok = places
            .iter()
            .all(|p| ready.contains(&(p.clone(), provider)))
            && agent.materialized.iter().all(|n| !bad.contains(n.as_str()));
        if !ok {
            continue;
        }
        inspected += 1;
        for place in &places {
            for d in inspect_on(agent, place, &values.values, &hosts, state, Some(&config)) {
                reported = true;
                checks.found("agents", d, Some(provider));
            }
        }
    }
    if inspected > 0 && !reported {
        let agents = plural(inspected, "agent", "agents");
        let verb = if inspected == 1 {
            "it runs"
        } else {
            "they run"
        };
        let text = format!("{agents} checked where {verb}, nothing to report");
        checks.pass("agents", text, None, None);
    }
    ssh.close(&hosts);
    checks.finish()
}

/// Every account a configured agent reaches, sending `GET`s only (DECISIONS 73, R11).
fn reading_accounts(
    r: &Resolution,
    providers: &dyn ProviderResolver,
    env: &BTreeMap<String, String>,
    connector: Arc<dyn Connector>,
) -> Accounts {
    let uses = accounts_in_use(&r.agents, &State::empty(), providers);
    Accounts::new(uses, env, connector, Arc::new(ThreadSleeper)).get_only()
}

/// Check 4's failure for a host: `ssh/unreachable` (§9.1), whatever stopped it answering (a
/// host that doesn't answer in time included).
fn unreachable(error: escadre_provider::Error) -> Diagnostic {
    let mut d = error.into_diagnostic("ssh/unreachable");
    d.code = "ssh/unreachable".into();
    d
}

/// Check 2: whether `state` could be read, and the lock next to it (M7 spec §9.1, §10). An
/// unreadable state never hides the lock. A lock left behind is never removed, and the fix says
/// what really removes it (DECISIONS 76): the next command that takes the lock removes a stale
/// lock, and a takeover file a killed takeover left once it holds the lock; but with both left,
/// or a takeover file no one can read, no command can take over.
fn check_state(checks: &mut Checks, dir: &Path, state: &Result<State>) {
    let lock = lock_problem(dir);
    let state = match state {
        Ok(state) => state,
        Err(error) => {
            let d = error.clone().into_diagnostic("state/invalid");
            checks.found("state", d, None);
            if let Some(d) = lock {
                checks.found("state", d, None);
            }
            return;
        }
    };
    if let Some(d) = lock.clone().filter(Diagnostic::is_error) {
        checks.found("state", d, None);
        return;
    }
    let text = if dir.join(".escadre/state.json").is_file() {
        let agents = plural(state.agents.len(), "agent", "agents");
        format!(".escadre/state.json is readable ({agents}) and not in use")
    } else {
        "no state yet, nothing applied".to_string()
    };
    checks.pass("state", text, None, None);
    if let Some(d) = lock {
        checks.found("state", d, None);
    }
}

/// Check 2 with the git backend (M9 spec §7.9): one read, never a checkout check, a lock or a
/// save. A held lock is `state/locked` with doctor's fix, and an unreadable one the read's warning
/// as an error, either in place of the `✓` line; then the read's other warnings and what
/// `State.imported` holds. Returns the state checks 3 to 6 use, as `plan` sees it (the empty
/// one when it can't be read).
fn check_shared_state(
    checks: &mut Checks,
    config: &LoadedConfig,
    r: &Resolution,
    session: &Session,
    env: &BTreeMap<String, String>,
    masker: &Masker,
) -> State {
    let StateConfig::Git { remote, prefix } = config.state_config() else {
        unreachable!("check_shared_state runs with the git backend only");
    };
    checks
        .report
        .shared_state(&remote, config.locate(&["state".into()]));
    // As `run` opens it: the masker knows every value git must never see before git runs.
    let (providers, secrets) = (&session.providers, &session.secrets);
    let hidden = git_hidden(
        config,
        Some(r),
        &State::empty(),
        providers,
        &session.defaults,
    );
    masker.add_found(&values_of_names(&hidden, secrets));
    let setup = StoreSetup {
        env,
        hidden,
        init: false,
        take_over: false,
        mask: Some(masking(masker)),
    };
    let mut store = open_store(config, setup);
    let snapshot = match store.read() {
        Ok(snapshot) => snapshot,
        Err(error) => {
            checks.found("state", error.into_diagnostic("state/git-failed"), None);
            return State::empty();
        }
    };
    // From here on, what only the shared state names is masked too (DECISIONS 149 (b)).
    let named = git_hidden(
        config,
        Some(r),
        &snapshot.state,
        providers,
        &session.defaults,
    );
    masker.add_found(&values_of_names(&named, secrets));
    let lock = |d: &&Diagnostic| matches!(d.code.as_str(), "state/in-use" | "state/locked");
    if let Some(held) = &snapshot.held_by {
        let d = doctor_locked(held, &remote, &format!("{prefix}/lock"));
        checks.found("state", d, None);
    } else if let Some(unreadable) = snapshot.diagnostics.iter().find(lock) {
        let d = Diagnostic {
            severity: Severity::Error,
            ..unreadable.clone()
        };
        checks.found("state", d, None);
    } else if !snapshot.bytes.is_empty() {
        let state = &snapshot.state;
        let agents = plural(state.agents.len() + state.imported.len(), "agent", "agents");
        let text = format!("{} is readable ({agents}) and not in use", store.location());
        checks.pass("state", text, None, None);
    }
    for d in snapshot.diagnostics.iter().filter(|d| !lock(d)) {
        checks.found("state", d.clone(), None);
    }
    let configured: Vec<&str> = r.agents.iter().map(|a| a.spec.name.as_str()).collect();
    let file = config.file_name();
    let found = imported_diagnostics(&snapshot.state, &configured, &store.location(), true, &file);
    for d in found {
        checks.found("state", d, None);
    }
    imported_view(&snapshot.state, &configured).0
}

/// What the lock in `dir` and its takeover file tell `doctor`: an error when the next `apply`
/// can't take the lock, a warning for what one left behind, nothing otherwise.
fn lock_problem(dir: &Path) -> Option<Diagnostic> {
    const TAKEOVER: &str = ".escadre/state.lock.takeover";
    let processes = system_processes();
    let left = |what: String, fix: &str| {
        Diagnostic::warning("state/stale-lock", what).with_fix(fix.to_string())
    };
    match (lock_status(dir, &*processes), takeover_status(dir, &*processes)) {
        (LockStatus::Live(who), _) | (LockStatus::Stale(_), LockStatus::Live(who)) => {
            Some(locked(&who))
        }
        (LockStatus::Stale(who), LockStatus::Free) => Some(left(
            format!(".escadre/state.lock was left by {who}, which isn't running"),
            "delete .escadre/state.lock, or let the next apply remove it",
        )),
        (LockStatus::Stale(who), LockStatus::Stale(taker)) => Some(
            Diagnostic::error(
                "state/locked",
                format!(
                    ".escadre/state.lock was left by {who}, which isn't running, and {TAKEOVER} by {taker}, which isn't running either"
                ),
            )
            .with_fix(format!(
                "delete {TAKEOVER} and .escadre/state.lock: the next apply can't take over while {TAKEOVER} is there"
            )),
        ),
        (LockStatus::Free, LockStatus::Stale(taker)) => Some(left(
            format!("{TAKEOVER} was left by {taker}, which isn't running"),
            "delete it, or let the next apply remove it",
        )),
        // No command can read it to heal it, so it blocks every later takeover.
        (LockStatus::Free, LockStatus::Live(_)) if std::fs::read(dir.join(TAKEOVER)).is_err() => {
            Some(left(
                format!("can't read {TAKEOVER}, so no command can take over a lock left behind"),
                &format!("delete {TAKEOVER}"),
            ))
        }
        (LockStatus::Free, _) => None,
    }
}

/// `doctor/not-installed` (§9.1, plan Decision 24) for `provider`, missing on `on` (a host when
/// `remote`), which `users` use.
fn not_installed(provider: &str, on: &str, remote: bool, users: &[&str]) -> Diagnostic {
    let names = users.join(", ");
    let verb = if users.len() == 1 { "uses" } else { "use" };
    let fix = match (remote, users) {
        (false, _) => format!("install it, or change the provider of {names}"),
        (true, [one]) => format!("install it there, or move {one} to another target"),
        (true, _) => "install it there, or move those agents to another target".to_string(),
    };
    Diagnostic::error(
        "doctor/not-installed",
        format!("{provider} isn't installed on {on} ({names} {verb} it)"),
    )
    .with_fix(fix)
}

/// How a provider's tool reads the `${NAME}` Escadre leaves in its files when it runs.
struct Expansion {
    /// The command you run the agent with, named in the fix.
    binary: &'static str,
    /// Only `env` values: Gemini CLI expands variables nowhere else (M8 spec §4.5).
    env_only: bool,
    /// The levels of `<tool>.*` that turn the server off, so it reads none of its variables
    /// (M8 spec §2.4): a deny, and on `pi` an unlisted server too (§7.4). A server stays on while
    /// one of its tools is allowed or asked: `opencode` and `pi` keep it for that tool (§6.4,
    /// §7.4), and the other providers reject such a right, so `doctor` never gets that far.
    off_at: &'static [Level],
}

/// The providers whose tools expand variables at run time (§9.1, M8 spec §3.5).
fn expansion(provider: &str) -> Option<Expansion> {
    let (binary, env_only, off_at): (_, _, &[Level]) = match provider {
        "claude-code" => ("claude", false, &[]),
        "codex" => ("codex", false, &[]),
        "gemini-cli" => ("gemini", true, &[Level::Deny]),
        "cursor" => ("agent", false, &[Level::Deny]),
        "opencode" => ("opencode", false, &[Level::Deny]),
        "pi" => ("pi", false, &[Level::Deny, Level::Unlisted]),
        "grok-build" => ("grok", false, &[Level::Deny]),
        _ => return None,
    };
    Some(Expansion {
        binary,
        env_only,
        off_at,
    })
}

/// `doctor/runtime-variable` (§9.1): a variable a local agent's tool leaves for the tool to
/// expand when it runs, unset in this shell.
fn runtime_variables(
    r: &Resolution,
    env: &BTreeMap<String, String>,
    config: &LoadedConfig,
) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for agent in r.agents.iter().filter(|a| a.target.is_none()) {
        let Some(expansion) = expansion(&agent.spec.provider) else {
            continue;
        };
        for tool in &agent.spec.tools {
            let name = tool.name();
            let all = Right::Mcp {
                tool: name.into(),
                name: "*".into(),
            };
            let rights = &agent.spec.rights;
            let kept_for_its_tools = rights
                .allow
                .iter()
                .chain(&rights.ask)
                .any(|right| matches!(right, Right::Mcp { tool, .. } if tool == name));
            if expansion.off_at.contains(&level(rights, &all)) && !kept_for_its_tools {
                continue;
            }
            let at = |rest: &[&str]| {
                let mut path: Vec<PathSegment> = vec!["tools".into(), name.into()];
                path.extend(rest.iter().map(|s| PathSegment::from(*s)));
                path
            };
            let mut fields: Vec<(Vec<PathSegment>, &str)> = Vec::new();
            match tool {
                ToolSpec::Stdio {
                    command, args, env, ..
                } => {
                    fields.push((at(&["command"]), command));
                    for (i, arg) in args.iter().enumerate() {
                        let mut path = at(&["args"]);
                        path.push(i.into());
                        fields.push((path, arg));
                    }
                    for (k, v) in env {
                        fields.push((at(&["env", k]), v));
                    }
                }
                ToolSpec::Http { url, headers, .. } => {
                    fields.push((at(&["url"]), url));
                    for (k, v) in headers {
                        fields.push((at(&["headers", k]), v));
                    }
                }
            }
            if expansion.env_only {
                fields.retain(|(path, _)| path.get(2) == Some(&PathSegment::from("env")));
            }
            let mut seen: Vec<&str> = Vec::new();
            for (path, value) in fields {
                for variable in variables_in(value) {
                    let set = env.get(variable).is_some_and(|v| !v.is_empty());
                    let materialized = agent.materialized.iter().any(|m| m == variable);
                    if set || materialized || seen.contains(&variable) {
                        continue;
                    }
                    seen.push(variable);
                    found.push(
                        Diagnostic::warning(
                            "doctor/runtime-variable",
                            format!(
                                "{variable} isn't set here, and {}'s tool {name} reads it when it runs",
                                agent.spec.name
                            ),
                        )
                        .with_fix(format!("export it where you run {}", expansion.binary))
                        .with_location(config.locate(&path))
                        .with_path(path.clone()),
                    );
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use escadre_core::ApiClient;
    use escadre_provider::Error;
    use escadre_provider::http::{HttpRequest, HttpResponse, Method};
    use tempfile::TempDir;

    use super::*;
    use crate::providers::Providers;

    /// Counts what reaches the network, and answers every exchange with `200 {}`.
    #[derive(Clone, Default)]
    struct Counting(Arc<Mutex<Vec<Method>>>);

    impl ApiClient for Counting {
        fn exchange(
            &self,
            method: Method,
            _url: &str,
            _headers: &[(String, String)],
            _body: &[u8],
        ) -> std::result::Result<HttpResponse, String> {
            self.0.lock().unwrap().push(method);
            Ok(HttpResponse {
                status: 200,
                headers: Vec::new(),
                body: b"{}".to_vec(),
            })
        }
    }

    impl Connector for Counting {
        fn connect(&self, _base_url: &str) -> Result<Box<dyn ApiClient>> {
            Ok(Box::new(self.clone()))
        }
    }

    /// DECISIONS 73 (R11): whatever a provider asks during `doctor`, only a `GET` leaves.
    #[test]
    fn sends_accounts_gets_only() {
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
        let report = Report::json("doctor", masker.clone());
        let providers = Providers::new(None, report.plugin_stderr(), masker, Box::new(Vec::new));
        let r = resolve_config(&config, &providers, &HostInfo::default());
        let env = BTreeMap::from([(
            "ESCADRE_ANTHROPIC_BASE_URL".to_string(),
            "http://127.0.0.1:9".to_string(),
        )]);
        let sent = Counting::default();
        let accounts = reading_accounts(&r, &providers, &env, Arc::new(sent.clone()));
        accounts.add_keys(&BTreeMap::from([(
            "ANTHROPIC_API_KEY".to_string(),
            "sk-ant-canary-5e1b7c".to_string(),
        )]));
        let ctx = accounts
            .context("claude-managed-agents", "ANTHROPIC_API_KEY")
            .unwrap();
        let http = ctx.http.unwrap();
        let request = |method| HttpRequest {
            method,
            path: "/v1/agents".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        for (method, name) in [(Method::Post, "POST"), (Method::Delete, "DELETE")] {
            assert_eq!(
                http.send(&request(method)),
                Err(Error::from(Diagnostic::error(
                    "provider/bad-request",
                    format!(
                        "claude-managed-agents sent a {name} request, and this command only reads"
                    ),
                )))
            );
        }
        assert!(sent.0.lock().unwrap().is_empty(), "nothing sent");
        assert!(http.send(&request(Method::Get)).is_ok());
        assert_eq!(*sent.0.lock().unwrap(), [Method::Get]);
    }

    /// M8 spec §4.5: Gemini CLI expands variables in `env` values only, so `doctor` names no
    /// other field. `check` already refuses a variable anywhere else, so the spec is given one
    /// after it resolved.
    #[test]
    fn names_only_the_env_values_of_a_gemini_cli_tool() {
        let dir = TempDir::new().unwrap();
        std::fs::write(dir.path().join("reviewer.md"), "Review.\n").unwrap();
        let path = dir.path().join("escadre.yaml");
        std::fs::write(
            &path,
            "tools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${MY_GITHUB_TOKEN}\n  docs:\n    url: https://mcp.example.com/mcp\nagents:\n  reviewer:\n    provider: gemini-cli\n    workspace: ./ws\n    role: ./reviewer.md\n    tools: [github, docs]\n",
        )
        .unwrap();
        let config = load_config(&path, "escadre.yaml").config.unwrap();
        let masker = Masker::default();
        let report = Report::json("doctor", masker.clone());
        let providers = Providers::new(None, report.plugin_stderr(), masker, Box::new(Vec::new));
        let mut r = resolve_config(&config, &providers, &HostInfo::default());
        for tool in &mut r.agents[0].spec.tools {
            match tool {
                ToolSpec::Stdio { command, args, .. } => {
                    *command = "${MY_COMMAND}".into();
                    *args = vec!["${MY_ARG}".into()];
                }
                ToolSpec::Http { url, headers, .. } => {
                    *url = "https://${MY_HOST}/mcp".into();
                    headers.insert("Authorization".into(), "Bearer ${MY_DOCS_TOKEN}".into());
                }
            }
        }
        let named: Vec<String> = runtime_variables(&r, &BTreeMap::new(), &config)
            .into_iter()
            .map(|d| d.message)
            .collect();
        assert_eq!(
            named,
            ["MY_GITHUB_TOKEN isn't set here, and reviewer's tool github reads it when it runs"]
        );
    }

    /// §9.1: a host that fails check 4 is `ssh/unreachable`, even when `ssh` gave up waiting for
    /// it (`ssh/failed` elsewhere), and its words are kept.
    #[test]
    fn calls_a_host_that_doesnt_answer_in_time_unreachable() {
        let slow = Diagnostic::error(
            "ssh/failed",
            "command failed on slow.internal: no answer within 15 seconds",
        )
        .with_host("slow.internal");
        let d = unreachable(Error::from(slow.clone()));
        assert_eq!(
            d,
            Diagnostic {
                code: "ssh/unreachable".into(),
                ..slow
            }
        );
        let plain = unreachable(Error::Message("can't reach down.internal".into()));
        assert_eq!(plain.code, "ssh/unreachable");
    }
}
