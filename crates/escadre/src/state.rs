//! `escadre state unlock` (M9 spec §7.10): removes a lock an interrupted run left, without
//! applying anything and without any host's keys.

use std::collections::BTreeMap;

use escadre_core::{StoreSetup, Unlocked, open_store};

use crate::cli::{Cli, StateCommand};
use crate::report::Report;
use crate::run::load;

/// Runs `escadre state <command>`. It loads the config (its syntax and shape only: a lock goes
/// away even when a provider is missing), then works on its store.
pub fn run(
    cli: &Cli,
    command: &StateCommand,
    env: &BTreeMap<String, String>,
    report: &Report,
) -> u8 {
    let Some(config) = load(cli, report) else {
        return 1;
    };
    let setup = StoreSetup {
        env,
        hidden: Vec::new(),
        init: false,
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
