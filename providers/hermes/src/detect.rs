//! Whether Hermes Agent is installed (M7 spec §5): `hermes` on `PATH` and `R/config.yaml`, which
//! Hermes creates on its first run and Escadre never writes (`hermes-verified.md` §1, §11), so
//! another tool named `hermes` doesn't count. Whether `hermes --version` exists isn't verified:
//! the version is the line's first dotted number.

use escadre_provider::kit::detect::{Tool, dotted_version, failed};
use escadre_provider::{DetectContext, Detection, Diagnostic, Error};

use crate::paths::{root, tilde};

pub fn detect(ctx: &DetectContext) -> Detection {
    // A root that isn't absolute, or that is a profile, is never looked at, and nothing runs:
    // `R/config.yaml` can't be checked there.
    let root = match root(&ctx.host.home, &ctx.host.env) {
        Ok(root) => root,
        Err(refused) => return failed(Error::from(*refused)),
    };
    let tool = Tool {
        provider: "hermes",
        binary: "hermes",
        home: Some(&root),
        version: dotted_version,
    };
    let path = match ctx.probe.which("hermes") {
        Ok(Some(path)) => path,
        Ok(None) => return tool.missing(ctx, None),
        Err(error) => return failed(error),
    };
    let config = format!("{}/config.yaml", root.trim_end_matches('/'));
    match ctx.host.fs.exists(&config) {
        // Never run a `hermes` that may be another tool.
        Ok(false) => Detection {
            diagnostics: vec![
                Diagnostic::warning(
                    "hermes/not-set-up",
                    format!(
                        "can't find {}, so Hermes Agent hasn't run here",
                        tilde(&config, &ctx.host.home)
                    ),
                )
                .with_fix(
                    "run hermes once, then rerun, or ignore this if that hermes is another tool",
                ),
            ],
            ..Detection::default()
        },
        Ok(true) => tool.run(ctx, &path),
        Err(error) => failed(error),
    }
}
