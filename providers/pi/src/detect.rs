//! Whether `pi` is installed (M8 spec §7.9, M7 spec §5): the binary on `PATH`, its version the
//! first dotted number of its `--version` line, and Pi's agent directory `A` for the exists
//! check. The docs say `pi --version` prints `1.5.1`, but a sandboxed run printed nothing, so
//! that case gets its own message. A `PI_CODING_AGENT_DIR` that isn't absolute can't be checked,
//! and `detect` says so (M7 spec "Implementation resolutions").

use std::sync::OnceLock;

use escadre_provider::kit::detect::{Tool, dotted_version};
use escadre_provider::kit::diagnostics::relative_home_var;
use escadre_provider::kit::paths::{HomeVar, home_var, join};
use escadre_provider::{DetectContext, Detection, Probe, Result, VersionOutput};

/// The variable that moves `A`.
const VAR: &str = "PI_CODING_AGENT_DIR";

pub fn detect(ctx: &DetectContext) -> Detection {
    // `$PI_CODING_AGENT_DIR` if set, else `~/.pi/agent`; a relative one is never looked at.
    let (a, var) = match home_var(&ctx.host, VAR) {
        HomeVar::Unset => (Some(join(&ctx.host.home, ".pi/agent")), None),
        HomeVar::Path(path) => (Some(path), Some(VAR)),
        HomeVar::Relative => (None, None),
    };
    let tool = Tool {
        provider: "pi",
        binary: "pi",
        home: a.as_deref(),
        version: dotted_version,
    };
    let probe = Recording {
        probe: ctx.probe,
        output: OnceLock::new(),
    };
    let recorded = DetectContext::new(ctx.host.with_fs(ctx.host.fs), &probe);
    let mut detection = match a {
        Some(_) => tool.detect_naming(&recorded, var),
        None => tool.detect_with_relative_home(&recorded, relative_home_var("pi", VAR)),
    };
    let printed_nothing = match probe.output.get() {
        Some(VersionOutput::Exited(0)) => true,
        Some(VersionOutput::Line(line)) => line.trim().is_empty(),
        _ => false,
    };
    if printed_nothing {
        for d in &mut detection.diagnostics {
            if d.code == "pi/version" {
                d.message = "pi --version printed nothing".into();
            }
        }
    }
    detection
}

/// The probe, remembering what `pi --version` gave.
struct Recording<'a> {
    probe: &'a dyn Probe,
    output: OnceLock<VersionOutput>,
}

impl Probe for Recording<'_> {
    fn which(&self, name: &str) -> Result<Option<String>> {
        self.probe.which(name)
    }

    fn version(&self, path: &str) -> Result<VersionOutput> {
        let output = self.probe.version(path)?;
        // `detect` runs `--version` once, so the first output is the only one.
        let _ = self.output.set(output.clone());
        Ok(output)
    }
}
