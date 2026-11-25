//! Whether `grok` is installed (M8 spec §9.9, M7 spec §5): the binary on `PATH`, its version
//! from `grok 1.0.77 (50ca579fa996)`, and Grok Build's home `H` for the exists check. Grok Build
//! reads a non-empty `GROK_HOME` as written (DECISIONS 118, 119 (b)), so one that isn't an
//! absolute path can't be checked, and `detect` says so (M7 spec "Implementation resolutions",
//! R12).

use escadre_provider::kit::detect::Tool;
use escadre_provider::kit::diagnostics::relative_home_var;
use escadre_provider::kit::paths::HomeVar;
use escadre_provider::{DetectContext, Detection};

use crate::NAME;
use crate::inspect::{VAR, grok_home};

pub fn detect(ctx: &DetectContext) -> Detection {
    let home = match grok_home(&ctx.host) {
        HomeVar::Path(path) => Some(path),
        HomeVar::Unset | HomeVar::Relative => None,
    };
    let tool = Tool {
        provider: NAME,
        binary: "grok",
        home: home.as_deref(),
        version,
    };
    match home {
        Some(_) => tool.detect_naming(ctx, Some(VAR)),
        None => tool.detect_with_relative_home(ctx, relative_home_var(NAME, VAR)),
    }
}

/// `/^grok (\d+\.\d+\.\d+)\b/`.
fn version(line: &str) -> Option<String> {
    let rest = line.strip_prefix("grok ")?;
    let mut end = 0;
    for part in 0..3 {
        let digits = rest[end..].bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        end += digits;
        if part < 2 {
            rest[end..].strip_prefix('.')?;
            end += 1;
        }
    }
    let boundary = rest[end..]
        .chars()
        .next()
        .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
    boundary.then(|| rest[..end].to_string())
}
