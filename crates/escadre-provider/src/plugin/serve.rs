//! The plugin side: answers Escadre's requests with a [`Provider`].

use std::io::{BufRead, BufReader, Write};
use std::process::ExitCode;
use std::sync::{Mutex, MutexGuard};

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use super::PROTOCOL;
use super::wire::{
    AgentNameParams, AgentParams, ContentResult, DiagnosticsResult, EntriesResult, Env,
    ExistsResult, FixResult, FsRemoveParams, FsWriteParams, HintParams, HintResult, INVALID_PARAMS,
    IdParams, InitializeResult, InspectParams, METHOD_NOT_FOUND, Message, NameResult, NamesResult,
    NoteResult, PathParams, RenderParams, ResourcesResult, RpcError, UnmanagedFixParams,
    WriteParams, receive, send,
};
use crate::{Capabilities, Error, FileSystem, HostInfo, Provider, ProviderContext, Result};

/// Serves `provider` on stdin and stdout until Escadre closes stdin. Call it from `main`.
pub fn serve(provider: impl Provider) -> ExitCode {
    match serve_io(
        &provider,
        BufReader::new(std::io::stdin()),
        std::io::stdout(),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("escadre-provider-{}: {error}", provider.name());
            ExitCode::FAILURE
        }
    }
}

/// [`serve`] on any line-based input and output.
pub fn serve_io(
    provider: &dyn Provider,
    input: impl BufRead + Send,
    output: impl Write + Send,
) -> Result<()> {
    let link = Link {
        inner: Mutex::new(Inner {
            input: Box::new(input),
            output: Box::new(output),
            next_id: 1,
        }),
    };
    loop {
        let Some(message) = receive(&mut *link.lock().input)? else {
            return Ok(());
        };
        let Some(method) = message.method else {
            continue;
        };
        let outcome = dispatch(
            provider,
            &link,
            &method,
            message.params.unwrap_or(Value::Null),
        );
        if message.id.is_some() {
            send(
                &mut *link.lock().output,
                &Message::response(message.id, outcome),
            )?;
        }
    }
}

struct Link<'a> {
    inner: Mutex<Inner<'a>>,
}

struct Inner<'a> {
    input: Box<dyn BufRead + Send + 'a>,
    output: Box<dyn Write + Send + 'a>,
    next_id: u64,
}

