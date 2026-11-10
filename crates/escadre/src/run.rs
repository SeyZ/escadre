use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{IsTerminal, Write};
use std::path::PathBuf;

use clap::Parser;
use escadre_core::{
    LoadedConfig, LocalFs, ProviderResolver, ResolvedAgent, State, apply_plan, compute_plan,
    config_not_found, detect_drift, find_config, format_diagnostic, has_errors, load_config,
    plan_columns, read_state, render_apply_line, render_apply_summary, render_drift, render_plan,
    render_valid, resolve_config,
};
use escadre_provider::{Diagnostic, ProviderContext};

use crate::cli::{Cli, Command};
use crate::color::color_enabled;
use crate::paths::{absolutize, display_path};
use crate::prompt::confirm;
use crate::providers::Providers;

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
    let ui = Ui {
        color: color_enabled(&env, std::io::stdout().is_terminal()),
    };
    run(&cli, env, &ui)
}

struct Ui {
    color: bool,
}

impl Ui {
    /// Writes to stdout, ignoring a closed pipe.
    fn out(&self, text: &str) {
        let mut stdout = std::io::stdout().lock();
        let _ = stdout.write_all(text.as_bytes());
        let _ = stdout.flush();
    }

    /// Writes each diagnostic to stderr.
    fn diagnostics(&self, diagnostics: &[Diagnostic]) {
        let mut stderr = std::io::stderr().lock();
        for d in diagnostics {
            let _ = writeln!(stderr, "{}", format_diagnostic(d, self.color));
        }
    }

    /// Prints `d` and returns exit code 1.
    fn fail(&self, d: Diagnostic) -> u8 {
        self.diagnostics(&[d]);
        1
    }
}

fn run(cli: &Cli, env: BTreeMap<String, String>, ui: &Ui) -> u8 {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(e) => {
            return ui.fail(Diagnostic::error(
                "runtime/cwd",
                format!("can't read the current directory: {e}"),
            ));
        }
    };
    let path: PathBuf = match &cli.config {
        Some(path) => absolutize(&cwd, path),
        None => match find_config(&cwd) {
            Some(path) => path,
            None => return ui.fail(config_not_found()),
        },
    };
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    let loaded = load_config(&path, &display_path(&cwd, &path));
    ui.diagnostics(&loaded.diagnostics);
    let Some(config) = loaded.config else {
        return 1;
    };
    let Some(home) = std::env::home_dir() else {
        return ui.fail(
            Diagnostic::error("runtime/home", "can't find your home directory")
                .with_fix("set HOME, then rerun"),
        );
    };
    let home = home.to_string_lossy().into_owned();
    let providers = Providers::new(std::env::var_os("PATH"));
    let resolution = resolve_config(&config, &providers, &home);
    ui.diagnostics(&resolution.diagnostics);
    if has_errors(&resolution.diagnostics) {
        return 1;
    }
    if cli.command == Command::Validate {
        ui.out(&render_valid(
            &config.file_name(),
            resolution.agents.len(),
            ui.color,
        ));
        return 0;
    }
    let state = match read_state(&config.dir) {
        Ok(state) => state,
        Err(error) => return ui.fail(error.into_diagnostic("state/invalid")),
    };
    let ctx = ProviderContext {
        fs: &LocalFs,
        home,
        env,
    };
    match cli.command {
        Command::Drift => drift(&state, &providers, &ctx, ui),
        Command::Destroy => change(cli, &config, &[], &state, &providers, &ctx, ui),
        _ => change(
            cli,
            &config,
            &resolution.agents,
            &state,
            &providers,
            &ctx,
            ui,
        ),
    }
}

fn drift(state: &State, providers: &dyn ProviderResolver, ctx: &ProviderContext, ui: &Ui) -> u8 {
    let out = detect_drift(state, providers, ctx);
    ui.diagnostics(&out.diagnostics);
    if has_errors(&out.diagnostics) {
        return 1;
    }
    ui.out(&render_drift(&out.items, ui.color));
    if out.items.is_empty() { 0 } else { 2 }
}

/// `plan`, `apply` and `destroy`: prints the plan, then confirms and applies it unless planning.
fn change(
    cli: &Cli,
    config: &LoadedConfig,
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    ctx: &ProviderContext,
    ui: &Ui,
) -> u8 {
    let out = compute_plan(agents, state, providers, ctx);
    ui.diagnostics(&out.diagnostics);
    if has_errors(&out.diagnostics) {
        return 1;
    }
    ui.out(&render_plan(&out.plan, ui.color, &config.file_name()));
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
        if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
            return ui.fail(
                Diagnostic::error(
                    format!("{verb}/needs-confirmation"),
                    format!("refusing to {verb} without confirmation"),
                )
                .with_fix(format!("run escadre {verb} --yes")),
            );
        }
        ui.out("\n");
        let confirmed = confirm(
            question,
            &mut std::io::stdin().lock(),
            &mut std::io::stdout(),
        )
        .unwrap_or(false);
        if !confirmed {
            ui.out("  Nothing changed.\n");
            return 0;
        }
    }
    if !silent {
        ui.out("\n");
    }
    let columns = plan_columns(&out.plan);
    let result = apply_plan(&out.plan, state, &config.dir, providers, ctx, &mut |c| {
        ui.out(&format!("{}\n", render_apply_line(c, &columns, ui.color)));
    });
    match result {
        Ok(_) if silent => 0,
        Ok(_) => {
            ui.out(&render_apply_summary(&out.plan));
            0
        }
        Err(error) => ui.fail(error.into_diagnostic("apply/failed")),
    }
}
