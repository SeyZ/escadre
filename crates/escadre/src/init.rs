//! `escadre init` (M7 spec §6): a starter `escadre.yaml` and role file for the tools on this
//! machine, or a copy of a shipped example. Never overwrites a file and never asks anything.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use escadre_core::{
    HostPool, LocalFs, STARTER_ROLE, STARTER_ROLE_PATH, SpawnSsh, create_files, detect_starters,
    existing, nested, render_example, render_init, starter_config,
};
use escadre_provider::{Diagnostic, ProviderContext};

use crate::cli::Cli;
use crate::mask::Masker;
use crate::paths::absolutize;
use crate::providers::Providers;
use crate::report::Report;
use crate::run::probe_timeout;

mod examples {
    include!(concat!(env!("OUT_DIR"), "/examples.rs"));
}

pub use examples::EXAMPLES;

pub fn run(
    cli: &Cli,
    example: Option<&str>,
    env: &BTreeMap<String, String>,
    report: &Report,
    masker: &Masker,
) -> u8 {
    let cwd = match std::env::current_dir() {
        Ok(cwd) => cwd,
        Err(e) => {
            return report.fail(Diagnostic::error(
                "runtime/cwd",
                format!("can't read the current directory: {e}"),
            ));
        }
    };
    let no_file = |path: &Path| {
        Diagnostic::error(
            "init/config-path",
            format!("--config {} doesn't name a file", path.display()),
        )
        .with_fix("name the file to create, like --config ./escadre.yaml")
    };
    let path: PathBuf = match &cli.config {
        // `/`, `.` and `..` name a directory, never the file to create.
        Some(path) if path.file_name().is_none() => return report.fail(no_file(path)),
        Some(path) => absolutize(&cwd, path),
        None => cwd.join("escadre.yaml"),
    };
    let (Some(dir), Some(config_name)) = (path.parent(), path.file_name()) else {
        return report.fail(no_file(&path));
    };
    let dir = dir.to_path_buf();
    let config_name = config_name.to_string_lossy().into_owned();
    if let Some(name) = example {
        return copy_example(name, &dir, &config_name, report);
    }
    let others = vec![STARTER_ROLE_PATH.to_string()];
    let taken = existing(&dir, &config_name, &others);
    if !taken.is_empty() {
        report.diagnostics(&taken);
        return 1;
    }
    let Some(home) = std::env::home_dir() else {
        return report.fail(
            Diagnostic::error("runtime/home", "can't find your home directory")
                .with_fix("set HOME, then rerun"),
        );
    };
    // Built-ins only, so no plugin starts and there's nothing to pre-fill the masker with.
    let providers = Providers::new(
        std::env::var_os("PATH"),
        report.plugin_stderr(),
        masker.clone(),
        Box::new(Vec::new),
    );
    // Every variable set here, by name, as `run` gives them.
    let present = std::env::vars_os()
        .filter_map(|(key, _)| key.into_string().ok())
        .collect();
    let local = ProviderContext {
        fs: &LocalFs,
        home: home.to_string_lossy().into_owned(),
        env: env.clone(),
        env_present: present,
        http: None,
        account: None,
    };
    // Nothing remote: detection runs on this machine only.
    let hosts = HostPool::new(local, Vec::new(), Arc::new(SpawnSsh::default()), None)
        .with_path(std::env::var_os("PATH"))
        .with_probe_timeout(probe_timeout(env));
    let detected = detect_starters(&providers, &hosts, &dir, &config_name);
    let mut diagnostics: Vec<Diagnostic> = nested(&dir).into_iter().collect();
    diagnostics.extend(detected.diagnostics.iter().cloned());
    report.diagnostics(&diagnostics);
    let files = vec![
        (config_name.clone(), starter_config(&detected.agents)),
        (STARTER_ROLE_PATH.to_string(), STARTER_ROLE.to_string()),
    ];
    if let Err(found) = create_files(&dir, &files) {
        report.diagnostics(&found);
        return 1;
    }
    report.init(
        &render_init(&detected.agents, &config_name, report.color),
        files.into_iter().map(|(name, _)| name).collect(),
        Some(&detected.found),
    );
    0
}

/// `--example <name>`: every file of the example next to the config path, its `escadre.yaml`
/// at that path, with `create_new`.
fn copy_example(name: &str, dir: &Path, config_name: &str, report: &Report) -> u8 {
    let Some((_, files)) = EXAMPLES.iter().find(|(n, _)| *n == name) else {
        let mut names: Vec<&str> = EXAMPLES.iter().map(|(n, _)| *n).collect();
        names.sort();
        return report.fail(
            Diagnostic::error(
                "init/unknown-example",
                format!("there's no example named \"{name}\""),
            )
            .with_fix(format!("available examples: {}", names.join(", "))),
        );
    };
    let target = |path: &str| match path {
        "escadre.yaml" => config_name.to_string(),
        other => other.to_string(),
    };
    let others: Vec<String> = files
        .iter()
        .filter(|(path, _)| *path != "escadre.yaml")
        .map(|(path, _)| target(path))
        .collect();
    let taken = existing(dir, config_name, &others);
    if !taken.is_empty() {
        report.diagnostics(&taken);
        return 1;
    }
    report.diagnostics(&nested(dir).into_iter().collect::<Vec<_>>());
    let files: Vec<(String, String)> = files
        .iter()
        .map(|(path, content)| (target(path), content.to_string()))
        .collect();
    if let Err(found) = create_files(dir, &files) {
        report.diagnostics(&found);
        return 1;
    }
    let written: Vec<String> = files.into_iter().map(|(path, _)| path).collect();
    report.init(&render_example(name, &written, report.color), written, None);
    0
}
