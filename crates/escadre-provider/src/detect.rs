//! What a provider finds on a machine before anything is configured (M7 spec §3.1, §3.2): whether
//! its tool is installed, and the starter agent `init` writes for it.

use serde::{Deserialize, Serialize};

use crate::{Diagnostic, ProviderContext, Result};

/// Whether a provider's tool is installed on one placement.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Detection {
    pub installed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// Warnings only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diagnostics: Vec<Diagnostic>,
}

/// The only way a provider can run anything while detecting.
pub trait Probe: Send + Sync {
    /// Absolute path of the executable `name` on the host's PATH, if any.
    /// `name` matches `/^[a-z][a-z0-9-]{0,62}$/`, otherwise Err.
    fn which(&self, name: &str) -> Result<Option<String>>;
    /// Runs `<path> --version` and returns its first non-empty stdout line.
    /// `path` must be one `which` returned during the same `detect`, otherwise Err.
    fn version(&self, path: &str) -> Result<VersionOutput>;
}

/// What `<path> --version` gave.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum VersionOutput {
    /// Exit 0; trimmed, control characters, U+2028 and U+2029 removed, at most 200 characters.
    Line(String),
    /// A non-zero exit, or exit 0 with nothing on stdout (code 0).
    Exited(i32),
    /// Killed after 5 seconds.
    TimedOut,
}

impl VersionOutput {
    /// The line of an exit 0 run, the way §3.1 cleans it: the first line left with something once
    /// its control characters, U+2028 and U+2029 are removed (`init` and `doctor` print it),
    /// trimmed, at most 200 characters. `None` when nothing is left.
    pub fn clean(raw: &str) -> Option<String> {
        let line = raw
            .lines()
            .map(|line| {
                line.chars()
                    .filter(|&c| !c.is_control() && !matches!(c, '\u{2028}' | '\u{2029}'))
                    .collect::<String>()
            })
            .map(|line| line.trim().to_string())
            .find(|line| !line.is_empty())?;
        Some(line.chars().take(200).collect())
    }
}

/// Whether `name` is a name `Probe::which` accepts: `/^[a-z][a-z0-9-]{0,62}$/`.
pub fn is_probe_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= 63
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// What `detect` gets: the placement, read-only (API placements: `account` set, `http` `None`),
/// and the probe.
pub struct DetectContext<'a> {
    pub host: ProviderContext<'a>,
    pub probe: &'a dyn Probe,
}

impl<'a> DetectContext<'a> {
    /// `detect` on `host` with `probe`, and without `host`'s transport: an API placement's
    /// context carries one once its key is known, and detecting never sends a request (§3.1).
    /// Nor a state: only `inspect` gets one (M8 spec §3.2).
    pub fn new(host: ProviderContext<'a>, probe: &'a dyn Probe) -> DetectContext<'a> {
        DetectContext {
            host: ProviderContext {
                http: None,
                state: None,
                ..host
            },
            probe,
        }
    }
}

/// The agent `init` writes for a provider (§6.2). Rights are right strings.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Starter {
    /// Write `workspace: ./agents/<agent>`.
    pub workspace: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allow: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ask: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub deny: Vec<String>,
}
