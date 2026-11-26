//! `escadre owners` (M9 spec §8): CODEOWNERS lines for each owned agent's files. It stops on the
//! config's errors, and reads no state, runs no git and contacts no host.

use std::collections::BTreeMap;

use escadre_core::{check_owner, code_owners, owner_missing, resolve_config};
use escadre_provider::{Diagnostic, HostInfo};

use crate::cli::Cli;
use crate::mask::Masker;
use crate::report::Report;
use crate::run::load;
use crate::setup::{Session, home_dir};

pub fn run(
    cli: &Cli,
    add: &[String],
    env: BTreeMap<String, String>,
    report: &Report,
    masker: &Masker,
) -> u8 {
    // Like a usage error, a bad `--add` stops the command before any config is read.
    let bad: Vec<Diagnostic> = add
        .iter()
        .filter_map(|owner| check_owner(owner, Some("--add")))
        .collect();
    if !bad.is_empty() {
        report.diagnostics(&bad);
        return 1;
    }
    let Some(config) = load(cli, report) else {
        return 1;
    };
    let home = match home_dir() {
        Ok(home) => home,
        Err(error) => return report.fail(*error),
    };
    let host = HostInfo {
        home: home.to_string_lossy().into_owned(),
        env,
    };
    // Plugins start as for every command, without a key and printing through the masker
    // (DECISIONS 129 R5), and no state is read.
    let session = Session::new(&config, None, &host.env, report, masker);
    let resolution = resolve_config(&config, &session.providers, &host);
    // Only errors stop it; the config's other warnings are `validate`'s to print.
    let errors: Vec<Diagnostic> = resolution
        .all_diagnostics()
        .into_iter()
        .filter(Diagnostic::is_error)
        .collect();
    if !errors.is_empty() {
        report.diagnostics(&errors);
        return 1;
    }
    // `owner/missing` (M9 spec §3.3), a warning, then the lines' own.
    let missing: Vec<Diagnostic> = owner_missing(&config, false).into_iter().collect();
    report.diagnostics(&missing);
    let out = code_owners(&config, &resolution.agents, add, &host.home);
    report.diagnostics(&out.diagnostics);
    report.owners(&out.lines);
    0
}
