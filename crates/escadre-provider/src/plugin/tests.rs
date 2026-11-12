use std::collections::BTreeMap;
use std::io::{BufReader, Cursor, Read, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};

use super::{ExternalProvider, serve_io};
use crate::testing::MemoryFs;
use crate::{
    AgentSpec, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource, Result, Rights,
};

/// Renders `<workspace>/AGENT.md` (`<home>/AGENT.md` without a workspace) with the role and keeps
/// it in `ctx.fs`. A role of `fail` makes render fail.
struct Echo;

impl Provider for Echo {
    fn name(&self) -> &str {
        "echo"
    }
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        vec![Diagnostic::warning(
            "echo/hello",
            format!("hello {}", agent.name),
        )]
    }
    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        if agent.role == "fail" {
            return Err(Diagnostic::error("echo/broken", "can't render")
                .with_fix("fix it")
                .into());
        }
        let ws = agent.workspace.clone().unwrap_or_else(|| host.home.clone());
        Ok(vec![Resource {
            channel: None,
            id: format!("{ws}/AGENT.md"),
            label: "AGENT.md".into(),
            content: agent.role.clone(),
        }])
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        ctx.fs.read(id)
    }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        ctx.fs.write(&resource.id, &resource.content)
    }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        ctx.fs.remove(id, Some("/w"))
    }
}

fn agent(role: &str) -> AgentSpec {
    AgentSpec {
        name: "a".into(),
        provider: "echo".into(),
        model: None,
        workspace: Some("/w".into()),
        role: role.into(),
        skills: vec![],
        tools: vec![],
        rights: Rights::default(),
        budget: None,
        ..Default::default()
    }
}

fn host() -> HostInfo {
    HostInfo {
        home: "/home/test".into(),
        env: BTreeMap::new(),
    }
}

fn ctx(fs: &MemoryFs) -> ProviderContext<'_> {
    ProviderContext {
        env_present: Default::default(),
        fs,
        home: "/home/test".into(),
        env: BTreeMap::new(),
    }
}

/// A writer whose bytes the test can read afterwards.
#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Shared {
    fn lines(&self) -> Vec<String> {
        String::from_utf8(self.0.lock().unwrap().clone())
            .unwrap()
            .lines()
            .map(String::from)
            .collect()
    }
}

fn script(lines: &[&str]) -> Box<Cursor<Vec<u8>>> {
    Box::new(Cursor::new(
        lines
            .iter()
            .map(|l| format!("{l}\n"))
            .collect::<String>()
            .into_bytes(),
    ))
}

const HELLO: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"name":"echo","protocol":1}}"#;

#[test]
fn serves_a_provider_over_json_rpc_lines() {
    let output = Shared::default();
    let input = script(&[
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol":1}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"read","params":{"id":"/w/AGENT.md","home":"/home/test","env":{}}}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{"content":"hello"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"nope"}"#,
    ]);
    serve_io(&Echo, input, output.clone()).unwrap();
    assert_eq!(
        output.lines(),
        [
            HELLO,
            r#"{"jsonrpc":"2.0","id":1,"method":"fs/read","params":{"path":"/w/AGENT.md"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{"content":"hello"}}"#,
            r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32601,"message":"unknown method \"nope\""}}"#,
        ]
    );
}

#[test]
fn answers_the_plugins_file_system_requests() {
    let output = Shared::default();
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":7,"method":"fs/write","params":{"path":"/w/AGENT.md","content":"x"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let fs = MemoryFs::new();
    let resource = Resource {
        channel: None,
        id: "/w/AGENT.md".into(),
        label: "AGENT.md".into(),
        content: "x".into(),
    };
    provider.write(&resource, &ctx(&fs)).unwrap();
    assert_eq!(fs.files().get("/w/AGENT.md").map(String::as_str), Some("x"));
    assert_eq!(
        output.lines(),
        [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol":1}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"write","params":{"resource":{"id":"/w/AGENT.md","label":"AGENT.md","content":"x"},"home":"/home/test","env":{}}}"#,
            r#"{"jsonrpc":"2.0","id":7,"result":{}}"#,
        ]
    );
}

#[test]
fn turns_plugin_errors_into_diagnostics_or_messages() {
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"can't render","data":{"severity":"error","code":"echo/broken","message":"can't render"}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"disk full"}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(Shared::default())).unwrap();
    assert_eq!(
        provider.render(&agent("x"), &host()),
        Err(Error::from(Diagnostic::error(
            "echo/broken",
            "can't render"
        )))
    );
    assert_eq!(
        provider.read("/w/AGENT.md", &ctx(&MemoryFs::new())),
        Err(Error::Message("disk full".into()))
    );
}

