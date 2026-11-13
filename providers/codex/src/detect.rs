//! Whether `codex` is installed (M7 spec §5): the binary on `PATH`, its version from
//! `codex-cli 0.167.0` (`codex-verified.md` §8).

use escadre_provider::kit::detect::Tool;
use escadre_provider::{DetectContext, Detection};

use crate::codex_home;

pub fn detect(ctx: &DetectContext) -> Detection {
    let dir = codex_home(&ctx.host.home, &ctx.host.env);
    Tool {
        provider: "codex",
        binary: "codex",
        home: Some(&dir),
        version,
    }
    .detect(ctx)
}

/// `/^codex-cli (\S+)$/`.
pub fn version(line: &str) -> Option<String> {
    let rest = line.strip_prefix("codex-cli ")?;
    (!rest.is_empty() && !rest.contains(char::is_whitespace)).then(|| rest.to_string())
}
