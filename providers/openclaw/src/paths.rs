//! Where OpenClaw keeps its config (M4 spec §7.1, `src/config/paths.ts` L35, L39, L161, L212,
//! L239-243 in OpenClaw `v2026.11.2`).

use std::collections::BTreeMap;

use escadre_provider::Diagnostic;

pub const CONFIG_PATH: &str = "OPENCLAW_CONFIG_PATH";
pub const STATE_DIR: &str = "OPENCLAW_STATE_DIR";
pub const PROFILE: &str = "OPENCLAW_PROFILE";

/// The value of `key`, trimmed; empty counts as unset.
pub fn var<'a>(env: &'a BTreeMap<String, String>, key: &str) -> Option<&'a str> {
    env.get(key).map(|v| v.trim()).filter(|v| !v.is_empty())
}

/// `value` with a leading `~/` (or a bare `~`) expanded against `home`.
fn expand(value: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match value.strip_prefix('~') {
        Some("") => home.to_string(),
        Some(rest) if rest.starts_with('/') => format!("{home}{rest}"),
        _ => value.to_string(),
    }
}

/// The config file `C`: `OPENCLAW_CONFIG_PATH` if set; else `openclaw.json` in
/// `OPENCLAW_STATE_DIR`, `<home>/.openclaw-<OPENCLAW_PROFILE>` or `<home>/.openclaw`.
/// `Err` names the variable whose path isn't absolute.
pub fn config_file(home: &str, env: &BTreeMap<String, String>) -> Result<String, &'static str> {
    let absolute = |path: String, from: &'static str| {
        if path.starts_with('/') {
            Ok(path)
        } else {
            Err(from)
        }
    };
    if let Some(path) = var(env, CONFIG_PATH) {
        return absolute(expand(path, home), CONFIG_PATH);
    }
    let home = home.trim_end_matches('/');
    let (dir, from) = match (var(env, STATE_DIR), var(env, PROFILE)) {
        (Some(dir), _) => (expand(dir, home), STATE_DIR),
        (None, Some(profile)) => (format!("{home}/.openclaw-{profile}"), "HOME"),
        (None, None) => (format!("{home}/.openclaw"), "HOME"),
    };
    absolute(format!("{}/openclaw.json", dir.trim_end_matches('/')), from)
}

/// `openclaw/relative-home` for the variable `config_file` refuses (M4 spec §7.1, §7.7).
pub fn relative_home(variable: &str) -> Diagnostic {
    Diagnostic::error(
        "openclaw/relative-home",
        format!("{variable} on this host isn't an absolute path"),
    )
    .with_fix("set it to an absolute path")
}

/// `path` with a leading `home` written as `~`, as labels and messages show it.
pub fn tilde(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some("") if !home.is_empty() => "~".into(),
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}
