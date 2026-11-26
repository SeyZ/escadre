//! `escadre state push` and `escadre state unlock` (M9 spec §7.10): replace the state with a
//! checked file under the lock, or remove a lock an interrupted run left, without applying
//! anything and without any host's keys.

use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::path::Path;

use escadre_core::{
    LoadedConfig, Secrets, State, StateConfig, StoreSetup, Unlocked, has_errors, open_store,
    read_pushed, referenced_names, resolve_config, values_of_names,
};
use escadre_provider::{Diagnostic, HostInfo};

use escadre_core::shown::{self, Kind};

use crate::cli::{Cli, StateCommand};
use crate::mask::Masker;
use crate::prompt::confirm;
use crate::providers::registry;
use crate::report::{Report, agent_count};
use crate::run::{Store, load, masking, store_setup};
use crate::setup::{Session, default_keys, home_dir};

/// Runs `escadre state <command>`.
pub fn run(
    cli: &Cli,
    command: &StateCommand,
    env: &BTreeMap<String, String>,
    report: &Report,
    masker: &Masker,
) -> u8 {
    let Some(config) = load(cli, report) else {
        return 1;
    };
    match command {
        StateCommand::Push { file, .. } => push(cli, &config, file, env, report, masker),
        StateCommand::Unlock { id } => unlock(&config, id, env, report, masker),
    }
}

/// `state unlock <id>`. The config is loaded for its syntax and shape only: a lock goes away
/// even when a provider is missing. It resolves nothing (plan Decision 84): a shared store's git
/// gets none of the variables the config references nor any API key, and what it prints is
/// masked with their values from this process's environment (`.env` stays closed).
fn unlock(
    config: &LoadedConfig,
    id: &str,
    env: &BTreeMap<String, String>,
    report: &Report,
    masker: &Masker,
) -> u8 {
    let setup = match config.state_config() {
        StateConfig::Local => StoreSetup {
            env,
            hidden: Vec::new(),
            init: false,
            take_over: false,
            mask: None,
        },
        StateConfig::Git { remote, .. } => {
            report.shared_state(&remote, config.locate(&["state".into()]));
            let mut hidden = referenced_names(config);
            for name in default_keys(&registry()) {
                if !hidden.contains(&name) {
                    hidden.push(name);
                }
            }
            let secrets = Secrets::env_only(env.clone());
            masker.add_found(&values_of_names(&hidden, &secrets));
            StoreSetup {
                env,
                hidden,
                init: false,
                take_over: false,
                mask: Some(masking(masker)),
            }
        }
    };
    let mut store = open_store(config, setup);
    // The removed record prints as its own line, which says what `state/force-unlocked` would.
    match store.force_unlock(id) {
        Ok(Unlocked {
            lock: Some(lock), ..
        }) => {
            report.unlocked(&lock);
            0
        }
        Ok(Unlocked { diagnostic, .. }) => {
            report.diagnostics(&[diagnostic]);
            0
        }
        Err(error) => report.fail(error.into_diagnostic("state/unlock-failed")),
    }
}

