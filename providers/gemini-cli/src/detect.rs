//! Whether `gemini` is installed (M8 spec §4.9, M7 spec §5): the binary on `PATH`, its version
//! from a line that is exactly `0.67.0` (`gemini-cli-verified.md`, "Version under test"), and
//! `~/.gemini` without the binary. Gemini CLI has no variable that moves its home, so there is no
//! relative-home case (M7 spec "Implementation resolutions").

use escadre_provider::kit::detect::Tool;
use escadre_provider::kit::paths::join;
use escadre_provider::{DetectContext, Detection};

use crate::NAME;

pub fn detect(ctx: &DetectContext) -> Detection {
    let user_dir = join(&ctx.host.home, ".gemini");
    Tool {
        provider: NAME,
        binary: "gemini",
        home: Some(&user_dir),
        version,
    }
    .detect(ctx)
}

/// `/^(\d+\.\d+\.\d+)$/`.
fn version(line: &str) -> Option<String> {
    let parts: Vec<&str> = line.split('.').collect();
    let numbers = parts
        .iter()
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()));
    (parts.len() == 3 && numbers).then(|| line.to_string())
}
