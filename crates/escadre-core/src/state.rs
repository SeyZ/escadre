use std::path::{Path, PathBuf};

use escadre_provider::{Diagnostic, Error, Result};
use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub version: u32,
    pub agents: IndexMap<String, AgentState>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentState {
    pub provider: String,
    /// The target the agent was applied to; unset for this machine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub rights: RightsState,
    /// Located resource ids (see `located_id`) → label and hash, in the order they were recorded.
    pub resources: IndexMap<String, ResourceState>,
}

/// Rights in their canonical string form.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RightsState {
    pub allow: Vec<String>,
    pub ask: Vec<String>,
    pub deny: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceState {
    pub label: String,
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
    pub hash: String,
}

impl State {
    pub fn empty() -> State {
        State {
            version: 1,
            agents: IndexMap::new(),
        }
    }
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
    let path = state_path(dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(State::empty()),
        Err(e) => {
            return Err(Error::Message(format!(
                "can't read .escadre/state.json: {e}"
            )));
        }
    };
    let invalid = |e: serde_json::Error| {
        Error::from(Diagnostic::error(
            "state/invalid",
            format!(".escadre/state.json isn't valid: {e}"),
        ))
    };
    let value: serde_json::Value = serde_json::from_str(&text).map_err(invalid)?;
    if value
        .get("version")
        .and_then(serde_json::Value::as_u64)
        .is_some_and(|v| v > 1)
    {
        return Err(Diagnostic::error(
            "state/version",
            ".escadre/state.json was written by a newer version of Escadre",
        )
        .with_fix("upgrade escadre")
        .into());
    }
    serde_json::from_value(value).map_err(invalid)
}

/// Writes `state.json.tmp`, then renames it over `state.json`.
pub fn write_state(dir: &Path, state: &State) -> Result<()> {
    let path = state_path(dir);
    let failed =
        |e: std::io::Error| Error::Message(format!("can't write .escadre/state.json: {e}"));
    std::fs::create_dir_all(dir.join(".escadre")).map_err(failed)?;
    let json =
        serde_json::to_string_pretty(state).map_err(|e| Error::Message(e.to_string()))? + "\n";
    let temp = path.with_extension("json.tmp");
    std::fs::write(&temp, json).map_err(failed)?;
    std::fs::rename(&temp, &path).map_err(failed)
}
