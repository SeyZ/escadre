//! Whether Cursor's CLI is installed (M8 spec §5.9, M7 spec §5). The CLI "will try to auto-update
//! by default" and `agent` is a common name, so `agent --version` runs only from `~/.local/bin`,
//! the documented install location. An `agent` found anywhere else counts when Cursor's directory
//! exists, with no version. A `CURSOR_CONFIG_DIR` that isn't absolute can't be checked, and
//! `detect` says so (M7 spec "Implementation resolutions").

use escadre_provider::kit::detect::{Tool, dotted_version, failed};
use escadre_provider::kit::diagnostics::relative_home_var;
use escadre_provider::kit::paths::{self, HomeVar, join};
use escadre_provider::{DetectContext, Detection, Diagnostic, Probe, Result, VersionOutput};

use crate::NAME;

const CONFIG_DIR: &str = "CURSOR_CONFIG_DIR";

pub fn detect(ctx: &DetectContext) -> Detection {
    let home = &ctx.host.home;
    // `$CURSOR_CONFIG_DIR` if set, else `~/.cursor`; a relative one is never looked at.
    let (dir, var) = match paths::home_var(&ctx.host, CONFIG_DIR) {
        HomeVar::Unset => (Some(join(home, ".cursor")), None),
        HomeVar::Path(dir) => (Some(dir), Some(CONFIG_DIR)),
        HomeVar::Relative => (None, None),
    };
    let tool = Tool {
        provider: NAME,
        binary: "agent",
        home: dir.as_deref(),
        version: dotted_version,
    };
    let found = match ctx.probe.which("agent") {
        Ok(found) => found,
        Err(error) => return failed(error),
    };
    let elsewhere = found.is_some();
    let Some(path) = found.filter(|path| *path == join(home, ".local/bin/agent")) else {
        return match &dir {
            // Says why there's no exists check, whether or not an `agent` was found elsewhere.
            None => tool.detect_with_relative_home(
                &replayed(ctx, &Replay::NotFound),
                relative_home_var(NAME, CONFIG_DIR),
            ),
            Some(_) if !elsewhere => tool.missing(ctx, var),
            Some(_) => match tool.home_exists(ctx, var) {
                Ok(installed) => Detection {
                    installed,
                    ..Detection::default()
                },
                Err(warning) => warning,
            },
        };
    };
    let output = match ctx.probe.version(&path) {
        Ok(output) => output,
        Err(error) => return failed(error),
    };
    // Grok Build also installs an `agent`; what it prints isn't verified, but `grok …` is its.
    if matches!(&output, VersionOutput::Line(line) if line.starts_with("grok ")) {
        return Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "cursor/agent-is-grok",
                    "the agent command on PATH belongs to grok-build, not Cursor",
                )
                .with_fix("put Cursor's agent (installed in ~/.local/bin) first on PATH"),
            ],
        };
    }
    let ran = Replay::Ran {
        path: path.clone(),
        output,
    };
    tool.run(&replayed(ctx, &ran), &path)
}

/// `ctx` with `probe` instead of the host's.
fn replayed<'a>(ctx: &'a DetectContext, probe: &'a dyn Probe) -> DetectContext<'a> {
    DetectContext::new(ctx.host.with_fs(ctx.host.fs), probe)
}

/// What the one `which` and the one `--version` gave, replayed so the kit gives its version and
/// warnings without running `agent` a second time.
enum Replay {
    NotFound,
    Ran { path: String, output: VersionOutput },
}

impl Probe for Replay {
    fn which(&self, _name: &str) -> Result<Option<String>> {
        Ok(match self {
            Replay::NotFound => None,
            Replay::Ran { path, .. } => Some(path.clone()),
        })
    }

    fn version(&self, _path: &str) -> Result<VersionOutput> {
        Ok(match self {
            // `which` found nothing, so the kit never asks.
            Replay::NotFound => VersionOutput::Exited(0),
            Replay::Ran { output, .. } => output.clone(),
        })
    }
}
