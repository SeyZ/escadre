use std::path::{Path, PathBuf};

use escadre_provider::kit::import::looks_secret;
use escadre_provider::{Diagnostic, Error, Result};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::team::Audience;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub version: u32,
    pub agents: IndexMap<String, AgentState>,
    /// Bots an apply took off their holder and nobody holds since (M4 spec §6.2), names only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub released: Vec<Released>,
    /// M9: agents `import --yes` brought in with the git backend, waiting for the commit that
    /// adds them to `escadre.yaml` (spec §7.7). Nothing destroys a record here.
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub imported: IndexMap<String, AgentState>,
}

/// A tombstone: who held a bot until an apply released it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Released {
    /// The token's variable name.
    pub bot: String,
    pub channel: String,
    pub agent: String,
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The files its channel resources lived in: their ids without the fragment.
    pub files: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentState {
    pub provider: String,
    /// The target the agent was applied to; unset for this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    /// M11: its workspace on this machine, links resolved, as the last apply found it, for
    /// information only: removals are checked against each file's real folder (DECISIONS 184
    /// (e)). Unset on a host or an account, and in records written before M11.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<String>,
    /// M9: its owner as `escadre.yaml` wrote it when it was applied.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "shown_owner"
    )]
    pub owner: Option<String>,
    /// M9: written only when private.
    #[serde(default, skip_serializing_if = "Audience::is_shared")]
    pub audience: Audience,
    pub rights: RightsState,
    /// The channels it listens to, in config order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listens: Vec<String>,
    /// M9: the digest of each config input (`INPUT_KEYS`) when it was applied, only when the file
    /// uses team features (§7.8).
    #[serde(default, skip_serializing_if = "IndexMap::is_empty")]
    pub inputs: IndexMap<String, String>,
    /// Located resource ids (see `located_id`) → label and hash, in the order they were recorded.
    pub resources: IndexMap<String, ResourceState>,
    /// The previous provider's record during a provider switch, kept until its
    /// `destroy (after create)` has removed its last resource.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retiring: Option<RetiringState>,
}

/// `escadre.yaml` refuses an owner that looks like a secret (DECISIONS 130 (b)), so one in a
/// state file was written by hand: it reads as missing, is never shown, and the next save leaves
/// it out (DECISIONS 133).
fn shown_owner<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> std::result::Result<Option<String>, D::Error> {
    let owner = Option::<String>::deserialize(d)?;
    Ok(owner.filter(|owner| !looks_secret(owner)))
}

/// What a provider switch still has to remove.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetiringState {
    pub provider: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub resources: IndexMap<String, ResourceState>,
}

/// One record of an agent's resources: its own, or the one a switch is retiring.
#[derive(Clone, Copy)]
pub(crate) struct Record<'a> {
    pub provider: &'a str,
    pub target: Option<&'a str>,
    pub resources: &'a IndexMap<String, ResourceState>,
    /// Whether this is the `retiring` record of a pending switch.
    pub retiring: bool,
}

impl AgentState {
    /// The agent's own record, then the one it is retiring, if any.
    pub(crate) fn records(&self) -> impl DoubleEndedIterator<Item = Record<'_>> {
        let own = Record {
            provider: &self.provider,
            target: self.target.as_deref(),
            resources: &self.resources,
            retiring: false,
        };
        let retiring = self.retiring.iter().map(|r| Record {
            provider: &r.provider,
            target: r.target.as_deref(),
            resources: &r.resources,
            retiring: true,
        });
        std::iter::once(own).chain(retiring)
    }

    /// The resources of every record, the agent's own first.
    pub(crate) fn all_resources_mut(
        &mut self,
    ) -> impl Iterator<Item = &mut IndexMap<String, ResourceState>> {
        let retiring = self.retiring.as_mut().map(|r| &mut r.resources);
        std::iter::once(&mut self.resources).chain(retiring)
    }
}

/// Rights in their canonical string form.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsState {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceState {
    pub label: String,
    /// M11: for a file on this machine, the real folder Escadre wrote it to (its parent folder,
    /// links resolved, when it was written); a removal there is refused once that folder resolves
    /// elsewhere (DECISIONS 184). Unset elsewhere, and in records written before it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    /// The host key of a remote resource; unset for this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The user and port the host was reached with when this was recorded (its entry's own, else
    /// the target's), so it's still reached that way once no target lists it. Unset when neither
    /// was set, and in state written before they were recorded.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u16>,
    /// M6: the variable holding the key of the account an API resource lives in. Never its value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    /// The channel a channel resource binds its agent to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// That channel's bot: its token's variable name, never the value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bot: Option<String>,
    /// The materialized variables it holds, by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vars: Vec<String>,
    /// `sha256` of the placeholder render: nothing here derives from a value.
    pub hash: String,
}

