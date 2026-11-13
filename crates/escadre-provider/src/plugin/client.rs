//! The Escadre side: a [`Provider`] backed by a plugin process.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::PROTOCOL;
use super::wire::{
    AgentNameParams, AgentParams, ContentResult, DiagnosticsResult, FixResult, FsRemoveParams,
    FsWriteParams, HintParams, HintResult, INVALID_PARAMS, IdParams, InitializeParams,
    InitializeResult, InspectParams, METHOD_NOT_FOUND, Message, NameResult, NamesResult,
    NoteResult, PathParams, RenderParams, ResourcesResult, RpcError, UnmanagedFixParams,
    WriteParams, receive, send,
};
use crate::{
    AgentSpec, Capabilities, ChangeAction, Diagnostic, Error, FileSystem, HostInfo, Provider,
    ProviderContext, Resource, Result, Severity,
};

/// Where a plugin's stderr goes, one line at a time, without its newline. Escadre masks each
/// line before showing it.
pub type StderrSink = Arc<dyn Fn(&str) + Send + Sync>;

/// A community provider running as `escadre-provider-<name>`, started once and stopped on drop.
pub struct ExternalProvider {
    name: String,
    /// `escadre-provider-<name>`, used in messages.
    label: String,
    connection: Mutex<Connection>,
    child: Option<Child>,
    /// Reads the plugin's stderr until it exits.
    stderr: Option<JoinHandle<()>>,
    /// Signals when the stderr reader finishes.
    stderr_done: Option<Mutex<Receiver<()>>>,
    capabilities: Capabilities,
    env: Vec<String>,
    env_presence: Vec<String>,
    /// Errors from `materializes` that will fail the next `render` of that agent.
    materialization_failures: Mutex<HashMap<String, Error>>,
}

struct Connection {
    input: Box<dyn BufRead + Send>,
    output: Box<dyn Write + Send>,
    next_id: u64,
}

/// Why [`ExternalProvider::spawn`] gave no provider, by where it failed.
#[derive(Clone, Debug, PartialEq)]
pub enum SpawnError {
    /// The program never ran: Escadre's own words about it, holding nothing the plugin said.
    Start(Error),
    /// It ran, then failed the `initialize` handshake: what it said, or Escadre's words about
    /// what it sent.
    Handshake(Error),
}

impl From<SpawnError> for Error {
    fn from(error: SpawnError) -> Error {
        match error {
            SpawnError::Start(error) | SpawnError::Handshake(error) => error,
        }
    }
}

impl ExternalProvider {
    /// Starts `program`, sends `initialize`, and hands each line the plugin writes on stderr to
    /// `stderr`.
    pub fn spawn(
        name: &str,
        program: &Path,
        path: Option<&std::ffi::OsStr>,
        stderr: StderrSink,
    ) -> std::result::Result<ExternalProvider, SpawnError> {
        // The plugin process must NOT inherit Escadre's environment; it receives only PATH and
        // the declared variables through the protocol's env field.
        let mut cmd = Command::new(program);
        cmd.env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if let Some(path) = path {
            cmd.env("PATH", path);
        }
        let mut child = cmd.spawn().map_err(|e| {
            SpawnError::Start(Error::Message(format!(
                "can't start {}: {e}",
                program.display()
            )))
        })?;
        let (Some(stdin), Some(stdout), Some(errors)) =
            (child.stdin.take(), child.stdout.take(), child.stderr.take())
        else {
            return Err(SpawnError::Start(Error::Message(format!(
                "can't talk to {}",
                program.display()
            ))));
        };
        let (done_tx, done_rx) = channel();
        let reader = std::thread::spawn(move || forward_lines(errors, &*stderr, done_tx));
        match ExternalProvider::connect(name, Box::new(BufReader::new(stdout)), Box::new(stdin)) {
            Ok(mut provider) => {
                provider.child = Some(child);
                provider.stderr = Some(reader);
                provider.stderr_done = Some(Mutex::new(done_rx));
                Ok(provider)
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                wait_for_stderr(reader, done_rx);
                Err(SpawnError::Handshake(error))
            }
        }
    }

