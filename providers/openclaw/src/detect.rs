//! Whether `openclaw` is installed (M7 spec §5): the binary on `PATH`; its `--version` format
//! isn't verified (`openclaw-verified.md` §12), so the version is the line's first dotted number.

use escadre_provider::kit::detect::{Tool, dotted_version};
use escadre_provider::{DetectContext, Detection};

use crate::paths::{config_file, relative_home};

pub fn detect(ctx: &DetectContext) -> Detection {
    // A config path that isn't absolute (`Err`, naming its variable) is never looked at: it would
    // resolve against the current directory.
    let config = config_file(&ctx.host.home, &ctx.host.env);
    let tool = Tool {
        provider: "openclaw",
        binary: "openclaw",
        home: config.as_deref().ok(),
        version: dotted_version,
    };
    match config {
        Ok(_) => tool.detect(ctx),
        Err(variable) => tool.detect_with_relative_home(ctx, relative_home(variable)),
    }
}