impl State {
    /// The accounts API resources live in: provider, key variable and target, each pair once, in
    /// state order (a pending switch's included).
    pub fn accounts(&self) -> Vec<(String, String, Option<String>)> {
        let mut found: Vec<(String, String, Option<String>)> = Vec::new();
        for record in self.agents.values().flat_map(AgentState::records) {
            for key in record.resources.values().filter_map(|r| r.account.as_ref()) {
                if !found
                    .iter()
                    .any(|(p, k, _)| p == record.provider && k == key)
                {
                    found.push((
                        record.provider.to_string(),
                        key.clone(),
                        record.target.map(str::to_string),
                    ));
                }
            }
        }
        found
    }

    pub fn empty() -> State {
        State {
            version: 1,
            agents: IndexMap::new(),
            released: Vec::new(),
            imported: IndexMap::new(),
        }
    }
}

/// The materialized variables `resources` hold, by name, each once, in state order.
pub(crate) fn recorded_vars(resources: &IndexMap<String, ResourceState>) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for name in resources.values().flat_map(|r| &r.vars) {
        if !names.contains(name) {
            names.push(name.clone());
        }
    }
    names
}

/// `sha256-<lowercase hex>`.
pub fn hash_content(content: &str) -> String {
    let digest = Sha256::digest(content.as_bytes());
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("sha256-{hex}")
}

fn state_path(dir: &Path) -> PathBuf {
    dir.join(".escadre").join("state.json")
}

/// `<dir>/.escadre/state.json`; a missing file is the empty state.
pub fn read_state(dir: &Path) -> Result<State> {
    read_state_text(dir).map(|(state, _)| state)
}

/// `read_state`, with the text it parsed (`None` without a state file), read once, so a
/// command that checks later that state hasn't changed compares the very bytes it parsed.
pub fn read_state_text(dir: &Path) -> Result<(State, Option<String>)> {
    let path = state_path(dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((State::empty(), None)),
        Err(e) => {
            return Err(Error::Message(format!(
                "can't read .escadre/state.json: {e}"
            )));
        }
    };
    let state = parse_state(
        text.as_bytes(),
        ".escadre/state.json",
        "restore it from git or a backup",
    )?;
    Ok((state, Some(text)))
}

/// `read_state`, with the file's bytes (none when it's missing).
pub(crate) fn read_state_file(dir: &Path) -> Result<(State, Vec<u8>)> {
    let (state, text) = read_state_text(dir)?;
    Ok((state, text.map(String::into_bytes).unwrap_or_default()))
}

/// `bytes` as `state.json`, with messages naming the state `location` (§4.3): `state/invalid`
/// with `fix` (a resource `user` that isn't a user name included), or `state/version` for a
/// state a newer Escadre wrote.
pub(crate) fn parse_state(bytes: &[u8], location: &str, fix: &str) -> Result<State> {
    let value = state_value(bytes, location, fix)?;
    if let Some(path) = crate::push::bad_user(&value, location) {
        return Err(Diagnostic::error(
            "state/invalid",
            format!("{location}: {path} isn't a user name"),
        )
        .with_fix(fix)
        .into());
    }
    // Parsed again from the bytes, so a shape error has its position too.
    serde_json::from_slice(bytes).map_err(|e| unreadable(e, location, fix))
}

/// `state/invalid` for what `serde_json` found in `location`: a line and a column only, never
/// text from the file (M7 §12).
pub(crate) fn unreadable(e: serde_json::Error, location: &str, fix: &str) -> Error {
    Error::from(
        Diagnostic::error(
            "state/invalid",
            format!(
                "can't read {location}: line {}, column {}",
                e.line(),
                e.column()
            ),
        )
        .with_fix(fix),
    )
}

/// `bytes` as JSON, refused with `parse_state`'s messages when it isn't JSON or a newer Escadre
/// wrote it: what `state push` checks field by field before it reads it as state (§7.10).
pub(crate) fn state_value(bytes: &[u8], location: &str, fix: &str) -> Result<serde_json::Value> {
    let value: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|e| unreadable(e, location, fix))?;
    if value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .is_some_and(|v| v > 1)
    {
        return Err(Diagnostic::error(
            "state/version",
            format!("{location} was written by a newer version of Escadre"),
        )
        .with_fix("upgrade escadre")
        .into());
    }
    Ok(value)
}

/// Writes `state.json.tmp`, then renames it over `state.json`.
pub fn write_state(dir: &Path, state: &State) -> Result<()> {
    write_state_json(dir, &state_json(state)?)
}

/// What `state.json` holds for `state`: pretty JSON and a newline.
pub(crate) fn state_json(state: &State) -> Result<String> {
    Ok(serde_json::to_string_pretty(state).map_err(|e| Error::Message(e.to_string()))? + "\n")
}

/// `write_state` for the text `state_json` made.
pub(crate) fn write_state_json(dir: &Path, json: &str) -> Result<()> {
    let path = state_path(dir);
    let failed =
        |e: std::io::Error| Error::Message(format!("can't write .escadre/state.json: {e}"));
    std::fs::create_dir_all(dir.join(".escadre")).map_err(failed)?;
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, json).map_err(failed)?;
    std::fs::rename(&temp, &path).map_err(failed)
}
