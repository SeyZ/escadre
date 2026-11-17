//! Where an agent's Hermes profile lives (M5 spec §3): `R/profiles/<agent>`, with Hermes's root
//! `R` from `HERMES_HOME` or `~/.hermes` (`hermes_cli/profiles.py` L292-300 in Hermes `v0.23.1`).

use std::collections::BTreeMap;

use escadre_provider::Diagnostic;

pub const HERMES_HOME: &str = "HERMES_HOME";

/// The profile Hermes keeps for itself (`hermes/reserved-name`).
pub const RESERVED: &str = "default";

/// Hermes's root and one agent's profile in it, both absolute.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// `R`: `HERMES_HOME`, or `<home>/.hermes`.
    pub root: String,
    /// `P`: `R/profiles/<agent>`.
    pub dir: String,
}

/// `agent`'s profile on the host whose home is `home`: `R/profiles/<agent>` under [`root`]'s `R`,
/// whose diagnostic it gives with the agent and its path when `R` can't be used.
pub fn profile(
    agent: &str,
    home: &str,
    env: &BTreeMap<String, String>,
) -> Result<Profile, Box<Diagnostic>> {
    let root = root(home, env).map_err(|d| {
        Box::new(
            (*d).with_agent(agent)
                .with_path(vec!["agents".into(), agent.into()]),
        )
    })?;
    let dir = format!("{}/profiles/{agent}", root.trim_end_matches('/'));
    Ok(Profile { root, dir })
}

/// Hermes's root `R` on the host whose home is `home`: `HERMES_HOME`, or `<home>/.hermes`.
/// `HERMES_HOME` is trimmed, blank counts as unset, and a leading `~` expands against `home`. The
/// root is then read without its `.` segments and repeated or trailing `/`, which name the same
/// directory. Fails with `hermes/relative-home` when the root isn't absolute, and
/// `hermes/home-is-profile` when `HERMES_HOME` ends in `/profiles/<name>`: Hermes anchors profiles
/// to its root, not to the current `HERMES_HOME`. A `..` segment stays as written: only the file
/// system can resolve it. The diagnostic names no agent and no path.
pub fn root(home: &str, env: &BTreeMap<String, String>) -> Result<String, Box<Diagnostic>> {
    let home = home.trim_end_matches('/');
    let set = env
        .get(HERMES_HOME)
        .map(|v| v.trim())
        .filter(|v| !v.is_empty());
    let (root, from) = match set {
        Some(value) => (expand(value, home), HERMES_HOME),
        None => (format!("{home}/.hermes"), "HOME"),
    };
    if !root.starts_with('/') {
        return Err(Box::new(
            Diagnostic::error(
                "hermes/relative-home",
                format!("{from} on this host isn't an absolute path"),
            )
            .with_fix("set it to an absolute path"),
        ));
    }
    let root = normal(&root);
    if let (Some(_), Some(parent)) = (set, profiles_root(&root)) {
        return Err(Box::new(
            Diagnostic::error(
                "hermes/home-is-profile",
                format!(
                    "HERMES_HOME on this host points at a profile ({})",
                    tilde(&root, home)
                ),
            )
            .with_fix(format!(
                "point it at Hermes's root ({}), or unset it",
                tilde(parent, home)
            )),
        ));
    }
    Ok(root)
}

/// Whether `dir` is a profile `profile` returns for an agent `check` accepts: `R/profiles/<agent>`
/// with `<agent>` an Escadre name other than `default`, and `R` a root `profile` can return.
pub fn is_profile(dir: &str) -> bool {
    let Some((rest, agent)) = dir.rsplit_once('/') else {
        return false;
    };
    let Some(root) = rest.strip_suffix("/profiles") else {
        return false;
    };
    is_name(agent) && agent != RESERVED && is_root(root)
}

/// A root `profile` can return, written as it precedes `/profiles/`: empty for `/`, otherwise
/// absolute with no trailing `/`, and not `<x>/profiles/<name>` unless `<name>` is a home's
/// `.hermes`. Like `profile`'s own check, this reads the text only, so it's no boundary between
/// profiles: a root with a `..` segment, or one nested deeper in a profile, still passes.
fn is_root(root: &str) -> bool {
    root.is_empty()
        || (root.starts_with('/')
            && !root.ends_with('/')
            && (profiles_root(root).is_none() || root.ends_with("/.hermes")))
}

/// `^[a-z][a-z0-9-]{0,62}$`: agent and channel names in `escadre.yaml`.
pub fn is_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// Absolute `path` without its `.` segments and repeated or trailing `/`. `..` stays.
fn normal(path: &str) -> String {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !matches!(*segment, "" | "."))
        .collect();
    format!("/{}", segments.join("/"))
}

/// The root above `path` when `path` is `<root>/profiles/<name>`.
fn profiles_root(path: &str) -> Option<&str> {
    let (rest, name) = path.rsplit_once('/')?;
    let (root, dir) = rest.rsplit_once('/')?;
    (dir == "profiles" && !name.is_empty()).then_some(if root.is_empty() { "/" } else { root })
}

/// `value` with a leading `~/` (or a bare `~`) expanded against `home`.
fn expand(value: &str, home: &str) -> String {
    match value.strip_prefix('~') {
        Some("") => home.to_string(),
        Some(rest) if rest.starts_with('/') => format!("{home}{rest}"),
        _ => value.to_string(),
    }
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
