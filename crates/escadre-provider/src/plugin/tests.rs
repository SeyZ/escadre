use std::collections::BTreeMap;
use std::io::{BufReader, Cursor, Read, Write};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use super::{ExternalProvider, serve_io};
use crate::testing::{FakeProbe, MemoryFs, Mode};
use crate::{
    AgentSpec, Capabilities, ChangeAction, ChannelKind, ChannelSpec, ChannelSupport,
    ChannelTypeSupport, DetectContext, Detection, Diagnostic, Error, FileSystem, HostInfo,
    ImportedAgent, InspectState, ListContext, ListPaths, Provider, ProviderContext, Resource,
    Result, Rights, Starter, Support, VersionOutput,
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
            uploads: Vec::new(),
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
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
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
        uploads: Vec::new(),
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

/// A provider with channels: it declares everything M4 adds, writes privately, and reports what
/// `exists` and `list_dir` see.
struct Gateway;

impl Provider for Gateway {
    fn name(&self) -> &str {
        "gateway"
    }
    fn env(&self) -> Vec<String> {
        vec!["GATEWAY_HOME".into()]
    }
    fn env_presence(&self) -> Vec<String> {
        vec!["GATEWAY_TOKEN".into()]
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            channels: Some(ChannelSupport {
                types: vec![ChannelTypeSupport {
                    kind: ChannelKind::Telegram,
                    listen: Support::Yes,
                    places: Support::No,
                    users: Support::Required,
                    dm_only: Support::No,
                }],
            }),
            ..Capabilities::default()
        }
    }
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        agent
            .channels
            .iter()
            .flat_map(|c| c.secret_vars())
            .map(String::from)
            .collect()
    }
    fn gateway_name(&self, agent: &str) -> Result<Option<String>> {
        Ok(Some(format!("the gateway for {agent}")))
    }
    fn gateway_hint(&self, _agent: &str, action: ChangeAction) -> Result<Option<String>> {
        Ok((action != ChangeAction::Destroy).then(|| "restart the gateway".to_string()))
    }
    fn unmanaged_fix(&self, _agent: &AgentSpec, resource: &Resource) -> Result<Option<String>> {
        Ok(Some(format!("remove {}", resource.label)))
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn inspect(&self, _agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        let seen = format!(
            "exists {}, lists {:?}, present {:?}",
            ctx.fs.exists("/h/.gateway")?,
            ctx.fs.list_dir("/h")?,
            ctx.env_present
        );
        Ok(vec![Diagnostic::warning("gateway/seen", seen)])
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        ctx.fs.read(id)
    }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        ctx.fs.write_private(&resource.id, &resource.content)
    }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        ctx.fs.remove(id, None)
    }
}

fn listening(name: &str) -> AgentSpec {
    let mut spec = agent("x");
    spec.name = name.into();
    spec.provider = "gateway".into();
    spec.channels = vec![ChannelSpec::Telegram {
        name: "alerts".into(),
        token: "ALERTS_BOT_TOKEN".into(),
        chats: vec![],
        users: vec!["123456789".into()],
        dm_only: false,
    }];
    spec
}

const GATEWAY_HELLO: &str = r#"{"jsonrpc":"2.0","id":1,"result":{"name":"gateway","protocol":1,"capabilities":{"channels":{"types":[{"kind":"telegram","listen":{"level":"yes"},"places":{"level":"no"},"users":{"level":"required"},"dmOnly":{"level":"no"}}]}},"env":["GATEWAY_HOME"],"envPresence":["GATEWAY_TOKEN"]}}"#;
const LISTENING_JSON: &str = r#"{"name":"support","provider":"gateway","workspace":"/w","role":"x","skills":[],"tools":[],"rights":{"allow":[],"ask":[],"deny":[]},"channels":[{"type":"telegram","name":"alerts","token":"ALERTS_BOT_TOKEN","users":["123456789"]}]}"#;

#[test]
fn declares_capabilities_and_variables_in_initialize() {
    let output = Shared::default();
    let initialize = r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol":1}}"#;
    serve_io(&Gateway, script(&[initialize]), output.clone()).unwrap();
    assert_eq!(output.lines(), [GATEWAY_HELLO]);
}

#[test]
fn serves_what_m4_adds_to_the_protocol() {
    let output = Shared::default();
    let resource = r#"{"id":"file:/h/.gateway/config.json#/accounts/alerts","label":"~/.gateway/config.json (accounts.alerts)","content":"{}","channel":"alerts"}"#;
    let requests = [
        format!(r#"{{"jsonrpc":"2.0","id":2,"method":"materializes","params":{{"agent":{LISTENING_JSON}}}}}"#),
        r#"{"jsonrpc":"2.0","id":3,"method":"gatewayName","params":{"agent":"support"}}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":4,"method":"gatewayHint","params":{"agent":"support","action":"destroy"}}"#.to_string(),
        format!(r#"{{"jsonrpc":"2.0","id":5,"method":"unmanagedFix","params":{{"agent":{LISTENING_JSON},"resource":{resource}}}}}"#),
    ];
    let lines: Vec<&str> = requests.iter().map(String::as_str).collect();
    serve_io(&Gateway, script(&lines), output.clone()).unwrap();
    assert_eq!(
        output.lines(),
        [
            r#"{"jsonrpc":"2.0","id":2,"result":{"names":["ALERTS_BOT_TOKEN"]}}"#,
            r#"{"jsonrpc":"2.0","id":3,"result":{"name":"the gateway for support"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"result":{"hint":null}}"#,
            r#"{"jsonrpc":"2.0","id":5,"result":{"fix":"remove ~/.gateway/config.json (accounts.alerts)"}}"#,
        ]
    );
}

#[test]
fn asks_the_plugin_what_it_declares() {
    let output = Shared::default();
    let input = script(&[
        GATEWAY_HELLO,
        r#"{"jsonrpc":"2.0","id":2,"result":{"names":["ALERTS_BOT_TOKEN"]}}"#,
        r#"{"jsonrpc":"2.0","id":3,"result":{"name":"the gateway for support"}}"#,
        r#"{"jsonrpc":"2.0","id":4,"result":{"hint":"restart the gateway"}}"#,
        r#"{"jsonrpc":"2.0","id":5,"result":{"fix":null}}"#,
    ]);
    let provider = ExternalProvider::connect("gateway", input, Box::new(output.clone())).unwrap();
    assert_eq!(provider.capabilities(), Gateway.capabilities());
    assert_eq!(provider.env(), ["GATEWAY_HOME"]);
    assert_eq!(provider.env_presence(), ["GATEWAY_TOKEN"]);
    let resource = Resource {
        id: "file:/w/a".into(),
        label: "a".into(),
        content: String::new(),
        channel: None,
        uploads: Vec::new(),
    };
    let spec = listening("support");
    assert_eq!(provider.materializes(&spec), ["ALERTS_BOT_TOKEN"]);
    assert_eq!(
        provider.gateway_name("support"),
        Ok(Some("the gateway for support".into()))
    );
    assert_eq!(
        provider.gateway_hint("support", ChangeAction::Update),
        Ok(Some("restart the gateway".into()))
    );
    assert_eq!(provider.unmanaged_fix(&spec, &resource), Ok(None));
    assert_eq!(
        output.lines()[1..4],
        [
            format!(r#"{{"jsonrpc":"2.0","id":2,"method":"materializes","params":{{"agent":{LISTENING_JSON}}}}}"#),
            r#"{"jsonrpc":"2.0","id":3,"method":"gatewayName","params":{"agent":"support"}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":4,"method":"gatewayHint","params":{"agent":"support","action":"update"}}"#.to_string(),
        ]
    );
}

#[test]
fn uses_the_defaults_with_a_plugin_that_predates_them() {
    let missing = |id: u64| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"unknown method"}}}}"#
        )
    };
    let lines = [
        HELLO.to_string(),
        missing(2),
        missing(3),
        missing(4),
        missing(5),
        missing(6),
        missing(7),
    ];
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let provider =
        ExternalProvider::connect("echo", script(&lines), Box::new(Shared::default())).unwrap();
    let resource = Resource {
        id: "/w/AGENT.md".into(),
        label: "AGENT.md".into(),
        content: String::new(),
        channel: None,
        uploads: Vec::new(),
    };
    assert_eq!(provider.capabilities(), Capabilities::default());
    assert!(provider.env().is_empty() && provider.env_presence().is_empty());
    assert!(provider.materializes(&agent("x")).is_empty());
    assert_eq!(provider.gateway_name("a"), Ok(None));
    assert_eq!(provider.gateway_hint("a", ChangeAction::Create), Ok(None));
    assert_eq!(provider.unmanaged_fix(&agent("x"), &resource), Ok(None));
    let fs = MemoryFs::new();
    assert_eq!(
        provider.apply_note("a", ChangeAction::Create, &ctx(&fs)),
        Ok(None)
    );
    assert_eq!(provider.take_warnings(), vec![]);
}