    /// Talks to a plugin over `input` and `output`, starting with `initialize`.
    pub fn connect(
        name: &str,
        input: Box<dyn BufRead + Send>,
        output: Box<dyn Write + Send>,
    ) -> Result<ExternalProvider> {
        let provider = ExternalProvider {
            name: name.to_string(),
            label: format!("escadre-provider-{name}"),
            connection: Mutex::new(Connection {
                input,
                output,
                next_id: 1,
            }),
            child: None,
            stderr: None,
            stderr_done: None,
            capabilities: Capabilities::default(),
            env: Vec::new(),
            env_presence: Vec::new(),
            materialization_failures: Mutex::new(HashMap::new()),
        };
        let hello: InitializeResult =
            provider.call("initialize", InitializeParams { protocol: PROTOCOL }, None)?;
        let mismatch = |message: String| {
            Err(Diagnostic::error("provider/protocol", message)
                .with_fix("upgrade escadre or the provider")
                .into())
        };
        if hello.protocol != PROTOCOL {
            return mismatch(format!(
                "{} speaks protocol {}, this escadre supports {PROTOCOL}",
                provider.label, hello.protocol
            ));
        }
        if hello.name != name {
            return mismatch(format!(
                "{} calls itself \"{}\"",
                provider.label, hello.name
            ));
        }
        let mut provider = provider;
        provider.capabilities = hello.capabilities.unwrap_or_default();
        provider.env = hello.env;
        provider.env_presence = hello.env_presence;
        Ok(provider)
    }

    /// Sends one request and answers the plugin's `fs/*` requests through `fs` until the response arrives.
    fn call<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
        fs: Option<&dyn FileSystem>,
    ) -> Result<R> {
        let result = self.exchange(method, params, fs)?.map_err(Error::from)?;
        self.decode(method, result)
    }

    /// A method added after protocol 1 was fixed: a plugin that doesn't know it answers
    /// "method not found", and the trait's default applies (`None`).
    fn call_new<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<Option<R>> {
        match self.exchange(method, params, None)? {
            Err(error) if error.code == METHOD_NOT_FOUND => Ok(None),
            outcome => {
                let result = outcome.map_err(Error::from)?;
                self.decode(method, result).map(Some)
            }
        }
    }

    /// `call_new` for the optional methods whose answer decorates output (`gatewayName`,
    /// `gatewayHint`, `unmanagedFix`, `applyNote`, `takeWarnings`): any failure but "method not
    /// found" is a `provider/failed` error, which stops the plan. After a change that's done it
    /// can only warn: `take_warnings` makes it a warning itself, and `apply_note` returns the
    /// error for the core to report as one. The diagnostic names the plugin and the method and
    /// never echoes what the plugin sent.
    fn optional<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
    ) -> Result<Option<R>> {
        self.call_new(method, params).map_err(|_| {
            Diagnostic::error(
                "provider/failed",
                format!("{} failed on {method}", self.label),
            )
            .with_fix("update the provider or report the problem to its author")
            .into()
        })
    }

    fn decode<R: DeserializeOwned>(&self, method: &str, value: Value) -> Result<R> {
        serde_json::from_value(value).map_err(|e| {
            Error::Message(format!(
                "{} sent an invalid {method} result: {e}",
                self.label
            ))
        })
    }

    /// The plugin's answer to one request: its result, or its JSON-RPC error.
    fn exchange(
        &self,
        method: &str,
        params: impl Serialize,
        fs: Option<&dyn FileSystem>,
    ) -> Result<std::result::Result<Value, RpcError>> {
        let broken = |what: String| Error::Message(format!("{} {what}", self.label));
        let params = serde_json::to_value(params).map_err(|e| Error::Message(e.to_string()))?;
        let mut connection = self
            .connection
            .lock()
            .map_err(|_| broken("stopped after an earlier failure".into()))?;
        let id = connection.next_id;
        connection.next_id += 1;
        send(
            &mut *connection.output,
            &Message::request(id, method, params),
        )
        .map_err(|e| broken(format!("stopped responding: {e}")))?;
        loop {
            let mut message = receive(&mut *connection.input)
                .map_err(|e| broken(format!("sent an {e}")))?
                .ok_or_else(|| broken(format!("stopped before answering {method}")))?;
            if let Some(request) = message.method.take() {
                let params = message.params.take().unwrap_or(Value::Null);
                let reply = answer_fs(&request, method, params, fs);
                if message.id.is_some() {
                    send(
                        &mut *connection.output,
                        &Message::response(message.id, reply),
                    )?;
                }
                continue;
            }
            if message.id != Some(id) {
                return Err(broken(format!(
                    "answered another request while {method} was pending"
                )));
            }
            if let Some(error) = message.error {
                return Ok(Err(error));
            }
            return Ok(Ok(message.result.unwrap_or(Value::Null)));
        }
    }

    fn context(ctx: &ProviderContext) -> (String, super::wire::Env, Vec<String>) {
        (
            ctx.home.clone(),
            ctx.env.clone(),
            ctx.env_present.iter().cloned().collect(),
        )
    }
}

