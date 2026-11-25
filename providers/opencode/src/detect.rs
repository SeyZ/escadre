//! Whether `opencode` is installed (M8 spec §6.9, M7 spec §5): the binary on `PATH`, its version
//! from a `--version` line that is exactly like `1.1.53`, and a global directory `G` (§6.1) that
//! exists without the binary. Both lines write the same files, so the version is informational.
//! An `XDG_CONFIG_HOME` that isn't absolute can't be checked, and `detect` says so (M7 spec
//! "Implementation resolutions"). Running `opencode --version` may write OpenCode's own cache
//! file (`$XDG_CACHE_HOME/opencode/version`), as `--help` does.

use escadre_provider::kit::detect::{Tool, failed};
use escadre_provider::kit::diagnostics::relative_home_var;
use escadre_provider::kit::paths::{HomeVar, home_var, join};
use escadre_provider::{DetectContext, Detection};

use crate::NAME;

const XDG: &str = "XDG_CONFIG_HOME";

pub fn detect(ctx: &DetectContext) -> Detection {
    let tool = |home| Tool {
        provider: NAME,
        binary: "opencode",
        home,
        version,
    };
    let path = match ctx.probe.which("opencode") {
        Ok(path) => path,
        Err(error) => return failed(error),
    };
    if let Some(path) = path {
        return tool(None).run(ctx, &path);
    }
    let mut diagnostics = Vec::new();
    let mut globals = Vec::new();
    match home_var(&ctx.host, XDG) {
        HomeVar::Path(xdg) => globals.push((join(&xdg, "opencode"), Some(XDG))),
        HomeVar::Relative => diagnostics.push(relative_home_var(NAME, XDG)),
        HomeVar::Unset => {}
    }
    globals.push((join(&ctx.host.home, ".config/opencode"), None));
    // The first `G` that exists gets the warning.
    let found = globals
        .iter()
        .map(|(g, var)| tool(Some(g)).missing(ctx, *var))
        .find(|detection| !detection.diagnostics.is_empty());
    diagnostics.extend(
        found
            .into_iter()
            .flat_map(|detection| detection.diagnostics),
    );
    Detection {
        installed: false,
        version: None,
        diagnostics,
    }
}

/// `/^(\d+\.\d+\.\d+)$/`.
fn version(line: &str) -> Option<String> {
    let parts: Vec<&str> = line.split('.').collect();
    let number = |part: &&str| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    (parts.len() == 3 && parts.iter().all(number)).then(|| line.to_string())
}