/// `state push <file>` (§7.10): validate the config, check the file (it's state, strictly, with
/// no secret-looking string and no value of a variable the config references), then, as
/// `apply` does, check the checkout, `--force-unlock`, lock, read the state it replaces (any
/// state, or none), ask, save the file's state re-serialized, and unlock on every path.
fn push(
    cli: &Cli,
    config: &LoadedConfig,
    file: &Path,
    env: &BTreeMap<String, String>,
    report: &Report,
    masker: &Masker,
) -> u8 {
    let home = match home_dir() {
        Ok(home) => home,
        Err(error) => return report.fail(*error),
    };
    let host = HostInfo {
        home: home.to_string_lossy().into_owned(),
        env: env.clone(),
    };
    // No state is read before the config is valid: with the git backend the local file is
    // ignored, and the state to replace is read under the lock.
    let session = Session::new(config, None, env, report, masker);
    let resolution = resolve_config(config, &session.providers, &host);
    let checks = resolution.all_diagnostics();
    report.diagnostics(&checks);
    if has_errors(&checks) {
        return 1;
    }
    // The file as written on the command line names it in every message, cleaned like a value
    // read from the state (DECISIONS 156 (e)).
    let typed = file.display().to_string();
    let shown = shown::name(Kind::File, &typed);
    let fix = format!("fix {shown}, then rerun escadre state push");
    let bytes = match std::fs::read(file) {
        Ok(bytes) => bytes,
        Err(e) => {
            return report.fail(
                Diagnostic::error("state/invalid", format!("can't read {shown}: {e}"))
                    .with_fix(fix),
            );
        }
    };
    // Every value of every variable the config references, from the environment and `.env`,
    // read for this check only.
    let values: Vec<(String, String)> = referenced_names(config)
        .into_iter()
        .flat_map(|name| {
            let every = session.secrets.every_value(&name);
            every.into_iter().map(move |value| (name.clone(), value))
        })
        .collect();
    let pushed = match read_pushed(&bytes, &shown, &values) {
        Ok(state) => state,
        Err(error) => return report.fail(error.into_diagnostic("state/invalid")),
    };
    let setup = store_setup(cli, config, &resolution, &session, env, report, masker);
    let mut store = Store::new(open_store(config, setup));
    if !store.lock_for(cli, config, env, report) {
        return store.release(1, report);
    }
    let snapshot = match store.snapshot(report, &[]) {
        Ok(snapshot) => snapshot,
        Err(error) => {
            report.fail(push_again(*error));
            return store.release(1, report);
        }
    };
    let location = store.inner.location();
    let previous = (!snapshot.bytes.is_empty()).then(|| agents_in(&snapshot.state));
    let agents = agents_in(&pushed);
    if !cli.yes {
        // `--json` never prompts, and neither does a pipe.
        if report.is_json() || !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
        {
            let mut refusal = Diagnostic::error(
                "state/needs-confirmation",
                "refusing to replace the state without confirmation",
            )
            .with_fix(format!("run escadre state push {shown} --yes"));
            if let StateConfig::Git { .. } = config.state_config() {
                refusal = refusal.with_path(vec!["state".into()]);
            }
            report.fail(refusal);
            return store.release(1, report);
        }
        let question = match previous {
            Some(n) => format!(
                "  Replace {location} ({}) with {shown} ({})? (y/N) ",
                agent_count(n),
                agent_count(agents)
            ),
            None => format!(
                "  Create {location} from {shown} ({})? (y/N) ",
                agent_count(agents)
            ),
        };
        report.out("\n");
        let confirmed = confirm(
            &question,
            &mut std::io::stdin().lock(),
            &mut std::io::stdout(),
        )
        .unwrap_or(false);
        if !confirmed {
            report.out("  Nothing changed.\n");
            return store.release(0, report);
        }
    }
    if let Err(error) = store.save(&pushed) {
        report.fail(push_again(*error));
        return store.release(1, report);
    }
    report.state_pushed(
        &shown,
        shown::name_json(&typed),
        agents,
        previous,
        &location,
    );
    store.release(0, report)
}

/// The agents a state holds: applied and imported.
fn agents_in(state: &State) -> usize {
    state.agents.len() + state.imported.len()
}

/// `error` with the fix `state push` gives (DECISIONS 155 (b)): where apply's says to apply
/// again, the push is what to run again.
fn push_again(mut error: Diagnostic) -> Diagnostic {
    error.fix = match error.code.as_str() {
        "state/lock-lost" => {
            Some("run escadre plan to check the state, then run escadre state push again".into())
        }
        "state/conflict" => Some(
            "someone removed the lock with --force-unlock: run escadre plan, then run escadre state push again"
                .into(),
        ),
        _ => error.fix,
    };
    error
}
