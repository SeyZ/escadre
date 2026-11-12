//! The Escadre side: a [`Provider`] backed by a plugin process.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::PROTOCOL;
use super::wire::{
    AgentParams, ContentResult, DiagnosticsResult, FsRemoveParams, FsWriteParams, INVALID_PARAMS,
    IdParams, InitializeParams, InitializeResult, InspectParams, METHOD_NOT_FOUND, Message,
    PathParams, RenderParams, ResourcesResult, RpcError, WriteParams, receive, send,
};
use crate::{
    AgentSpec, Diagnostic, Error, FileSystem, HostInfo, Provider, ProviderContext, Resource, Result,
};

/// A community provider running as `escadre-provider-<name>`, started once and stopped on drop.
pub struct ExternalProvider {
    name: String,
    /// `escadre-provider-<name>`, used in messages.
    label: String,
    connection: Mutex<Connection>,
    child: Option<Child>,
}

struct Connection {
    input: Box<dyn BufRead + Send>,
    output: Box<dyn Write + Send>,
    next_id: u64,
}

impl ExternalProvider {
    /// Starts `program` (stderr passes through) and sends `initialize`.
    pub fn spawn(name: &str, program: &Path) -> Result<ExternalProvider> {
        let mut child = Command::new(program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .map_err(|e| Error::Message(format!("can't start {}: {e}", program.display())))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(Error::Message(format!(
                "can't talk to {}",
                program.display()
            )));
        };
        match ExternalProvider::connect(name, Box::new(BufReader::new(stdout)), Box::new(stdin)) {
            Ok(mut provider) => {
                provider.child = Some(child);
                Ok(provider)
            }
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                Err(error)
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
        Ok(provider)
    }

    /// Sends one request and answers the plugin's `fs/*` requests through `fs` until the response arrives.
    fn call<R: DeserializeOwned>(
        &self,
        method: &str,
        params: impl Serialize,
        fs: Option<&dyn FileSystem>,
    ) -> Result<R> {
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
                let reply = answer_fs(&request, message.params.take().unwrap_or(Value::Null), fs);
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
                return Err(error.into());
            }
            return serde_json::from_value(message.result.unwrap_or(Value::Null))
                .map_err(|e| broken(format!("sent an invalid {method} result: {e}")));
        }
    }

    fn context(ctx: &ProviderContext) -> (String, super::wire::Env) {
        (ctx.home.clone(), ctx.env.clone())
    }
}

fn answer_fs(
    method: &str,
    params: Value,
    fs: Option<&dyn FileSystem>,
) -> std::result::Result<Value, RpcError> {
    let Some(fs) = fs else {
        return Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("{method} isn't available during check or render"),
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
        let (home, env) = Self::context(ctx);
        self.call::<DiagnosticsResult>(
            "inspect",
            InspectParams {
                agent: agent.clone(),
                home,
                env,
            },
            Some(ctx.fs),
        )
        .map(|r| r.diagnostics)
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        let (home, env) = Self::context(ctx);
        self.call::<ContentResult>(
            "read",
            IdParams {
                id: id.into(),
                home,
                env,
            },
            Some(ctx.fs),
        )
        .map(|r| r.content)
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        let (home, env) = Self::context(ctx);
        self.call::<Value>(
            "write",
            WriteParams {
                resource: resource.clone(),
                home,
                env,
            },
            Some(ctx.fs),
        )
        .map(drop)
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        let (home, env) = Self::context(ctx);
        self.call::<Value>(
            "remove",
            IdParams {
                id: id.into(),
                home,
                env,
            },
            Some(ctx.fs),
        )
        .map(drop)
    }
}

impl Drop for ExternalProvider {
    /// Closes the plugin's stdin, gives it two seconds to exit, then kills it.
    fn drop(&mut self) {
        if let Ok(connection) = self.connection.get_mut() {
            connection.output = Box::new(std::io::sink());
        }
        let Some(child) = &mut self.child else { return };
        for _ in 0..200 {
            if let Ok(Some(_)) = child.try_wait() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}