/// Hands each line of `input` to `sink`, until the plugin closes it. Signals `done` at EOF.
fn forward_lines(
    input: impl Read,
    sink: &(dyn Fn(&str) + Send + Sync),
    done: std::sync::mpsc::Sender<()>,
) {
    let mut input = BufReader::new(input);
    let mut line = Vec::new();
    loop {
        line.clear();
        match input.read_until(b'\n', &mut line) {
            Ok(0) | Err(_) => {
                let _ = done.send(());
                return;
            }
            Ok(_) => {
                let text = String::from_utf8_lossy(&line);
                sink(text.trim_end_matches(['\n', '\r']));
            }
        }
    }
}

/// Waits up to 500 ms for the stderr reader to finish, then detaches it.
fn wait_for_stderr(reader: JoinHandle<()>, done: Receiver<()>) {
    if done.recv_timeout(Duration::from_millis(500)).is_ok() {
        let _ = reader.join();
    }
}

/// Answers the `fs/*` request `method`, which the plugin made while answering `during`. Without
/// `fs`, the request is refused, naming `during`.
fn answer_fs(
    method: &str,
    during: &str,
    params: Value,
    fs: Option<&dyn FileSystem>,
) -> std::result::Result<Value, RpcError> {
    let Some(fs) = fs else {
        return Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("{method} isn't available during {during}"),
        ));
    };
    fn parse<T: DeserializeOwned>(params: Value) -> std::result::Result<T, RpcError> {
        serde_json::from_value(params).map_err(|e| RpcError::new(INVALID_PARAMS, e.to_string()))
    }
    match method {
        "fs/read" => {
            let p: PathParams = parse(params)?;
            Ok(json!(ContentResult {
                content: fs.read(&p.path)?
            }))
        }
        "fs/write" => {
            let p: FsWriteParams = parse(params)?;
            fs.write(&p.path, &p.content)?;
            Ok(json!({}))
        }
        "fs/remove" => {
            let p: FsRemoveParams = parse(params)?;
            fs.remove(&p.path, p.prune_up_to.as_deref())?;
            Ok(json!({}))
        }
        "fs/writePrivate" => {
            let p: FsWriteParams = parse(params)?;
            fs.write_private(&p.path, &p.content)?;
            Ok(json!({}))
        }
        "fs/exists" => {
            let p: PathParams = parse(params)?;
            Ok(json!({ "exists": fs.exists(&p.path)? }))
        }
        "fs/listDir" => {
            let p: PathParams = parse(params)?;
            Ok(json!({ "entries": fs.list_dir(&p.path)? }))
        }
        other => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("unknown method \"{other}\""),
        )),
    }
}