#[test]
fn refuses_a_plugin_that_speaks_another_protocol_or_name() {
    let input = script(&[r#"{"jsonrpc":"2.0","id":1,"result":{"name":"echo","protocol":2}}"#]);
    let Err(error) = ExternalProvider::connect("echo", input, Box::new(Shared::default())) else {
        panic!("connected")
    };
    assert_eq!(
        error,
        Error::from(
            Diagnostic::error(
                "provider/protocol",
                "escadre-provider-echo speaks protocol 2, this escadre supports 1"
            )
            .with_fix("upgrade escadre or the provider")
        )
    );
    let input = script(&[r#"{"jsonrpc":"2.0","id":1,"result":{"name":"other","protocol":1}}"#]);
    let Err(error) = ExternalProvider::connect("echo", input, Box::new(Shared::default())) else {
        panic!("connected")
    };
    assert_eq!(
        error,
        Error::from(
            Diagnostic::error(
                "provider/protocol",
                "escadre-provider-echo calls itself \"other\""
            )
            .with_fix("upgrade escadre or the provider")
        )
    );
}

#[test]
fn reports_a_plugin_that_stops_answering() {
    let provider =
        ExternalProvider::connect("echo", script(&[HELLO]), Box::new(Shared::default())).unwrap();
    assert_eq!(
        provider.read("/w/AGENT.md", &ctx(&MemoryFs::new())),
        Err(Error::Message(
            "escadre-provider-echo stopped before answering read".into()
        ))
    );
}

const AGENT_JSON: &str = r#"{"name":"a","provider":"echo","workspace":"/w","role":"x","skills":[],"tools":[],"rights":{"allow":[],"ask":[],"deny":[]}}"#;
const HOMELESS_JSON: &str = r#"{"name":"a","provider":"echo","role":"x","skills":[],"tools":[],"rights":{"allow":[],"ask":[],"deny":[]}}"#;

#[test]
fn sends_the_host_with_render() {
    let output = Shared::default();
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"result":{"resources":[]}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let host = HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::from([("ECHO_DIR".to_string(), "/opt/echo".to_string())]),
    };
    assert_eq!(provider.render(&agent("x"), &host), Ok(vec![]));
    assert_eq!(
        output.lines()[1],
        format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"render","params":{{"agent":{AGENT_JSON},"home":"/home/me","env":{{"ECHO_DIR":"/opt/echo"}}}}}}"#
        )
    );
}

#[test]
fn renders_for_the_host_in_the_request() {
    let output = Shared::default();
    let with_host = format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"render","params":{{"agent":{HOMELESS_JSON},"home":"/home/me","env":{{}}}}}}"#
    );
    let without = format!(
        r#"{{"jsonrpc":"2.0","id":2,"method":"render","params":{{"agent":{HOMELESS_JSON}}}}}"#
    );
    serve_io(&Echo, script(&[&with_host, &without]), output.clone()).unwrap();
    assert_eq!(
        output.lines(),
        [
            r#"{"jsonrpc":"2.0","id":1,"result":{"resources":[{"id":"/home/me/AGENT.md","label":"AGENT.md","content":"x"}]}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{"resources":[{"id":"/AGENT.md","label":"AGENT.md","content":"x"}]}}"#,
        ]
    );
}

/// One end of an in-memory pipe.
struct PipeReader {
    receiver: Receiver<Vec<u8>>,
    pending: Vec<u8>,
}

struct PipeWriter(Sender<Vec<u8>>);

fn pipe() -> (PipeReader, PipeWriter) {
    let (sender, receiver) = channel();
    (
        PipeReader {
            receiver,
            pending: Vec::new(),
        },
        PipeWriter(sender),
    )
}

impl Read for PipeReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.pending.is_empty() {
            match self.receiver.recv() {
                Ok(bytes) => self.pending = bytes,
                Err(_) => return Ok(0),
            }
        }
        let n = buf.len().min(self.pending.len());
        buf[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

impl Write for PipeWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0
            .send(buf.to_vec())
            .map_err(|_| std::io::ErrorKind::BrokenPipe)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn round_trips_through_serve_and_external_provider() {
    let (plugin_reads, core_writes) = pipe();
    let (core_reads, plugin_writes) = pipe();
    let plugin =
        std::thread::spawn(move || serve_io(&Echo, BufReader::new(plugin_reads), plugin_writes));
    let provider = ExternalProvider::connect(
        "echo",
        Box::new(BufReader::new(core_reads)),
        Box::new(core_writes),
    )
    .unwrap();
    let fs = MemoryFs::new();
    assert_eq!(
        provider.check(&agent("Be nice.")),
        vec![Diagnostic::warning("echo/hello", "hello a")]
    );
    let resources = provider.render(&agent("Be nice."), &host()).unwrap();
    provider.write(&resources[0], &ctx(&fs)).unwrap();
    assert_eq!(
        provider.read("/w/AGENT.md", &ctx(&fs)),
        Ok(Some("Be nice.".into()))
    );
    provider.remove("/w/AGENT.md", &ctx(&fs)).unwrap();
    assert_eq!(
        provider.render(&agent("fail"), &host()),
        Err(Error::from(
            Diagnostic::error("echo/broken", "can't render").with_fix("fix it")
        ))
    );
    assert_eq!(fs.ops(), ["write /w/AGENT.md", "remove /w/AGENT.md"]);
    drop(provider);
    assert_eq!(plugin.join().unwrap(), Ok(()));
}
