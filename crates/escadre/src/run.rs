use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Arc;

use clap::Parser;
use escadre_core::{
    DriftKind, HostPool, Hosts, LoadedConfig, LocalFs, ProviderResolver, ResolvedAgent, Secrets,
    SpawnSsh, SshRunner, State, Values, apply_plan, compute_plan, config_not_found,
    detect_drift_with, find_config, has_errors, known_hosts, load_config, plan_columns, read_state,
    resolve_config, ssh_exit_args,
};
use escadre_provider::{Diagnostic, HostInfo, ProviderContext};

use crate::cli::{Cli, Command};
use crate::color::color_enabled;
use crate::paths::{absolutize, display_path};
use crate::prompt::confirm;
use crate::providers::Providers;
use crate::report::Report;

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
    let report = if cli.json {
        Report::json(cli.command.name())
    } else {
        Report::text(color_enabled(&env, std::io::stdout().is_terminal()))
    };
    let code = run(&cli, env, &report);
    report.finish(code)
}

fn run(cli: &Cli, env: BTreeMap<String, String>, report: &Report) -> u8 {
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
    let providers = Providers::new(
        std::env::var_os("PATH"),
        Arc::new(|line: &str| eprintln!("{line}")),
    );
    let resolution = resolve_config(&config, &providers, &host);
    let found = resolution.all_diagnostics();
    report.diagnostics(&found);
    if has_errors(&found) {
        return 1;
    }
    if cli.command == Command::Validate {
        let names = resolution.agents.iter().map(|a| a.spec.name.clone());
        report.valid(&config.file_name(), names.collect());
        return 0;
    }
    let state = match read_state(&config.dir) {
        Ok(state) => state,
        Err(error) => return report.fail(error.into_diagnostic("state/invalid")),
    };
    // One master connection per host for the whole run, closed before exiting (M2 spec §4).
    let control_path = (host.env.get("ESCADRE_SSH_MULTIPLEX").map(String::as_str) != Some("0"))
        .then(|| format!("/tmp/escadre-{}-%C", std::process::id()));
    let ssh: Arc<dyn SshRunner> = Arc::new(SpawnSsh::default());
    // Secret values come from this process's environment, then `.env` (M4 spec §2.1).
    let secrets = Secrets::new(host.env.clone(), &config);
    // Every variable set here, by name: `env_present` reports names only, values ignored.
    let present = std::env::vars_os()
        .filter_map(|(key, _)| key.into_string().ok())
        .collect();
    let local = ProviderContext {
        fs: &LocalFs,
        home: host.home,
        env: host.env,
        env_present: present,
    };
    let hosts = HostPool::new(
        local,
        known_hosts(&resolution.targets, &state),
        ssh.clone(),
        control_path.clone(),
    );
    let code = match cli.command {
        Command::Drift => drift(&state, &providers, &hosts, &secrets, report),
        Command::Destroy => change(cli, &config, &[], &state, &providers, &hosts, report),
        _ => change(
            cli,
            &config,
            &resolution.agents,
            &state,
            &providers,
            &hosts,
            report,
        ),
    };
    if let Some(control_path) = &control_path {
        for host in hosts.contacted() {
            ssh.run(&ssh_exit_args(host, control_path), None);
        }
    }
    code
}

/// `drift` (M1 spec §10), through the values of the variables state records (M4 spec §6.7).
fn drift(
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    secrets: &Secrets,
    report: &Report,
) -> u8 {
    let mut values = Values::default();
    values.add_recorded(state, secrets);
    // A broken `.env` stops here: the values it holds aren't unset, they're unknown.
    report.diagnostics(&values.diagnostics);
    if has_errors(&values.diagnostics) {
        return 1;
    }
    let out = detect_drift_with(state, providers, hosts, &values.values);
    report.diagnostics(&out.diagnostics);
    if has_errors(&out.diagnostics) {
        return 1;
    }
    report.drift(&out.items);
    // Only what changed exits 2; a resource left unchecked doesn't.
    let changed = out.items.iter().any(|i| i.kind != DriftKind::Unchecked);
    if changed { 2 } else { 0 }
}

/// `plan`, `apply` and `destroy` (M1 spec §8, §9, §11).
fn change(
    cli: &Cli,
    config: &LoadedConfig,
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    report: &Report,
) -> u8 {
    let out = compute_plan(agents, state, providers, hosts);
    // The core's channel diagnostics come first (M4 spec §3).
    let mut found = out.channel_diagnostics.clone();
    found.extend(out.diagnostics.iter().cloned());
    report.diagnostics(&found);
    if has_errors(&found) {
        return 1;
    }
    report.plan(&out.plan, &config.file_name());
    if cli.command == Command::Plan {
        return 0;
    }
    // With no changes there's nothing to confirm or report, but the hashes of files that already
    // match are still recorded.
    let silent = out.plan.changes.is_empty();
    let (verb, question) = match cli.command {
        Command::Destroy => ("destroy", "  Destroy these agents? (y/N) "),
        _ => ("apply", "  Apply these changes? (y/N) "),
    };
    if !cli.yes && !silent {
        // `--json` never prompts, and neither does a pipe.
        if report.is_json() || !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal())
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
    let result = apply_plan(&out.plan, state, &config.dir, providers, hosts, &mut |c| {
        report.applied(c, &columns)
    });
    match result {
        Ok(_) if silent => 0,
        Ok(_) => {
            report.done(&out.plan);
            0
        }
        Err(error) => report.fail(error.into_diagnostic("apply/failed")),
    }
}
