//! `escadre state unlock` (M9 spec §7.10): removes a lock an interrupted run left, without
//! applying anything and without any host's keys.

use std::collections::BTreeMap;

use escadre_core::{
    Secrets, StateConfig, StoreSetup, Unlocked, open_store, referenced_names, values_of_names,
};

use crate::cli::{Cli, StateCommand};
use crate::mask::Masker;
use crate::providers::registry;
use crate::report::Report;
use crate::run::{load, masking};
use crate::setup::default_keys;

/// Runs `escadre state <command>`. It loads the config (its syntax and shape only: a lock goes
/// away even when a provider is missing), then works on its store. It resolves nothing (plan
/// Decision 84): a shared store's git gets none of the variables the config references nor any
/// API key, and what it prints is masked with their values from this process's environment
/// (`.env` stays closed).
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
    let setup = match config.state_config() {
        StateConfig::Local => StoreSetup {
            env,
            hidden: Vec::new(),
            init: false,
            mask: None,
        },
        StateConfig::Git { remote, .. } => {
            report.shared_state(&remote, config.locate(&["state".into()]));
            let mut hidden = referenced_names(&config);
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
                mask: Some(masking(masker)),
            }
        }
    };
    let mut store = open_store(&config, setup);
    match command {
        // The removed record prints as its own line, which says what `state/force-unlocked`
        // would.
        StateCommand::Unlock { id } => match store.force_unlock(id) {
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
        },
    }
}