impl Provider for ExternalProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        match self.call::<DiagnosticsResult>(
            "check",
            AgentParams {
                agent: agent.clone(),
            },
            None,
        ) {
            Ok(result) => result.diagnostics,
            Err(error) => vec![
                error
                    .into_diagnostic("provider/failed")
                    .with_agent(&agent.name),
            ],
        }
    }

    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        // Check for a `materializes` failure first.
        if let Some(error) = self
            .materialization_failures
            .lock()
            .unwrap()
            .remove(&agent.name)
        {
            return Err(error);
        }
        self.call::<ResourcesResult>(
            "render",
            RenderParams {
                agent: agent.clone(),
                home: host.home.clone(),
                env: host.env.clone(),
            },
            None,
        )
        .map(|r| r.resources)
    }

    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        let (home, env, env_present) = Self::context(ctx);
        self.call::<DiagnosticsResult>(
            "inspect",
            InspectParams {
                agent: agent.clone(),
                home,
                env,
                env_present,
            },
            Some(ctx.fs),
        )
        .map(|r| r.diagnostics)
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        let (home, env, env_present) = Self::context(ctx);
        self.call::<ContentResult>(
            "read",
            IdParams {
                id: id.into(),
                home,
                env,
                env_present,
            },
            Some(ctx.fs),
        )
        .map(|r| r.content)
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        let (home, env, env_present) = Self::context(ctx);
        self.call::<Value>(
            "write",
            WriteParams {
                resource: resource.clone(),
                home,
                env,
                env_present,
            },
            Some(ctx.fs),
        )
        .map(drop)
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        let (home, env, env_present) = Self::context(ctx);
        self.call::<Value>(
            "remove",
            IdParams {
                id: id.into(),
                home,
                env,
                env_present,
            },
            Some(ctx.fs),
        )
        .map(drop)
    }

    fn env(&self) -> Vec<String> {
        self.env.clone()
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn env_presence(&self) -> Vec<String> {
        self.env_presence.clone()
    }

    /// Only `-32601` (method not found) means the plugin doesn't support `materializes`. Any other
    /// error is remembered and fails the next `render` of this agent.
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        let params = AgentParams {
            agent: agent.clone(),
        };
        match self.call_new::<NamesResult>("materializes", params) {
            Ok(Some(result)) => result.names,
            Ok(None) => Vec::new(),
            Err(error) => {
                self.materialization_failures
                    .lock()
                    .unwrap()
                    .insert(agent.name.clone(), error);
                Vec::new()
            }
        }
    }

    fn gateway_name(&self, agent: &str) -> Result<Option<String>> {
        let params = AgentNameParams {
            agent: agent.into(),
        };
        match self.optional::<NameResult>("gatewayName", params)? {
            Some(result) => Ok(result.name),
            None => Ok(None),
        }
    }

    fn gateway_hint(&self, agent: &str, action: ChangeAction) -> Result<Option<String>> {
        let params = HintParams {
            agent: agent.into(),
            action,
        };
        match self.optional::<HintResult>("gatewayHint", params)? {
            Some(result) => Ok(result.hint),
            None => Ok(None),
        }
    }

    fn unmanaged_fix(&self, agent: &AgentSpec, resource: &Resource) -> Result<Option<String>> {
        let params = UnmanagedFixParams {
            agent: agent.clone(),
            resource: resource.clone(),
        };
        match self.optional::<FixResult>("unmanagedFix", params)? {
            Some(result) => Ok(result.fix),
            None => Ok(None),
        }
    }

    /// A plugin's note never depends on a context: plugins get no account (M6 spec §4.4).
    fn apply_note(
        &self,
        agent: &str,
        action: ChangeAction,
        _ctx: &ProviderContext,
    ) -> Result<Option<String>> {
        let params = HintParams {
            agent: agent.into(),
            action,
        };
        match self.optional::<NoteResult>("applyNote", params)? {
            Some(result) => Ok(result.note),
            None => Ok(None),
        }
    }

    /// The change these warnings follow is done, so each is a warning whatever the plugin says,
    /// and failing to give them is one too.
    fn take_warnings(&self) -> Vec<Diagnostic> {
        let warnings = match self.optional::<DiagnosticsResult>("takeWarnings", json!({})) {
            Ok(Some(result)) => result.diagnostics,
            Ok(None) => Vec::new(),
            Err(error) => vec![error.into_diagnostic("provider/failed")],
        };
        warnings
            .into_iter()
            .map(|warning| Diagnostic {
                severity: Severity::Warning,
                ..warning
            })
            .collect()
    }
}

impl Drop for ExternalProvider {
    /// Closes the plugin's stdin, gives it two seconds to exit, then kills it, and waits until its
    /// stderr is read to the end.
    fn drop(&mut self) {
        if let Ok(connection) = self.connection.get_mut() {
            connection.output = Box::new(std::io::sink());
        }
        if let Some(child) = &mut self.child {
            // A deadline, not a count of sleeps: under load each sleep runs long.
            let deadline = Instant::now() + Duration::from_secs(2);
            let exited = loop {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    break true;
                }
                if Instant::now() >= deadline {
                    break false;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            if !exited {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
        // Wait for stderr with a bound, then detach if still running.
        if let (Some(reader), Some(done)) = (self.stderr.take(), self.stderr_done.take()) {
            wait_for_stderr(
                reader,
                done.into_inner().unwrap_or_else(PoisonError::into_inner),
            );
        }
    }
}
