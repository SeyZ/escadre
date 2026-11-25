//! The messages both ends exchange, and reading and writing them one per line.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{
    AgentSpec, Capabilities, ChangeAction, Detection, Diagnostic, DirEntry, Error, ImportedAgent,
    InspectState, Resource, Result, Starter, VersionOutput,
};

/// A JSON-RPC 2.0 request (has `method`) or response (has `result` or `error`).
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct Message {
    pub jsonrpc: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub params: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<RpcError>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct RpcError {
    pub code: i64,
    pub message: String,
    /// A [`Diagnostic`] when the failure is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

pub(crate) const METHOD_NOT_FOUND: i64 = -32601;
pub(crate) const INVALID_PARAMS: i64 = -32602;
pub(crate) const PROVIDER_ERROR: i64 = -32000;

impl Message {
    pub fn request(id: u64, method: &str, params: Value) -> Message {
        Message {
            jsonrpc: "2.0".into(),
            id: Some(id),
            method: Some(method.into()),
            params: Some(params),
            ..Message::default()
        }
    }

    pub fn response(id: Option<u64>, outcome: std::result::Result<Value, RpcError>) -> Message {
        let (result, error) = match outcome {
            Ok(result) => (Some(result), None),
            Err(error) => (None, Some(error)),
        };
        Message {
            jsonrpc: "2.0".into(),
            id,
            result,
            error,
            ..Message::default()
        }
    }
}

impl RpcError {
    pub fn new(code: i64, message: impl Into<String>) -> RpcError {
        RpcError {
            code,
            message: message.into(),
            data: None,
        }
    }
}

/// A provider error on the wire: a diagnostic travels in `data`.
impl From<Error> for RpcError {
    fn from(error: Error) -> RpcError {
        match error {
            Error::Diagnostic(d) => RpcError {
                code: PROVIDER_ERROR,
                message: d.message.clone(),
                data: serde_json::to_value(&*d).ok(),
            },
            Error::Message(message) => RpcError::new(PROVIDER_ERROR, message),
        }
    }
}

impl From<RpcError> for Error {
    fn from(error: RpcError) -> Error {
        match error
            .data
            .and_then(|data| serde_json::from_value::<Diagnostic>(data).ok())
        {
            Some(d) => Error::from(d),
            None => Error::Message(error.message),
        }
    }
}

/// Writes `message` as one line and flushes.
pub(crate) fn send(output: &mut dyn Write, message: &Message) -> Result<()> {
    let mut line = serde_json::to_string(message).map_err(|e| Error::Message(e.to_string()))?;
    line.push('\n');
    output.write_all(line.as_bytes())?;
    output.flush()?;
    Ok(())
}

/// The next message, skipping blank lines. `Ok(None)` at end of input. A line that isn't a
/// message is an error naming its position only: serde's text can quote what the line holds.
pub(crate) fn receive(input: &mut dyn BufRead) -> Result<Option<Message>> {
    loop {
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            return Ok(None);
        }
        if line.trim().is_empty() {
            continue;
        }
        return serde_json::from_str(&line).map(Some).map_err(|e| {
            Error::Message(format!(
                "invalid message at line {} column {}",
                e.line(),
                e.column()
            ))
        });
    }
}

pub(crate) type Env = BTreeMap<String, String>;

/// M8: `systemRoot` is omitted when it's `/`, so plugins see M7's requests, and a request without
/// one means `/`.
fn default_root() -> String {
    "/".into()
}

fn is_default_root(root: &str) -> bool {
    root == "/"
}

#[derive(Serialize, Deserialize)]
pub(crate) struct InitializeParams {
    pub protocol: u64,
}

/// M4 adds what the provider declares; each part is omitted when it's the default.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InitializeResult {
    pub name: String,
    pub protocol: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Capabilities>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_presence: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct AgentParams {
    pub agent: AgentSpec,
}

/// `render` carries the host since M3. A request without one renders for an empty home and environment.
#[derive(Serialize, Deserialize)]
pub(crate) struct RenderParams {
    pub agent: AgentSpec,
    #[serde(default)]
    pub home: String,
    #[serde(default)]
    pub env: Env,
}

/// `envPresent` (M4) is omitted when empty, so M3-era plugins see the same requests. M8 adds
/// `systemRoot` and `state`, each omitted when it's the default.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct InspectParams {
    pub agent: AgentSpec,
    pub home: String,
    pub env: Env,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_present: Vec<String>,
    #[serde(default = "default_root", skip_serializing_if = "is_default_root")]
    pub system_root: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<InspectState>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct IdParams {
    pub id: String,
    pub home: String,
    pub env: Env,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_present: Vec<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct WriteParams {
    pub resource: Resource,
    pub home: String,
    pub env: Env,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_present: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct DiagnosticsResult {
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ResourcesResult {
    pub resources: Vec<Resource>,
}

/// `{ "content": string | null }`.
#[derive(Serialize, Deserialize)]
pub(crate) struct ContentResult {
    pub content: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct PathParams {
    pub path: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct FsWriteParams {
    pub path: String,
    pub content: String,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FsRemoveParams {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prune_up_to: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct NamesResult {
    pub names: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct AgentNameParams {
    pub agent: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct NameResult {
    pub name: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct HintParams {
    pub agent: String,
    pub action: ChangeAction,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct HintResult {
    pub hint: Option<String>,
}

/// `applyNote` (M6): `{ "note": string | null }`. Its params are `gatewayHint`'s.
#[derive(Serialize, Deserialize)]
pub(crate) struct NoteResult {
    pub note: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct UnmanagedFixParams {
    pub agent: AgentSpec,
    pub resource: Resource,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct FixResult {
    pub fix: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct ExistsResult {
    pub exists: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct EntriesResult {
    pub entries: Option<Vec<String>>,
}

/// `detect` (M7) carries the host like `inspect`, its system root since M8; `envPresent` is
/// omitted when empty.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostParams {
    pub home: String,
    pub env: Env,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_present: Vec<String>,
    #[serde(default = "default_root", skip_serializing_if = "is_default_root")]
    pub system_root: String,
}

/// `list` (M7): the host, its system root since M8, and the absolute directories of `--path`.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListParams {
    pub home: String,
    pub env: Env,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub env_present: Vec<String>,
    #[serde(default = "default_root", skip_serializing_if = "is_default_root")]
    pub system_root: String,
    pub paths: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct DetectionResult {
    pub detection: Detection,
}

/// `starter` (M7): `{ "starter": Starter | null }`.
#[derive(Serialize, Deserialize)]
pub(crate) struct StarterResult {
    pub starter: Option<Starter>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct AgentsResult {
    pub agents: Vec<ImportedAgent>,
}

/// `normalize` (M7): params `{ "id", "text" }`, result `{ "text" }`.
#[derive(Serialize, Deserialize)]
pub(crate) struct NormalizeParams {
    pub id: String,
    pub text: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct TextResult {
    pub text: String,
}

/// `probe/which` (M7): `{ "name" }` to `{ "path": string | null }`.
#[derive(Serialize, Deserialize)]
pub(crate) struct NameParams {
    pub name: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WhichResult {
    pub path: Option<String>,
}

/// `probe/version` (M7): `{ "line": string }`, `{ "exited": number }` or `{ "timedOut": true }`.
#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct VersionResult {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exited: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timed_out: Option<bool>,
}

impl From<VersionOutput> for VersionResult {
    fn from(output: VersionOutput) -> VersionResult {
        match output {
            VersionOutput::Line(line) => VersionResult {
                line: Some(line),
                ..VersionResult::default()
            },
            VersionOutput::Exited(code) => VersionResult {
                exited: Some(code),
                ..VersionResult::default()
            },
            VersionOutput::TimedOut => VersionResult {
                timed_out: Some(true),
                ..VersionResult::default()
            },
        }
    }
}

impl VersionResult {
    /// The output this result describes; one that describes none is an error.
    pub fn output(self) -> Result<VersionOutput> {
        match self {
            VersionResult {
                line: Some(line), ..
            } => Ok(VersionOutput::Line(line)),
            VersionResult {
                exited: Some(code), ..
            } => Ok(VersionOutput::Exited(code)),
            VersionResult {
                timed_out: Some(true),
                ..
            } => Ok(VersionOutput::TimedOut),
            _ => Err(Error::Message(
                "escadre sent an empty probe/version result".into(),
            )),
        }
    }
}

/// `fs/entries` (M7): `{ "entries": [DirEntry] | null }`.
#[derive(Serialize, Deserialize)]
pub(crate) struct DirEntriesResult {
    pub entries: Option<Vec<DirEntry>>,
}
