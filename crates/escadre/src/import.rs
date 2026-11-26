//! `escadre import` (M7 spec §7): the agents your tools already have, previewed, then with
//! `--yes` brought under management. Without `--yes` nothing is written anywhere: no
//! `escadre.yaml`, role or skill file, state or lock. With the git backend (M9 spec §7.7) the
//! state is read through the store, and `--yes` checks the checkout and locks like `apply`.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use escadre_core::{
    AccountUse, Accounts, Action, ImportInputs, ImportRequest, KeyUse, Preview, ProviderResolver,
    Resolution, StateConfig, ThreadSleeper, ValueMode, Values, accounts_in_use, check_owner,
    commit_import, find_config, imported_view, known_hosts, load_config, load_config_source,
    load_import_config, open_store, preview_import, read_state_text, resolve_config,
};
use escadre_provider::{Diagnostic, HostInfo, Provider};

use crate::api::UreqConnector;
use crate::cli::Cli;
use crate::mask::Masker;
use crate::paths::{absolutize, display_path};
use crate::providers::builtins;
use crate::report::Report;
use crate::run::{Store, store_setup};
use crate::setup::{Session, current_dir, home_dir, local_context, probing};

/// The flags of `escadre import`.
pub struct Args<'a> {
    pub names: &'a [String],
    pub provider: Option<&'a str>,
    pub on: Option<&'a str>,
    pub paths: &'a [String],
    pub rename: Option<&'a str>,
    /// M9 `--owner`.
    pub owner: Option<&'a str>,
}