/// Notes each change and keeps one warning until it's taken.
struct Noting;

impl Provider for Noting {
    fn name(&self) -> &str {
        "noting"
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn read(&self, _id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn apply_note(
        &self,
        agent: &str,
        action: ChangeAction,
        ctx: &ProviderContext,
    ) -> Result<Option<String>> {
        assert!(ctx.http.is_none() && ctx.account.is_none() && ctx.home.is_empty());
        Ok((action != ChangeAction::Destroy).then(|| format!("{agent} is ready")))
    }
    fn take_warnings(&self) -> Vec<Diagnostic> {
        vec![Diagnostic::warning("noting/cleanup", "couldn't tidy up").with_agent("a")]
    }
}

#[test]
fn serves_apply_notes_and_warnings() {
    let output = Shared::default();
    let input = script(&[
        r#"{"jsonrpc":"2.0","id":2,"method":"applyNote","params":{"agent":"a","action":"create"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"applyNote","params":{"agent":"a","action":"destroy"}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"takeWarnings","params":{}}"#,
    ]);
    serve_io(&Noting, input, output.clone()).unwrap();
    assert_eq!(
        output.lines(),
        [
            r#"{"jsonrpc":"2.0","id":2,"result":{"note":"a is ready"}}"#,
            r#"{"jsonrpc":"2.0","id":3,"result":{"note":null}}"#,
            r#"{"jsonrpc":"2.0","id":4,"result":{"diagnostics":[{"severity":"warning","code":"noting/cleanup","message":"couldn't tidy up","agent":"a"}]}}"#,
        ]
    );
}

#[test]
fn asks_the_plugin_for_notes_and_warnings() {
    let output = Shared::default();
    let input = script(&[
        r#"{"jsonrpc":"2.0","id":1,"result":{"name":"noting","protocol":1}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{"note":"a is ready"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"result":{"diagnostics":[{"severity":"warning","code":"noting/cleanup","message":"couldn't tidy up"}]}}"#,
    ]);
    let provider = ExternalProvider::connect("noting", input, Box::new(output.clone())).unwrap();
    let fs = MemoryFs::new();
    assert_eq!(
        provider.apply_note("a", ChangeAction::Update, &ctx(&fs)),
        Ok(Some("a is ready".into()))
    );
    assert_eq!(
        provider.take_warnings(),
        [Diagnostic::warning("noting/cleanup", "couldn't tidy up")]
    );
    assert_eq!(
        output.lines()[1..],
        [
            r#"{"jsonrpc":"2.0","id":2,"method":"applyNote","params":{"agent":"a","action":"update"}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"takeWarnings","params":{}}"#,
        ]
    );
}

#[test]
fn keeps_a_plugins_warnings_warnings() {
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"result":{"diagnostics":[{"severity":"error","code":"echo/cleanup","message":"couldn't tidy up"},{"severity":"warning","code":"echo/late","message":"late"}]}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(Shared::default())).unwrap();
    assert_eq!(
        provider.take_warnings(),
        [
            Diagnostic::warning("echo/cleanup", "couldn't tidy up"),
            Diagnostic::warning("echo/late", "late"),
        ]
    );
}

#[test]
fn names_the_method_a_plugins_file_system_refuses() {
    let output = Shared::default();
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":7,"method":"fs/read","params":{"path":"/w/AGENT.md"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{"note":null}}"#,
        r#"{"jsonrpc":"2.0","id":8,"method":"fs/listDir","params":{"path":"/w"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"result":{"diagnostics":[]}}"#,
        r#"{"jsonrpc":"2.0","id":9,"method":"fs/read","params":{"path":"/w/AGENT.md"}}"#,
        r#"{"jsonrpc":"2.0","id":4,"result":{"diagnostics":[]}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let fs = MemoryFs::new();
    assert_eq!(
        provider.apply_note("a", ChangeAction::Create, &ctx(&fs)),
        Ok(None)
    );
    assert_eq!(provider.take_warnings(), vec![]);
    assert_eq!(provider.check(&agent("x")), vec![]);
    let refused: Vec<String> = output
        .lines()
        .into_iter()
        .filter(|line| line.contains(r#""error""#))
        .collect();
    assert_eq!(
        refused,
        [
            r#"{"jsonrpc":"2.0","id":7,"error":{"code":-32601,"message":"fs/read isn't available during applyNote"}}"#,
            r#"{"jsonrpc":"2.0","id":8,"error":{"code":-32601,"message":"fs/listDir isn't available during takeWarnings"}}"#,
            r#"{"jsonrpc":"2.0","id":9,"error":{"code":-32601,"message":"fs/read isn't available during check"}}"#,
        ]
    );
}

#[test]
fn sends_the_names_of_present_variables_with_host_requests() {
    let output = Shared::default();
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"result":{"content":null}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let fs = MemoryFs::new();
    let mut ctx = ctx(&fs);
    ctx.env_present.insert("GATEWAY_TOKEN".into());
    assert_eq!(provider.read("/w/AGENT.md", &ctx), Ok(None));
    assert_eq!(
        output.lines()[1],
        r#"{"jsonrpc":"2.0","id":2,"method":"read","params":{"id":"/w/AGENT.md","home":"/home/test","env":{},"envPresent":["GATEWAY_TOKEN"]}}"#
    );
}

#[test]
fn answers_private_writes_and_directory_questions() {
    let output = Shared::default();
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":7,"method":"fs/writePrivate","params":{"path":"/h/.gateway/config.json","content":"{}"}}"#,
        r#"{"jsonrpc":"2.0","id":8,"method":"fs/exists","params":{"path":"/h/.gateway"}}"#,
        r#"{"jsonrpc":"2.0","id":9,"method":"fs/listDir","params":{"path":"/h"}}"#,
        r#"{"jsonrpc":"2.0","id":10,"method":"fs/listDir","params":{"path":"/h/.gateway/config.json"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let fs = MemoryFs::new();
    let resource = Resource {
        id: "/h/.gateway/config.json".into(),
        label: "config.json".into(),
        content: "{}".into(),
        channel: None,
        uploads: Vec::new(),
    };
    provider.write(&resource, &ctx(&fs)).unwrap();
    assert_eq!(fs.mode("/h/.gateway/config.json"), Some(Mode::Private));
    assert_eq!(
        output.lines()[2..],
        [
            r#"{"jsonrpc":"2.0","id":7,"result":{}}"#,
            r#"{"jsonrpc":"2.0","id":8,"result":{"exists":true}}"#,
            r#"{"jsonrpc":"2.0","id":9,"result":{"entries":[".gateway"]}}"#,
            r#"{"jsonrpc":"2.0","id":10,"result":{"entries":null}}"#,
        ]
    );
}

#[test]
fn round_trips_m4_requests_through_serve_and_external_provider() {
    let (plugin_reads, core_writes) = pipe();
    let (core_reads, plugin_writes) = pipe();
    let plugin =
        std::thread::spawn(move || serve_io(&Gateway, BufReader::new(plugin_reads), plugin_writes));
    let provider = ExternalProvider::connect(
        "gateway",
        Box::new(BufReader::new(core_reads)),
        Box::new(core_writes),
    )
    .unwrap();
    let fs = MemoryFs::new();
    fs.set_dir("/h/.gateway");
    let mut ctx = ctx(&fs);
    ctx.env_present.insert("GATEWAY_TOKEN".into());
    let spec = listening("support");
    assert_eq!(provider.materializes(&spec), ["ALERTS_BOT_TOKEN"]);
    assert_eq!(
        provider.inspect(&spec, &ctx),
        Ok(vec![Diagnostic::warning(
            "gateway/seen",
            r#"exists true, lists Some([".gateway"]), present {"GATEWAY_TOKEN"}"#
        )])
    );
    let resource = Resource {
        id: "/h/.gateway/config.json".into(),
        label: "config.json".into(),
        content: "{}".into(),
        channel: Some("alerts".into()),
        uploads: Vec::new(),
    };
    provider.write(&resource, &ctx).unwrap();
    assert_eq!(fs.mode("/h/.gateway/config.json"), Some(Mode::Private));
    drop(provider);
    assert_eq!(plugin.join().unwrap(), Ok(()));
}

#[test]
fn hands_each_stderr_line_to_the_sink() {
    let dir = tempfile_dir();
    let program = dir.join("escadre-provider-noisy");
    std::fs::write(
        &program,
        "#!/bin/sh\necho 'starting with xoxb-canary-4f1d9c' >&2\nread line\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"name\":\"noisy\",\"protocol\":1}}'\nprintf 'last line' >&2\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let lines = lines.clone();
        Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_string()))
    };
    let provider = ExternalProvider::spawn("noisy", &program, Some(dir.as_os_str()), sink).unwrap();
    drop(provider);
    assert_eq!(
        *lines.lock().unwrap(),
        ["starting with xoxb-canary-4f1d9c", "last line"]
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A fresh directory under the system temp dir (the crate has no tempfile dependency).
fn tempfile_dir() -> std::path::PathBuf {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "escadre-plugin-test-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::SeqCst)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn starts_plugins_with_only_path() {
    let dir = tempfile_dir();
    let program = dir.join("escadre-provider-envtest");
    std::fs::write(
        &program,
        "#!/bin/sh\nprintf '%s %s %s\\n' \"${HOME-unset}\" \"${CARGO_MANIFEST_DIR-unset}\" \"${PATH:+path}\" >&2\nread line\nprintf '%s\\n' '{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{\"name\":\"envtest\",\"protocol\":1}}'\n",
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let lines = Arc::new(Mutex::new(Vec::new()));
    let sink = {
        let lines = lines.clone();
        Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_string()))
    };
    let path = Some(dir.as_os_str());
    let provider = ExternalProvider::spawn("envtest", &program, path, sink).unwrap();
    drop(provider);
    assert_eq!(*lines.lock().unwrap(), ["unset unset path"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

/// `script` as an executable `escadre-provider-<name>` in `dir`.
fn sh_plugin(dir: &std::path::Path, name: &str, script: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let program = dir.join(format!("escadre-provider-{name}"));
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    program
}

/// A plugin that answers `initialize` as `name`, then runs `after`. Its `PATH` is its own dir
/// only, so every program it runs is named by its full path.
fn answering(name: &str, after: &str) -> String {
    format!(
        "#!/bin/sh\nread line\nprintf '%s\\n' '{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{{\"name\":\"{name}\",\"protocol\":1}}}}'\n{after}\n"
    )
}

#[test]
fn bounds_plugin_shutdown_time() {
    let dir = tempfile_dir();
    let sink = Arc::new(|_: &str| {});
    let path = Some(dir.as_os_str());
    // Its child keeps stderr open for 30 s after the plugin exits: Escadre waits 500 ms for it.
    // The child runs in a group of its own, out of reach of the plugin's group kill: `setsid`
    // where there is one (Linux's dash ignores `set -m` without a terminal), else `set -m`.
    // Wait for the child to enter its own group before answering initialize. Otherwise drop
    // can kill it before setsid runs, and the stderr pipe closes without exercising the bound.
    let holding = |name: &str| {
        let ready = dir.join(format!("{name}.ready"));
        let pid = dir.join(format!("{name}.pid"));
        assert!(
            std::process::Command::new("/usr/bin/mkfifo")
                .env_clear()
                .arg(&ready)
                .status()
                .unwrap()
                .success()
        );
        let child = sh_plugin(
            &dir,
            &format!("{name}-holder"),
            &format!(
                "#!/bin/sh\necho $$ > '{}'\nprintf 'ready\\n' > '{}'\nexec /bin/sleep 30\n",
                pid.display(),
                ready.display()
            ),
        );
        let held = if std::path::Path::new("/usr/bin/setsid").is_file() {
            format!("/usr/bin/setsid /bin/sh '{}' &", child.display())
        } else {
            format!("set -m\n/bin/sh '{}' &\nset +m", child.display())
        };
        let wait = format!("{held}\nread ready < '{}'\n", ready.display());
        (
            answering(name, "").replacen("#!/bin/sh\n", &format!("#!/bin/sh\n{wait}"), 1),
            pid,
        )
    };
    let stop_holder = |pid: &std::path::Path| {
        let pid = std::fs::read_to_string(pid).unwrap();
        let _ = std::process::Command::new("/bin/kill")
            .env_clear()
            .args(["-KILL", pid.trim()])
            .status();
    };
    let (script, pid) = holding("sleeper");
    let program = sh_plugin(&dir, "sleeper", &script);
    let provider = ExternalProvider::spawn("sleeper", &program, path, sink.clone()).unwrap();
    let start = Instant::now();
    drop(provider);
    let took = start.elapsed();
    stop_holder(&pid);
    assert!(
        took >= Duration::from_millis(500) && took < Duration::from_secs(10),
        "drop took {took:?}"
    );

    // The same when the handshake fails.
    let (script, pid) = holding("wrong");
    let program = sh_plugin(&dir, "badname", &script);
    let start = Instant::now();
    let result = ExternalProvider::spawn("badname", &program, path, sink);
    let took = start.elapsed();
    stop_holder(&pid);
    assert!(
        result.is_err(),
        "the wrong provider name must fail the handshake"
    );
    assert!(
        took >= Duration::from_millis(500) && took < Duration::from_secs(10),
        "the failed start took {took:?}"
    );

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn stops_a_plugin_that_never_exits_within_its_bound() {
    let dir = tempfile_dir();
    let pid = dir.join("pid");
    // After its answer it becomes a 30 s sleep, whatever happens to its stdin.
    let program = sh_plugin(
        &dir,
        "stuck",
        &answering(
            "stuck",
            &format!("echo $$ > '{}'\nexec /bin/sleep 30", pid.display()),
        ),
    );
    let sink = Arc::new(|_: &str| {});
    let start = Instant::now();
    let provider = ExternalProvider::spawn("stuck", &program, Some(dir.as_os_str()), sink).unwrap();
    drop(provider);
    // Two seconds to exit, then killed; well under the 30 s it would take, even on a loaded machine.
    let took = start.elapsed();
    assert!(
        took >= Duration::from_secs(2) && took < Duration::from_secs(10),
        "drop took {took:?}"
    );
    let pid = std::fs::read_to_string(&pid).unwrap();
    let alive = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg(format!("kill -0 {} 2>/dev/null", pid.trim()))
        .status()
        .unwrap();
    assert!(!alive.success(), "the plugin still runs");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn fails_render_after_materializes_error() {
    let output = Shared::default();
    // -32603 (invalid params) from materializes.
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"invalid params"}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let spec = agent("test");
    assert_eq!(provider.materializes(&spec), Vec::<String>::new());
    let err = provider.render(&spec, &host()).unwrap_err();
    assert!(
        matches!(err, Error::Message(ref m) if m.contains("invalid params")),
        "expected materializes error, got {err:?}"
    );
}

#[test]
fn fails_render_after_malformed_materializes_result() {
    let output = Shared::default();
    // Malformed result (names should be an array, not a string).
    let input = script(&[HELLO, r#"{"jsonrpc":"2.0","id":2,"result":{"names":"X"}}"#]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let spec = agent("test");
    assert_eq!(provider.materializes(&spec), Vec::<String>::new());
    let err = provider.render(&spec, &host()).unwrap_err();
    assert!(
        matches!(err, Error::Message(ref m) if m.contains("invalid materializes result")),
        "expected decode error, got {err:?}"
    );
}

#[test]
fn fails_gateway_name_on_non_32601_error() {
    let output = Shared::default();
    // -32603 (invalid params) from gatewayName.
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"invalid params"}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let err = provider.gateway_name("test").unwrap_err();
    assert!(
        is_failed(&err, "gatewayName"),
        "expected gatewayName error, got {err:?}"
    );
}

#[test]
fn fails_gateway_name_on_malformed_result() {
    let output = Shared::default();
    // Malformed result (name should be a string or null, not an array).
    let input = script(&[HELLO, r#"{"jsonrpc":"2.0","id":2,"result":{"name":["X"]}}"#]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let err = provider.gateway_name("test").unwrap_err();
    assert!(
        is_failed(&err, "gatewayName"),
        "expected decode error, got {err:?}"
    );
}

#[test]
fn fails_gateway_hint_on_non_32601_error() {
    let output = Shared::default();
    // -32603 (invalid params) from gatewayHint.
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"invalid params"}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let err = provider
        .gateway_hint("test", ChangeAction::Create)
        .unwrap_err();
    assert!(
        is_failed(&err, "gatewayHint"),
        "expected gatewayHint error, got {err:?}"
    );
}

#[test]
fn fails_gateway_hint_on_malformed_result() {
    let output = Shared::default();
    // Malformed result (hint should be a string or null, not an array).
    let input = script(&[HELLO, r#"{"jsonrpc":"2.0","id":2,"result":{"hint":["X"]}}"#]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let err = provider
        .gateway_hint("test", ChangeAction::Create)
        .unwrap_err();
    assert!(
        is_failed(&err, "gatewayHint"),
        "expected decode error, got {err:?}"
    );
}

#[test]
fn fails_unmanaged_fix_on_non_32601_error() {
    let output = Shared::default();
    // -32603 (invalid params) from unmanagedFix.
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"invalid params"}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let resource = Resource {
        id: "/w/AGENT.md".into(),
        label: "AGENT.md".into(),
        content: String::new(),
        channel: None,
        uploads: Vec::new(),
    };
    let err = provider
        .unmanaged_fix(&agent("test"), &resource)
        .unwrap_err();
    assert!(
        is_failed(&err, "unmanagedFix"),
        "expected unmanagedFix error, got {err:?}"
    );
}

#[test]
fn fails_unmanaged_fix_on_malformed_result() {
    let output = Shared::default();
    // Malformed result (fix should be a string or null, not an array).
    let input = script(&[HELLO, r#"{"jsonrpc":"2.0","id":2,"result":{"fix":["X"]}}"#]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let resource = Resource {
        id: "/w/AGENT.md".into(),
        label: "AGENT.md".into(),
        content: String::new(),
        channel: None,
        uploads: Vec::new(),
    };
    let err = provider
        .unmanaged_fix(&agent("test"), &resource)
        .unwrap_err();
    assert!(
        is_failed(&err, "unmanagedFix"),
        "expected decode error, got {err:?}"
    );
}

/// An error, a malformed result, then no answer at all.
const BROKEN_ANSWERS: [&str; 3] = [
    HELLO,
    r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32603,"message":"invalid params"}}"#,
    r#"{"jsonrpc":"2.0","id":3,"result":{"note":["X"],"diagnostics":"X"}}"#,
];

#[test]
fn fails_apply_note_unless_the_plugin_lacks_the_method() {
    let input = script(&BROKEN_ANSWERS);
    let provider = ExternalProvider::connect("echo", input, Box::new(Shared::default())).unwrap();
    let fs = MemoryFs::new();
    for _ in 0..3 {
        let err = provider
            .apply_note("a", ChangeAction::Create, &ctx(&fs))
            .unwrap_err();
        assert!(is_failed(&err, "applyNote"), "got {err:?}");
    }
}

#[test]
fn warns_when_take_warnings_fails() {
    let input = script(&BROKEN_ANSWERS);
    let provider = ExternalProvider::connect("echo", input, Box::new(Shared::default())).unwrap();
    let failed = Diagnostic::warning(
        "provider/failed",
        "escadre-provider-echo failed on takeWarnings",
    )
    .with_fix("update the provider or report the problem to its author");
    for _ in 0..3 {
        assert_eq!(provider.take_warnings(), std::slice::from_ref(&failed));
    }
}

/// A `provider/failed` diagnostic that names the plugin and the method and echoes nothing.
fn is_failed(err: &Error, method: &str) -> bool {
    matches!(err, Error::Diagnostic(d)
        if d.code == "provider/failed"
            && d.message.contains("escadre-provider-echo")
            && d.message.contains(method)
            && !d.message.contains("invalid params")
            && !d.message.contains('X'))
}

/// M7: detects `finder` through the probe, lists the one agent `<home>/finder.json` names, and
/// normalizes by trimming trailing newlines.
struct Finder;

impl Provider for Finder {
    fn name(&self) -> &str {
        "finder"
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn read(&self, _id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn detect(&self, ctx: &DetectContext) -> Detection {
        let found = ctx.probe.which("finder").ok().flatten();
        let version = found
            .as_deref()
            .and_then(|path| ctx.probe.version(path).ok());
        Detection {
            installed: found.is_some(),
            version: match version {
                Some(VersionOutput::Line(line)) => line.split(' ').nth(1).map(String::from),
                _ => None,
            },
            diagnostics: Vec::new(),
        }
    }
    fn starter(&self) -> Option<Starter> {
        Some(Starter {
            workspace: true,
            allow: vec!["files.read".into()],
            ..Starter::default()
        })
    }
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        let file = format!("{}/finder.json", ctx.host.home);
        let Some(name) = ctx.host.fs.read(&file)? else {
            return Ok(Vec::new());
        };
        let kinds: Vec<String> = ctx
            .host
            .fs
            .entries(&ctx.host.home)?
            .unwrap_or_default()
            .into_iter()
            .map(|e| format!("{}:{:?}", e.name, e.kind))
            .collect();
        Ok(vec![ImportedAgent {
            name: name.trim().to_string(),
            identity: name.trim().to_string(),
            native: kinds.join(","),
            name_is_native: true,
            files: vec![format!("file:{file}")]
                .into_iter()
                .chain(ctx.paths.clone())
                .collect(),
            ..ImportedAgent::default()
        }])
    }
    fn normalize(&self, _id: &str, text: &str) -> Result<String> {
        Ok(format!("{}\n", text.trim_end_matches('\n')))
    }
}

#[test]
fn serves_what_m7_adds_to_the_protocol() {
    let output = Shared::default();
    let input = script(&[
        r#"{"jsonrpc":"2.0","id":2,"method":"detect","params":{"home":"/home/test","env":{}}}"#,
        r#"{"jsonrpc":"2.0","id":1,"result":{"path":"/bin/finder"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{"line":"finder 1.2.3"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"starter","params":{}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"list","params":{"home":"/home/test","env":{},"paths":["/srv/w"]}}"#,
        r#"{"jsonrpc":"2.0","id":3,"result":{"content":"helper\n"}}"#,
        r#"{"jsonrpc":"2.0","id":4,"result":{"entries":[{"name":"finder.json","kind":"file"},{"name":"w","kind":"symlink"}]}}"#,
        r#"{"jsonrpc":"2.0","id":5,"method":"normalize","params":{"id":"file:/w/a","text":"x\n\n\n"}}"#,
    ]);
    serve_io(&Finder, input, output.clone()).unwrap();
    assert_eq!(
        output.lines(),
        [
            r#"{"jsonrpc":"2.0","id":1,"method":"probe/which","params":{"name":"finder"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"probe/version","params":{"path":"/bin/finder"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{"detection":{"installed":true,"version":"1.2.3"}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"result":{"starter":{"workspace":true,"allow":["files.read"]}}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"fs/read","params":{"path":"/home/test/finder.json"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"fs/entries","params":{"path":"/home/test"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"result":{"agents":[{"name":"helper","identity":"helper","native":"finder.json:File,w:Symlink","nameIsNative":true,"role":"","rights":{"allow":[],"ask":[],"deny":[]},"files":["file:/home/test/finder.json","/srv/w"]}]}}"#,
            r#"{"jsonrpc":"2.0","id":5,"result":{"text":"x\n"}}"#,
        ]
    );
}

#[test]
fn round_trips_m7_requests_through_serve_and_external_provider() {
    let (plugin_reads, core_writes) = pipe();
    let (core_reads, plugin_writes) = pipe();
    let plugin =
        std::thread::spawn(move || serve_io(&Finder, BufReader::new(plugin_reads), plugin_writes));
    let provider = ExternalProvider::connect(
        "finder",
        Box::new(BufReader::new(core_reads)),
        Box::new(core_writes),
    )
    .unwrap();
    let fs = MemoryFs::new();
    fs.set("/home/test/finder.json", "helper\n");
    let probe = FakeProbe::new().with_tool(
        "finder",
        "/bin/finder",
        VersionOutput::Line("finder 1.2.3".into()),
    );
    let detection = provider.detect(&DetectContext::new(ctx(&fs), &probe));
    assert_eq!(
        (detection.installed, detection.version.as_deref()),
        (true, Some("1.2.3"))
    );
    assert_eq!(probe.calls(), ["which finder", "version /bin/finder"]);
    assert_eq!(
        provider.starter().map(|s| s.allow),
        Some(vec!["files.read".to_string()])
    );
    let agents = provider
        .list(&ListContext {
            host: ctx(&fs),
            paths: vec!["/srv/w".into()],
        })
        .unwrap();
    assert_eq!(
        (agents[0].name.as_str(), agents[0].native.as_str()),
        ("helper", "finder.json:File")
    );
    assert_eq!(
        provider.normalize("file:/w/a", "x\n\n"),
        Ok("x\n".to_string())
    );
    assert!(fs.ops().is_empty());
    drop(provider);
    assert_eq!(plugin.join().unwrap(), Ok(()));
}

#[test]
fn answers_probes_only_while_detect_is_pending() {
    let output = Shared::default();
    let input = script(&[
        HELLO,
        // During `detect`: a name `which` finds, then a path it never returned.
        r#"{"jsonrpc":"2.0","id":1,"method":"probe/which","params":{"name":"echo"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"probe/version","params":{"path":"/bin/sh"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"probe/version","params":{"path":"/bin/echo"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{"detection":{"installed":true}}}"#,
        // During `list`, no probe at all.
        r#"{"jsonrpc":"2.0","id":4,"method":"probe/which","params":{"name":"echo"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"result":{"agents":[]}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let fs = MemoryFs::new();
    let probe = FakeProbe::new().with_tool("echo", "/bin/echo", VersionOutput::Exited(1));
    let detection = provider.detect(&DetectContext::new(ctx(&fs), &probe));
    assert!(detection.installed);
    let listed = provider.list(&ListContext {
        host: ctx(&fs),
        paths: Vec::new(),
    });
    assert_eq!(listed, Ok(vec![]));
    assert_eq!(
        output.lines()[1..],
        [
            r#"{"jsonrpc":"2.0","id":2,"method":"detect","params":{"home":"/home/test","env":{}}}"#,
            r#"{"jsonrpc":"2.0","id":1,"result":{"path":"/bin/echo"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"/bin/sh isn't a path which returned"}}"#,
            r#"{"jsonrpc":"2.0","id":3,"result":{"exited":1}}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"list","params":{"home":"/home/test","env":{},"paths":[]}}"#,
            r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32601,"message":"probe/which is only available while detect is pending"}}"#,
        ]
    );
}

#[test]
fn refuses_writes_while_a_plugin_detects_or_lists() {
    let output = Shared::default();
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":1,"method":"fs/write","params":{"path":"/home/test/x","content":"y"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"fs/read","params":{"path":"/home/test/x"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{"detection":{"installed":false}}}"#,
        r#"{"jsonrpc":"2.0","id":3,"method":"fs/remove","params":{"path":"/home/test/.hermes"}}"#,
        r#"{"jsonrpc":"2.0","id":4,"method":"fs/writePrivate","params":{"path":"/home/test/x","content":"y"}}"#,
        r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"can't list"}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let fs = MemoryFs::new();
    fs.set("/home/test/.hermes", "keep");
    let probe = FakeProbe::new();
    assert!(
        !provider
            .detect(&DetectContext::new(ctx(&fs), &probe))
            .installed
    );
    assert_eq!(
        provider.list(&ListContext {
            host: ctx(&fs),
            paths: Vec::new(),
        }),
        Err(Error::Message("can't list".into()))
    );
    let lines = output.lines();
    assert_eq!(
        [lines[2].as_str(), lines[3].as_str()],
        [
            r#"{"jsonrpc":"2.0","id":1,"error":{"code":-32000,"message":"echo tried to write while detecting"}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{"content":null}}"#,
        ]
    );
    assert_eq!(
        lines[5..],
        [
            r#"{"jsonrpc":"2.0","id":3,"error":{"code":-32000,"message":"echo tried to write while listing"}}"#,
            r#"{"jsonrpc":"2.0","id":4,"error":{"code":-32000,"message":"echo tried to write while listing"}}"#,
        ]
    );
    assert!(fs.ops().is_empty() && fs.read("/home/test/.hermes").unwrap().is_some());
}

#[test]
fn uses_the_m7_defaults_with_a_plugin_that_predates_them() {
    let missing = |id: u64| {
        format!(
            r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":-32601,"message":"unknown method"}}}}"#
        )
    };
    let lines = [
        HELLO.to_string(),
        missing(2),
        missing(3),
        missing(4),
        missing(5),
    ];
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let provider =
        ExternalProvider::connect("echo", script(&lines), Box::new(Shared::default())).unwrap();
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    assert_eq!(
        provider.detect(&DetectContext::new(ctx(&fs), &probe)),
        Detection {
            installed: true,
            version: None,
            diagnostics: vec![Diagnostic::warning(
                "echo/no-detect",
                "escadre-provider-echo doesn't say whether its tool is installed"
            )],
        }
    );
    assert_eq!(provider.starter(), None);
    assert_eq!(
        provider.list(&ListContext {
            host: ctx(&fs),
            paths: Vec::new(),
        }),
        Err(Error::from(Diagnostic::error(
            "import/unsupported",
            "escadre-provider-echo can't list its agents"
        )))
    );
    assert_eq!(
        provider.normalize("file:/w/a", "x\n\n"),
        Ok("x\n\n".to_string())
    );
    assert_eq!(provider.ping(&ctx(&fs)), Ok(()), "plugins have no ping");
}

#[test]
fn turns_a_failed_detect_into_a_warning() {
    let lines = [
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"error":{"code":-32000,"message":"can't reach ci-1.internal","data":{"severity":"error","code":"ssh/unreachable","message":"can't reach ci-1.internal","host":"ci-1.internal"}}}"#,
        // A detection is warnings only, whatever the plugin says.
        r#"{"jsonrpc":"2.0","id":3,"result":{"detection":{"installed":true,"diagnostics":[{"severity":"error","code":"echo/odd","message":"odd"}]}}}"#,
    ];
    let provider =
        ExternalProvider::connect("echo", script(&lines), Box::new(Shared::default())).unwrap();
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    let detection = provider.detect(&DetectContext::new(ctx(&fs), &probe));
    assert_eq!(
        detection,
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning("ssh/unreachable", "can't reach ci-1.internal")
                    .with_host("ci-1.internal")
            ],
        }
    );
    assert_eq!(
        provider.detect(&DetectContext::new(ctx(&fs), &probe)),
        Detection {
            installed: true,
            version: None,
            diagnostics: vec![Diagnostic::warning("echo/odd", "odd")],
        }
    );
}

/// M8: says which system root and state each request gave it, and takes `--path` workspaces.
struct Rooted;

/// `root <system root>, managed <bool>, recorded <ids>`, or `, no state`.
fn seen(ctx: &ProviderContext) -> String {
    match &ctx.state {
        Some(state) => format!(
            "root {}, managed {}, recorded {:?}",
            ctx.system_root, state.managed, state.recorded
        ),
        None => format!("root {}, no state", ctx.system_root),
    }
}

impl Provider for Rooted {
    fn name(&self) -> &str {
        "rooted"
    }
    fn capabilities(&self) -> Capabilities {
        Capabilities {
            list_paths: ListPaths::Required,
            ..Capabilities::default()
        }
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn inspect(&self, _agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        Ok(vec![Diagnostic::warning("rooted/seen", seen(ctx))])
    }
    fn read(&self, _id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        Ok(Some(seen(ctx)))
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn detect(&self, ctx: &DetectContext) -> Detection {
        Detection {
            installed: true,
            version: Some(seen(&ctx.host)),
            diagnostics: Vec::new(),
        }
    }
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        Ok(vec![ImportedAgent {
            name: "helper".into(),
            identity: "helper".into(),
            native: seen(&ctx.host),
            ..ImportedAgent::default()
        }])
    }
}

/// A context on `fs` with the system root `/sys-root` and a state that records `AGENTS.md`.
fn rooted(fs: &MemoryFs) -> ProviderContext<'_> {
    ProviderContext {
        system_root: "/sys-root".into(),
        state: Some(InspectState {
            managed: true,
            recorded: ["file:/w/AGENTS.md".to_string()].into(),
        }),
        ..ctx(fs)
    }
}

const ROOTED_STATE: &str =
    r#""systemRoot":"/sys-root","state":{"managed":true,"recorded":["file:/w/AGENTS.md"]}"#;

#[test]
fn serves_the_system_root_and_state_m8_adds_and_defaults_them_for_older_requests() {
    let output = Shared::default();
    let requests = [
        r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocol":1}}"#.to_string(),
        format!(
            r#"{{"jsonrpc":"2.0","id":2,"method":"inspect","params":{{"agent":{AGENT_JSON},"home":"/home/test","env":{{}},{ROOTED_STATE}}}}}"#
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":3,"method":"inspect","params":{{"agent":{AGENT_JSON},"home":"/home/test","env":{{}}}}}}"#
        ),
        r#"{"jsonrpc":"2.0","id":4,"method":"detect","params":{"home":"/home/test","env":{},"systemRoot":"/sys-root"}}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":5,"method":"detect","params":{"home":"/home/test","env":{}}}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":6,"method":"list","params":{"home":"/home/test","env":{},"systemRoot":"/sys-root","paths":[]}}"#.to_string(),
        r#"{"jsonrpc":"2.0","id":7,"method":"read","params":{"id":"/w/AGENT.md","home":"/home/test","env":{}}}"#.to_string(),
    ];
    let lines: Vec<&str> = requests.iter().map(String::as_str).collect();
    serve_io(&Rooted, script(&lines), output.clone()).unwrap();
    assert_eq!(
        output.lines(),
        [
            r#"{"jsonrpc":"2.0","id":1,"result":{"name":"rooted","protocol":1,"capabilities":{"listPaths":"required"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"result":{"diagnostics":[{"severity":"warning","code":"rooted/seen","message":"root /sys-root, managed true, recorded {\"file:/w/AGENTS.md\"}"}]}}"#,
            r#"{"jsonrpc":"2.0","id":3,"result":{"diagnostics":[{"severity":"warning","code":"rooted/seen","message":"root /, no state"}]}}"#,
            r#"{"jsonrpc":"2.0","id":4,"result":{"detection":{"installed":true,"version":"root /sys-root, no state"}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"result":{"detection":{"installed":true,"version":"root /, no state"}}}"#,
            r#"{"jsonrpc":"2.0","id":6,"result":{"agents":[{"name":"helper","identity":"helper","native":"root /sys-root, no state","nameIsNative":false,"role":"","rights":{"allow":[],"ask":[],"deny":[]},"files":[]}]}}"#,
            r#"{"jsonrpc":"2.0","id":7,"result":{"content":"root /, no state"}}"#,
        ]
    );
}

#[test]
fn sends_the_system_root_with_inspect_detect_and_list_and_state_with_inspect_only() {
    let output = Shared::default();
    let input = script(&[
        r#"{"jsonrpc":"2.0","id":1,"result":{"name":"echo","protocol":1,"capabilities":{"listPaths":"optional"}}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{"diagnostics":[]}}"#,
        r#"{"jsonrpc":"2.0","id":3,"result":{"detection":{"installed":false}}}"#,
        r#"{"jsonrpc":"2.0","id":4,"result":{"agents":[]}}"#,
        r#"{"jsonrpc":"2.0","id":5,"result":{"content":null}}"#,
        r#"{"jsonrpc":"2.0","id":6,"result":{"diagnostics":[]}}"#,
        r#"{"jsonrpc":"2.0","id":7,"result":{"detection":{"installed":false}}}"#,
        r#"{"jsonrpc":"2.0","id":8,"result":{"agents":[]}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    assert_eq!(provider.capabilities().list_paths, ListPaths::Optional);
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    for ctx in [rooted(&fs), ctx(&fs)] {
        assert_eq!(provider.inspect(&agent("x"), &ctx), Ok(vec![]));
        let detection = provider.detect(&DetectContext {
            host: ctx.with_fs(&fs),
            probe: &probe,
        });
        assert!(!detection.installed);
        let listed = provider.list(&ListContext {
            host: ctx.with_fs(&fs),
            paths: vec!["/srv/w".into()],
        });
        assert_eq!(listed, Ok(vec![]));
        if ctx.state.is_some() {
            assert_eq!(provider.read("/w/AGENT.md", &ctx), Ok(None));
        }
    }
    assert_eq!(
        output.lines()[1..],
        [
            format!(
                r#"{{"jsonrpc":"2.0","id":2,"method":"inspect","params":{{"agent":{AGENT_JSON},"home":"/home/test","env":{{}},{ROOTED_STATE}}}}}"#
            ),
            r#"{"jsonrpc":"2.0","id":3,"method":"detect","params":{"home":"/home/test","env":{},"systemRoot":"/sys-root"}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":4,"method":"list","params":{"home":"/home/test","env":{},"systemRoot":"/sys-root","paths":["/srv/w"]}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":5,"method":"read","params":{"id":"/w/AGENT.md","home":"/home/test","env":{}}}"#.to_string(),
            // The default root and no state: M7's requests, byte for byte.
            format!(
                r#"{{"jsonrpc":"2.0","id":6,"method":"inspect","params":{{"agent":{AGENT_JSON},"home":"/home/test","env":{{}}}}}}"#
            ),
            r#"{"jsonrpc":"2.0","id":7,"method":"detect","params":{"home":"/home/test","env":{}}}"#.to_string(),
            r#"{"jsonrpc":"2.0","id":8,"method":"list","params":{"home":"/home/test","env":{},"paths":["/srv/w"]}}"#.to_string(),
        ]
    );
    let older = ExternalProvider::connect("echo", script(&[HELLO]), Box::new(Shared::default()));
    assert_eq!(older.unwrap().capabilities().list_paths, ListPaths::No);
}

#[test]
fn round_trips_m8_requests_through_serve_and_external_provider() {
    let (plugin_reads, core_writes) = pipe();
    let (core_reads, plugin_writes) = pipe();
    let plugin =
        std::thread::spawn(move || serve_io(&Rooted, BufReader::new(plugin_reads), plugin_writes));
    let provider = ExternalProvider::connect(
        "rooted",
        Box::new(BufReader::new(core_reads)),
        Box::new(core_writes),
    )
    .unwrap();
    assert_eq!(provider.capabilities(), Rooted.capabilities());
    let fs = MemoryFs::new();
    let ctx = rooted(&fs);
    assert_eq!(
        provider.inspect(&agent("x"), &ctx),
        Ok(vec![Diagnostic::warning(
            "rooted/seen",
            r#"root /sys-root, managed true, recorded {"file:/w/AGENTS.md"}"#
        )])
    );
    let probe = FakeProbe::new();
    let detection = provider.detect(&DetectContext {
        host: ctx.with_fs(&fs),
        probe: &probe,
    });
    assert_eq!(
        detection.version.as_deref(),
        Some("root /sys-root, no state")
    );
    let listed = provider
        .list(&ListContext {
            host: ctx.with_fs(&fs),
            paths: Vec::new(),
        })
        .unwrap();
    assert_eq!(listed[0].native, "root /sys-root, no state");
    // `read`, `write` and `remove` carry neither: a plugin sees the default root there.
    assert_eq!(
        provider.read("/w/AGENT.md", &ctx),
        Ok(Some("root /, no state".into()))
    );
    drop(provider);
    assert_eq!(plugin.join().unwrap(), Ok(()));
}

#[test]
fn fails_normalize_closed_unless_the_plugin_lacks_it() {
    let input = script(&BROKEN_ANSWERS);
    let provider = ExternalProvider::connect("echo", input, Box::new(Shared::default())).unwrap();
    for _ in 0..3 {
        let err = provider.normalize("file:/w/AGENT.md", "X").unwrap_err();
        assert!(is_failed(&err, "normalize"), "got {err:?}");
    }
    // A starter that fails is no starter: `init` leaves the provider out.
    let input = script(&BROKEN_ANSWERS);
    let provider = ExternalProvider::connect("echo", input, Box::new(Shared::default())).unwrap();
    for _ in 0..3 {
        assert_eq!(provider.starter(), None);
    }
}

#[test]
fn quotes_nothing_from_a_detection_or_listing_it_cant_read() {
    let leaked = "xoxb-test-quoted-5e1a";
    let lines = [
        HELLO.to_string(),
        format!(
            r#"{{"jsonrpc":"2.0","id":2,"result":{{"detection":{{"installed":"{leaked}"}}}}}}"#
        ),
        format!(
            r#"{{"jsonrpc":"2.0","id":3,"result":{{"agents":[{{"name":"a","identity":"a","native":"a","nameIsNative":true,"role":"","rights":"{leaked}","files":[]}}]}}}}"#
        ),
    ];
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let provider =
        ExternalProvider::connect("echo", script(&lines), Box::new(Shared::default())).unwrap();
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    assert_eq!(
        provider.detect(&DetectContext::new(ctx(&fs), &probe)),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![Diagnostic::warning(
                "provider/failed",
                "escadre-provider-echo sent an invalid detect result"
            )],
        }
    );
    assert_eq!(
        provider.list(&ListContext {
            host: ctx(&fs),
            paths: Vec::new(),
        }),
        Err(Error::Message(
            "escadre-provider-echo sent an invalid list result".into()
        ))
    );
}

#[test]
fn quotes_nothing_from_a_message_it_cant_read() {
    let leaked = "xoxb-test-in-id-7c2f";
    let lines = [
        HELLO.to_string(),
        format!(
            r#"{{"jsonrpc":"2.0","id":"{leaked}","result":{{"detection":{{"installed":true}}}}}}"#
        ),
        format!(r#"{{"jsonrpc":"2.0","id":3,"error":{{"code":"{leaked}","message":"no"}}}}"#),
    ];
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let provider =
        ExternalProvider::connect("echo", script(&lines), Box::new(Shared::default())).unwrap();
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    assert_eq!(
        provider.detect(&DetectContext::new(ctx(&fs), &probe)),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![Diagnostic::warning(
                "provider/failed",
                "escadre-provider-echo sent an invalid message at line 1 column 44"
            )],
        }
    );
    assert_eq!(
        provider.list(&ListContext {
            host: ctx(&fs),
            paths: Vec::new(),
        }),
        Err(Error::Message(
            "escadre-provider-echo sent an invalid message at line 1 column 62".into()
        ))
    );
}

#[test]
fn keeps_a_listed_agents_warnings_warnings() {
    let lines = [
        HELLO,
        r#"{"jsonrpc":"2.0","id":2,"result":{"agents":[{"name":"a","identity":"a","native":"a","nameIsNative":true,"role":"","rights":{"allow":[],"ask":[],"deny":[]},"files":[],"warnings":[{"severity":"error","code":"echo/odd","message":"odd"}]}]}}"#,
    ];
    let provider =
        ExternalProvider::connect("echo", script(&lines), Box::new(Shared::default())).unwrap();
    let fs = MemoryFs::new();
    let agents = provider
        .list(&ListContext {
            host: ctx(&fs),
            paths: Vec::new(),
        })
        .unwrap();
    assert_eq!(agents[0].warnings, [Diagnostic::warning("echo/odd", "odd")]);
}

#[test]
fn refuses_to_probe_a_name_that_isnt_a_tool_name() {
    let output = Shared::default();
    let input = script(&[
        HELLO,
        r#"{"jsonrpc":"2.0","id":1,"method":"probe/which","params":{"name":"echo;id"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"method":"probe/which","params":{"name":"../bin/echo"}}"#,
        r#"{"jsonrpc":"2.0","id":2,"result":{"detection":{"installed":false}}}"#,
    ]);
    let provider = ExternalProvider::connect("echo", input, Box::new(output.clone())).unwrap();
    let fs = MemoryFs::new();
    let probe = FakeProbe::new().with_tool("echo", "/bin/echo", VersionOutput::Exited(0));
    assert!(
        !provider
            .detect(&DetectContext::new(ctx(&fs), &probe))
            .installed
    );
    assert_eq!(
        probe.calls(),
        Vec::<String>::new(),
        "never reached the probe"
    );
    let refused = r#"{"code":-32602,"message":"probe/which takes a tool name: a lowercase letter, then at most 62 lowercase letters, digits or dashes"}"#;
    assert_eq!(
        output.lines()[2..],
        [
            format!(r#"{{"jsonrpc":"2.0","id":1,"error":{refused}}}"#),
            format!(r#"{{"jsonrpc":"2.0","id":2,"error":{refused}}}"#),
        ]
    );
}
