//! Whether `claude` is installed (M7 spec §5): the binary on `PATH`, its version from
//! `2.1.322 (Claude Code)` (`claude-code-verified.md` §10).

use std::collections::BTreeMap;

use escadre_provider::kit::detect::Tool;
use escadre_provider::{DetectContext, Detection};

pub fn detect(ctx: &DetectContext) -> Detection {
    let dir = config_dir(&ctx.host.home, &ctx.host.env);
    Tool {
        provider: "claude-code",
        binary: "claude",
        home: Some(&dir),
        version,
    }
    .detect(ctx)
}

/// `$CLAUDE_CONFIG_DIR` when it's set and not empty, else `<home>/.claude`.
pub(crate) fn config_dir(home: &str, env: &BTreeMap<String, String>) -> String {
    match env.get("CLAUDE_CONFIG_DIR").filter(|d| !d.is_empty()) {
        Some(dir) => dir.trim_end_matches('/').to_string(),
        None => format!("{}/.claude", home.trim_end_matches('/')),
    }
}

/// `/^(\d+\.\d+\.\d+)\b/`.
pub fn version(line: &str) -> Option<String> {
    let mut end = 0;
    for part in 0..3 {
        let digits = line[end..].bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return None;
        }
        end += digits;
        if part < 2 {
            if !line[end..].starts_with('.') {
                return None;
            }
            end += 1;
        }
    }
    let boundary = line[end..]
        .chars()
        .next()
        .is_none_or(|c| !(c.is_alphanumeric() || c == '_'));
    boundary.then(|| line[..end].to_string())
}