pub fn run(
    cli: &Cli,
    args: &Args,
    env: BTreeMap<String, String>,
    report: &Report,
    masker: &Masker,
) -> u8 {
    // M9 spec §3.3: a bad `--owner` stops before anything is read.
    if let Some(error) = args
        .owner
        .and_then(|owner| check_owner(owner, Some("--owner")))
    {
        return report.fail(error);
    }
    // DECISIONS 152 (e): only `--yes` locks, so only it can remove a lock.
    if cli.command.force_unlock().is_some() && !cli.yes {
        return report.fail(Diagnostic::error(
            "import/force-unlock-needs-yes",
            "--force-unlock needs --yes, since import without --yes writes nothing",
        ));
    }
    // M8 spec §3.5: `--path` goes to a provider whose `list` takes paths. A built-in says so
    // without starting anything; a plugin is asked once the session can start it masked.
    let builtins = builtins();
    let builtin = args
        .provider
        .and_then(|name| builtins.iter().find(|p| p.name() == name));
    if !args.paths.is_empty()
        && !builtin.map_or(args.provider.is_some(), |p| takes_paths(p.as_ref()))
    {
        return report.fail(path_needs_provider(&builtins));
    }
    let cwd = match current_dir() {
        Ok(cwd) => cwd,
        Err(error) => return report.fail(*error),
    };
    // M1's rule, else `./escadre.yaml`, which import would create (§2).
    let path: PathBuf = match &cli.config {
        Some(path) => absolutize(&cwd, path),
        None => find_config(&cwd).unwrap_or_else(|| cwd.join("escadre.yaml")),
    };
    let exists = path.symlink_metadata().is_ok();
    // As `run` does, so `roles/`, `.env` and `.escadre/` are where `plan` and `apply` look.
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    let display = display_path(&cwd, &path);
    // Read once: `--yes` checks the very bytes it parsed haven't changed (§7.7 step 1).
    let text = exists
        .then(|| std::fs::read_to_string(&path).ok())
        .flatten();
    let loaded = match (&text, exists) {
        // Without an `agents` key it reads as one without agents: import adds the section.
        (Some(text), _) => load_import_config(text, &path, &display),
        (None, true) => load_config(&path, &display),
        // No config yet: it reads as one without agents until import writes it.
        (None, false) => load_config_source("agents: {}\n", &path, &display),
    };
    report.diagnostics(&loaded.diagnostics);
    let Some(config) = loaded.config else {
        return 1;
    };
    let home = match home_dir() {
        Ok(home) => home,
        Err(error) => return report.fail(*error),
    };
    let host = HostInfo {
        home: home.to_string_lossy().into_owned(),
        env: env.clone(),
    };
    // The local state is read quietly, for what the session must know before the config
    // resolves; a shared one only through the store, once the session is up (M9 spec §7.1).
    let quiet = match config.state_config() {
        StateConfig::Local => match read_state_text(&config.dir) {
            Ok(read) => Some(read),
            Err(error) => return report.fail(error.into_diagnostic("state/invalid")),
        },
        StateConfig::Git { .. } => None,
    };
    // As `run` sets them up: plugins print masked with every value Escadre could know, and
    // `ssh` starts without, and masks with, every value Escadre could have written on a host.
    let session = Session::new(
        &config,
        quiet.as_ref().map(|(s, _)| s),
        &env,
        report,
        masker,
    );
    let (secrets, providers) = (&session.secrets, &session.providers);
    if let Some(name) = args.provider
        && builtin.is_none()
        && !args.paths.is_empty()
        && !providers
            .resolve(name)
            .ok()
            .flatten()
            .is_some_and(|p| takes_paths(p.as_ref()))
    {
        return report.fail(path_needs_provider(&builtins));
    }
    let resolution = resolve_config(&config, providers, &host);
    let mut store = Store::new(open_store(
        &config,
        store_setup(cli, &config, &resolution, &session, &env, report, masker),
    ));
    // What the preview's read said, which the read under the lock doesn't say again.
    let mut said = Vec::new();
    let (state, state_text) = match &quiet {
        Some(read) => read.clone(),
        None => {
            // M9 spec §7.1 steps 2 and 3 before the preview reads anything: `--force-unlock` runs
            // first, so the preview doesn't warn about the lock it removed.
            if cli.yes
                && !(store.check_checkout(&config, report) && store.force_unlock(cli, report))
            {
                return store.release(1, report);
            }
            match store.snapshot(report, &[]) {
                Ok(snapshot) => {
                    said = snapshot.diagnostics;
                    let text = (!snapshot.bytes.is_empty())
                        .then(|| String::from_utf8_lossy(&snapshot.bytes).into_owned());
                    (snapshot.state, text)
                }
                Err(error) => return store.release(report.fail(*error), report),
            }
        }
    };
    // Hosts and accounts as `plan` sees them: an imported record of a configured agent is its.
    let configured: Vec<&str> = resolution
        .agents
        .iter()
        .map(|a| a.spec.name.as_str())
        .collect();
    let (view, _) = imported_view(&state, &configured);
    let ssh = session.ssh(&config, &resolution, &view, masker, &env);
    // Listing an account sends `GET`s only (DECISIONS 73, R11), and needs its key, read as
    // `apply` reads keys, before anything is sent.
    let listed = listed_accounts(args, &resolution, providers);
    let mut uses = accounts_in_use(&resolution.agents, &view, providers);
    for account in &listed {
        if !uses
            .iter()
            .any(|u| u.service.provider == account.service.provider && u.key_var == account.key_var)
        {
            uses.push(account.clone());
        }
    }
    let accounts = Accounts::new(
        uses,
        &env,
        Arc::new(UreqConnector::new(&env)),
        Arc::new(ThreadSleeper),
    )
    .get_only();
    let mut keys = Values::default();
    let key_uses = key_uses(&listed);
    keys.resolve_keys(&key_uses, secrets, ValueMode::Apply, &config);
    masker.add(&keys.values);
    accounts.add_keys(&keys.values);
    if !keys.diagnostics.is_empty() {
        report.diagnostics(&keys.diagnostics);
        if keys.diagnostics.iter().any(Diagnostic::is_error) {
            return 1;
        }
    }
    let local = local_context(host.home.clone(), env.clone());
    let hosts = probing(
        ssh.pool(local, known_hosts(&resolution.targets, &view))
            .with_accounts(accounts),
        &env,
    );
    // Local `--path`s are relative to the current directory; remote ones `/` or `~/` (§7.1).
    let paths = args
        .paths
        .iter()
        .map(|p| match args.on {
            Some(_) => p.clone(),
            None => absolutize(&cwd, Path::new(p))
                .to_string_lossy()
                .into_owned(),
        })
        .collect();
    let request = ImportRequest {
        names: args.names.to_vec(),
        provider: args.provider.map(String::from),
        on: args.on.map(String::from),
        paths,
        rename: args.rename.map(String::from),
    };
    // What a listing finds masks everything printed from the moment its `list` returns, without
    // ever unmasking a value resolved before (DECISIONS 46, 73).
    let found = |values: &[(String, String)]| masker.add_found(values);
    let inputs = ImportInputs {
        config: &config,
        text,
        state: &state,
        state_text,
        providers,
        hosts: &hosts,
        env: &env,
        host: &host,
        found: &found,
        owner: args.owner,
        shared: matches!(config.state_config(), StateConfig::Git { .. }),
        location: store.inner.location(),
    };
    let preview = preview_import(&inputs, &request);
    let held: Vec<(String, String)> = preview
        .writes
        .values
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    masker.add_found(&held);
    report.diagnostics(&preview.diagnostics);
    let failed = preview.diagnostics.iter().any(Diagnostic::is_error);
    if !preview.stopped {
        report.import_preview(&preview, !cli.yes && !failed);
    }
    let ready = preview
        .candidates
        .iter()
        .any(|c| matches!(c.action, Action::Import | Action::Adopt));
    let mut code = u8::from(failed);
    if cli.yes && !failed && ready {
        code = commit(cli, &preview, &inputs, &mut store, &said, &env, report);
    }
    ssh.close(&hosts);
    store.release(code, report)
}

