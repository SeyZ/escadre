//! Whether `kimi` is installed (M8 spec §8.9, M7 §5): the binary on `PATH`, the first dotted
//! number of its `--version` line (the format isn't verified; 2.5.2 prints `2.5.2`), and Kimi's
//! home `K` as the exists check. A `KIMI_CODE_HOME` that isn't absolute can't be checked, and
//! `detect` says so (M7 spec "Implementation resolutions", R12).

use escadre_provider::kit::detect::{Tool, dotted_version};
use escadre_provider::kit::diagnostics::relative_home_var;
use escadre_provider::kit::paths::{HomeVar, home_var, join};
use escadre_provider::{DetectContext, Detection};

/// The variable that moves `K`.
const VAR: &str = "KIMI_CODE_HOME";

pub(crate) fn detect(ctx: &DetectContext) -> Detection {
    // Kimi reads a set but blank value as the folder it runs in (`??` only skips an unset one,
    // DECISIONS 114 (c)), so a blank one is relative too.
    let blank = ctx
        .host
        .env
        .get(VAR)
        .is_some_and(|value| value.trim().is_empty());
    let (home, var) = match home_var(&ctx.host, VAR) {
        _ if blank => (None, None),
        HomeVar::Unset => (Some(join(&ctx.host.home, ".kimi-code")), None),
        HomeVar::Path(path) => (Some(path), Some(VAR)),
        HomeVar::Relative => (None, None),
    };
    let tool = Tool {
        provider: "kimi",
        binary: "kimi",
        home: home.as_deref(),
        version: dotted_version,
    };
    match home {
        Some(_) => tool.detect_naming(ctx, var),
        None => tool.detect_with_relative_home(ctx, relative_home_var("kimi", VAR)),
    }
}