impl<'a> Link<'a> {
    fn lock(&self) -> MutexGuard<'_, Inner<'a>> {
        // Nothing panics while holding the lock.
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn parse<T: DeserializeOwned>(params: Value) -> std::result::Result<T, RpcError> {
    serde_json::from_value(params).map_err(|e| RpcError::new(INVALID_PARAMS, e.to_string()))
}

fn to_value(value: impl Serialize) -> std::result::Result<Value, RpcError> {
    serde_json::to_value(value).map_err(|e| RpcError::from(Error::Message(e.to_string())))
}

fn dispatch(
    provider: &dyn Provider,
    link: &Link,
    method: &str,
    params: Value,
) -> std::result::Result<Value, RpcError> {
    let fs = RemoteFs { link };
    let ctx = |home: String, env, env_present: Vec<String>| ProviderContext {
        fs: &fs,
        home,
        env,
        env_present: env_present.into_iter().collect(),
        http: None,
        account: None,
    };
    match method {
        "initialize" => {
            let capabilities = provider.capabilities();
            to_value(InitializeResult {
                name: provider.name().to_string(),
                protocol: PROTOCOL,
                capabilities: (capabilities != Capabilities::default()).then_some(capabilities),
                env: provider.env(),
                env_presence: provider.env_presence(),
            })
        }
        "check" => {
            let p: AgentParams = parse(params)?;
            to_value(DiagnosticsResult {
                diagnostics: provider.check(&p.agent),
            })
        }
        "render" => {
            let p: RenderParams = parse(params)?;
            let host = HostInfo {
                home: p.home,
                env: p.env,
            };
            to_value(ResourcesResult {
                resources: provider.render(&p.agent, &host)?,
            })
        }
        "inspect" => {
            let p: InspectParams = parse(params)?;
            to_value(DiagnosticsResult {
                diagnostics: provider.inspect(&p.agent, &ctx(p.home, p.env, p.env_present))?,
            })
        }
        "read" => {
            let p: IdParams = parse(params)?;
            to_value(ContentResult {
                content: provider.read(&p.id, &ctx(p.home, p.env, p.env_present))?,
            })
        }
        "write" => {
            let p: WriteParams = parse(params)?;
            provider.write(&p.resource, &ctx(p.home, p.env, p.env_present))?;
            Ok(json!({}))
        }
        "remove" => {
            let p: IdParams = parse(params)?;
            provider.remove(&p.id, &ctx(p.home, p.env, p.env_present))?;
            Ok(json!({}))
        }
        "materializes" => {
            let p: AgentParams = parse(params)?;
            to_value(NamesResult {
                names: provider.materializes(&p.agent),
            })
        }
        "gatewayName" => {
            let p: AgentNameParams = parse(params)?;
            to_value(NameResult {
                name: provider.gateway_name(&p.agent)?,
            })
        }
        "gatewayHint" => {
            let p: HintParams = parse(params)?;
            to_value(HintResult {
                hint: provider.gateway_hint(&p.agent, p.action)?,
            })
        }
        "unmanagedFix" => {
            let p: UnmanagedFixParams = parse(params)?;
            to_value(FixResult {
                fix: provider.unmanaged_fix(&p.agent, &p.resource)?,
            })
        }
        "applyNote" => {
            let p: HintParams = parse(params)?;
            to_value(NoteResult {
                note: provider.apply_note(
                    &p.agent,
                    p.action,
                    &ctx(String::new(), Env::new(), Vec::new()),
                )?,
            })
        }
        "takeWarnings" => to_value(DiagnosticsResult {
            diagnostics: provider.take_warnings(),
        }),
        other => Err(RpcError::new(
            METHOD_NOT_FOUND,
            format!("unknown method \"{other}\""),
        )),
    }
}

/// The plugin's file system: every call is an `fs/*` request answered by Escadre.
struct RemoteFs<'l, 'a> {
    link: &'l Link<'a>,
}

impl RemoteFs<'_, '_> {
    fn call(&self, method: &str, params: impl Serialize) -> Result<Value> {
        let params = serde_json::to_value(params).map_err(|e| Error::Message(e.to_string()))?;
        let mut inner = self.link.lock();
        let id = inner.next_id;
        inner.next_id += 1;
        send(&mut *inner.output, &Message::request(id, method, params))?;
        match receive(&mut *inner.input)? {
            None => Err(Error::Message("escadre closed the connection".into())),
            Some(reply) if reply.method.is_none() && reply.id == Some(id) => match reply.error {
                Some(error) => Err(error.into()),
                None => Ok(reply.result.unwrap_or(Value::Null)),
            },
            Some(_) => Err(Error::Message(format!("expected the answer to {method}"))),
        }
    }
}

impl FileSystem for RemoteFs<'_, '_> {
    fn read(&self, path: &str) -> Result<Option<String>> {
        let result: ContentResult =
            serde_json::from_value(self.call("fs/read", PathParams { path: path.into() })?)
                .map_err(|e| Error::Message(e.to_string()))?;
        Ok(result.content)
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.call(
            "fs/write",
            FsWriteParams {
                path: path.into(),
                content: content.into(),
            },
        )
        .map(drop)
    }

    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.call(
            "fs/remove",
            FsRemoveParams {
                path: path.into(),
                prune_up_to: prune_up_to.map(String::from),
            },
        )
        .map(drop)
    }

    fn write_private(&self, path: &str, content: &str) -> Result<()> {
        self.call(
            "fs/writePrivate",
            FsWriteParams {
                path: path.into(),
                content: content.into(),
            },
        )
        .map(drop)
    }

    fn exists(&self, path: &str) -> Result<bool> {
        let result: ExistsResult =
            serde_json::from_value(self.call("fs/exists", PathParams { path: path.into() })?)
                .map_err(|e| Error::Message(e.to_string()))?;
        Ok(result.exists)
    }

    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        let result: EntriesResult =
            serde_json::from_value(self.call("fs/listDir", PathParams { path: path.into() })?)
                .map_err(|e| Error::Message(e.to_string()))?;
        Ok(result.entries)
    }
}