/// `--yes` (M7 spec §7.7, M9 spec §7.1): locks (checking the checkout first with the local
/// backend, where nothing checked it yet), reads the state under the lock, then writes what the
/// preview shows. The exit code; the caller unlocks.
fn commit(
    cli: &Cli,
    preview: &Preview,
    inputs: &ImportInputs,
    store: &mut Store,
    said: &[Diagnostic],
    env: &BTreeMap<String, String>,
    report: &Report,
) -> u8 {
    // With the git backend, steps 2 and 3 ran before the preview.
    let ready = inputs.shared
        || (store.check_checkout(inputs.config, report) && store.force_unlock(cli, report));
    if !(ready && store.lock(cli, env, report)) {
        return 1;
    }
    let locked = match store.snapshot(report, said) {
        Ok(locked) => locked,
        Err(error) => return report.fail(*error),
    };
    let faults = faults(env);
    let fault = |point: &str| faults.iter().any(|f| f == point);
    let commit = commit_import(preview, inputs, &locked, &mut *store.inner, &fault);
    report.diagnostics(&commit.warnings);
    match commit.written {
        Ok(written) => {
            report.import_applied(preview, written);
            // Said again after `Done.` (§7.8); `--json` has them once.
            if !report.is_json() {
                let again: Vec<Diagnostic> = preview
                    .diagnostics
                    .iter()
                    .filter(|d| d.code == "import/literal-value")
                    .cloned()
                    .collect();
                report.diagnostics(&again);
            }
            0
        }
        Err(error) => report.fail(*error),
    }
}

/// Whether `provider`'s `list` takes `--path` workspaces (M8 spec §3.1).
fn takes_paths(provider: &dyn Provider) -> bool {
    !provider.capabilities().list_paths.is_no()
}

/// The built-ins whose `list` takes paths, in built-in order: `a, b or c`.
fn path_providers(builtins: &[Arc<dyn Provider>]) -> String {
    let names: Vec<&str> = builtins
        .iter()
        .filter(|p| takes_paths(p.as_ref()))
        .map(|p| p.name())
        .collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => one.to_string(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// `import --path`'s help, naming the providers that take it as `import/path-needs-provider`
/// does.
pub fn path_help() -> String {
    format!(
        "also look in this workspace, with --provider set to {}",
        path_providers(&crate::providers::builtins())
    )
}

/// `import/path-needs-provider`, naming the built-ins whose `list` takes paths, in built-in
/// order (M8 spec §3.5).
fn path_needs_provider(builtins: &[Arc<dyn Provider>]) -> Diagnostic {
    Diagnostic::error(
        "import/path-needs-provider",
        format!(
            "--path needs --provider set to {}",
            path_providers(builtins)
        ),
    )
}

/// `ESCADRE_TEST_IMPORT_FAULT=<point>[,<point>]`: a test hook that makes `import --yes` fail on
/// purpose at those points of §7.7 (plan Decision 30). Debug builds only, so a release `import`
/// never fails on purpose (DECISIONS 73, R12).
#[cfg(debug_assertions)]
fn faults(env: &BTreeMap<String, String>) -> Vec<String> {
    env.get("ESCADRE_TEST_IMPORT_FAULT")
        .map(|v| v.split(',').map(String::from).collect())
        .unwrap_or_default()
}

#[cfg(not(debug_assertions))]
fn faults(_env: &BTreeMap<String, String>) -> Vec<String> {
    Vec::new()
}

/// The accounts the listing itself reaches (§7.1): an API target's with `--on`, else the
/// default account of an API provider `--provider` names. Every API provider on a target, or
/// only the one named.
fn listed_accounts(
    args: &Args,
    resolution: &Resolution,
    providers: &dyn ProviderResolver,
) -> Vec<AccountUse> {
    let services = providers
        .builtins()
        .into_iter()
        .chain(args.provider.map(String::from))
        .filter(|name| args.provider.is_none_or(|p| p == name))
        .filter_map(|name| providers.api_service(&name));
    let mut found: Vec<AccountUse> = Vec::new();
    for service in services {
        let account = match args.on {
            Some(on) => {
                let target = resolution.targets.iter().find(|t| t.name == on);
                let Some((target, key_var)) = target.and_then(|t| Some((t, t.api_key.clone()?)))
                else {
                    continue;
                };
                AccountUse {
                    service,
                    key_var,
                    target: Some(target.name.clone()),
                }
            }
            None if args.provider.is_some() => AccountUse {
                service,
                key_var: service.key_env.to_string(),
                target: None,
            },
            None => continue,
        };
        if !found
            .iter()
            .any(|a| a.service.provider == account.service.provider)
        {
            found.push(account);
        }
    }
    found
}

/// The keys of `accounts`, each once: located at the target that names it.
fn key_uses(accounts: &[AccountUse]) -> Vec<KeyUse> {
    let mut uses: Vec<KeyUse> = Vec::new();
    for account in accounts {
        if uses.iter().any(|u| u.var == account.key_var) {
            continue;
        }
        let path = match &account.target {
            Some(target) => vec!["targets".into(), target.as_str().into(), "api_key".into()],
            None => Vec::new(),
        };
        uses.push(KeyUse {
            var: account.key_var.clone(),
            path,
            agent: None,
        });
    }
    uses
}
