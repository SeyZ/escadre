#![allow(dead_code, unused_imports)]

pub mod bots;
pub mod git;

use tempfile::TempDir;

/// A temp dir holding `files` (path relative to the dir, content), parents created.
pub fn write_fixture(files: &[(&str, &str)]) -> TempDir {
    let dir = TempDir::new().unwrap();
    for (path, content) in files {
        let full = dir.path().join(path);
        std::fs::create_dir_all(full.parent().unwrap()).unwrap();
        std::fs::write(full, content).unwrap();
    }
    dir
}

/// `write_fixture` with `escadre.yaml` set to `yaml`.
pub fn write_config(yaml: &str, files: &[(&str, &str)]) -> TempDir {
    let dir = write_fixture(files);
    std::fs::write(dir.path().join("escadre.yaml"), yaml).unwrap();
    dir
}

pub fn config_path(dir: &TempDir) -> std::path::PathBuf {
    dir.path().join("escadre.yaml")
}

use std::collections::BTreeMap;
use std::sync::Arc;

use escadre_core::ProviderResolver;
use escadre_provider::{
    AgentSpec, Capabilities, ChangeAction, ChannelKind, ChannelSupport, ChannelTypeSupport,
    Diagnostic, Error, FileSystem, HostInfo, Provider, ProviderContext, Resource, Result, Starter,
    Support,
};

pub use escadre_provider::testing::MemoryFs;

type Hook<T> = Box<dyn Fn(&AgentSpec) -> T + Send + Sync>;
type InspectHook = Box<dyn Fn(&AgentSpec, &ProviderContext) -> Vec<Diagnostic> + Send + Sync>;
type RenderHook = Box<dyn Fn(&AgentSpec, &HostInfo) -> Vec<Resource> + Send + Sync>;

/// A provider that keeps each resource in `ctx.fs` at its id. Only `inspect` may see a state (M8
/// spec §3.2): `read`, `write` and `remove` panic when their context has one.
pub struct FakeProvider {
    name: String,
    check: Option<Hook<Vec<Diagnostic>>>,
    inspect: Option<InspectHook>,
    render: Option<RenderHook>,
    fail_write_for: Option<String>,
    fail_remove_for: Option<String>,
    env: Vec<String>,
    capabilities: Capabilities,
    materializes: bool,
    materialized: Option<Vec<String>>,
    unmanaged_fix: Option<String>,
    gateway_name: Option<String>,
    gateway_hint: Option<String>,
    failing: Option<String>,
    /// Whether each write leaves a warning, for `take_warnings`.
    warns: bool,
    warnings: std::sync::Mutex<Vec<Diagnostic>>,
    starter: Option<Starter>,
}

/// Named `fake`. Renders `mem:/<agent>/role` (the role) and one `mem:/<agent>/skills/<skill>` per skill
/// (its files' contents joined).
pub fn fake() -> FakeProvider {
    FakeProvider {
        name: "fake".into(),
        check: None,
        inspect: None,
        render: None,
        fail_write_for: None,
        fail_remove_for: None,
        env: Vec::new(),
        capabilities: Capabilities::default(),
        materializes: false,
        materialized: None,
        unmanaged_fix: None,
        gateway_name: None,
        gateway_hint: None,
        failing: None,
        warns: false,
        warnings: Default::default(),
        starter: None,
    }
}

/// Every channel feature at `Yes`, for Slack and Telegram.
pub fn every_channel_feature() -> Capabilities {
    let all = |kind| ChannelTypeSupport {
        kind,
        listen: Support::Yes,
        places: Support::Yes,
        users: Support::Yes,
        dm_only: Support::Yes,
    };
    Capabilities {
        channels: Some(ChannelSupport {
            types: vec![all(ChannelKind::Slack), all(ChannelKind::Telegram)],
        }),
        ..Capabilities::default()
    }
}

/// `fake` with every channel feature, writing its channels' secrets: besides `mem:/<agent>/role`,
/// each channel `c` renders `mem:/<agent>/channels/<c>` (marked with `c`), one `NAME=<value>`
/// line per secret.
pub fn listener() -> FakeProvider {
    fake()
        .with_capabilities(every_channel_feature())
        .materializing()
}

impl FakeProvider {
    pub fn named(mut self, name: &str) -> Self {
        self.name = name.into();
        self
    }
    pub fn with_capabilities(mut self, capabilities: Capabilities) -> Self {
        self.capabilities = capabilities;
        self
    }
    /// Materializes every channel secret, in `listens` order.
    pub fn materializing(mut self) -> Self {
        self.materializes = true;
        self
    }
    /// The fix of `resource/unmanaged` for any of its resources.
    pub fn with_unmanaged_fix(mut self, fix: &str) -> Self {
        self.unmanaged_fix = Some(fix.into());
        self
    }
    /// What serves its agents' channels, for every agent.
    pub fn with_gateway_name(mut self, name: &str) -> Self {
        self.gateway_name = Some(name.into());
        self
    }
    /// The hint `apply` prints after each of its changes.
    pub fn with_gateway_hint(mut self, hint: &str) -> Self {
        self.gateway_hint = Some(hint.into());
        self
    }
    /// `gateway_name` or `gateway_hint`, whichever `method` names, fails with "the gateway is
    /// gone".
    pub fn failing(mut self, method: &str) -> Self {
        self.failing = Some(method.into());
        self
    }
    /// Each write that succeeds leaves the warning `fake/wrote` "wrote <id>", which
    /// `take_warnings` gives once.
    pub fn warning_after_writes(mut self) -> Self {
        self.warns = true;
        self
    }
    /// Materializes exactly these names, whatever the agent references.
    pub fn with_materialized(mut self, names: &[&str]) -> Self {
        self.materialized = Some(names.iter().map(|n| n.to_string()).collect());
        self
    }
    /// Declares the environment variables the provider reads.
    pub fn reading(mut self, keys: &[&str]) -> Self {
        self.env = keys.iter().map(|k| k.to_string()).collect();
        self
    }
    pub fn with_check(
        mut self,
        f: impl Fn(&AgentSpec) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Self {
        self.check = Some(Box::new(f));
        self
    }
    pub fn with_inspect(
        self,
        f: impl Fn(&AgentSpec) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Self {
        self.with_context_inspect(move |agent, _| f(agent))
    }
    /// Inspects with the context too.
    pub fn with_context_inspect(
        mut self,
        f: impl Fn(&AgentSpec, &ProviderContext) -> Vec<Diagnostic> + Send + Sync + 'static,
    ) -> Self {
        self.inspect = Some(Box::new(f));
        self
    }
    /// The agent `init` writes for it.
    pub fn with_starter(mut self, starter: Starter) -> Self {
        self.starter = Some(starter);
        self
    }
    pub fn with_render(
        self,
        f: impl Fn(&AgentSpec) -> Vec<Resource> + Send + Sync + 'static,
    ) -> Self {
        self.with_host_render(move |agent, _| f(agent))
    }
    /// Renders with the host's home and environment too.
    pub fn with_host_render(
        mut self,
        f: impl Fn(&AgentSpec, &HostInfo) -> Vec<Resource> + Send + Sync + 'static,
    ) -> Self {
        self.render = Some(Box::new(f));
        self
    }
    /// `write` fails with "disk full" for ids under `mem:/<agent>/`.
    pub fn failing_writes_for(mut self, agent: &str) -> Self {
        self.fail_write_for = Some(agent.into());
        self
    }
    /// `remove` fails with "can't remove" for ids under `mem:/<agent>/`.
    pub fn failing_removes_for(mut self, agent: &str) -> Self {
        self.fail_remove_for = Some(agent.into());
        self
    }
    pub fn arc(self) -> Arc<dyn Provider> {
        Arc::new(self)
    }
}

impl Provider for FakeProvider {
    fn name(&self) -> &str {
        &self.name
    }
    fn env(&self) -> Vec<String> {
        self.env.clone()
    }
    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }
    fn unmanaged_fix(&self, _agent: &AgentSpec, _resource: &Resource) -> Result<Option<String>> {
        Ok(self.unmanaged_fix.clone())
    }
    fn starter(&self) -> Option<Starter> {
        self.starter.clone()
    }
    fn gateway_name(&self, _agent: &str) -> Result<Option<String>> {
        if self.failing.as_deref() == Some("gateway_name") {
            return Err(Error::Message("the gateway is gone".into()));
        }
        Ok(self.gateway_name.clone())
    }
    fn gateway_hint(&self, _agent: &str, _action: ChangeAction) -> Result<Option<String>> {
        if self.failing.as_deref() == Some("gateway_hint") {
            return Err(Error::Message("the gateway is gone".into()));
        }
        Ok(self.gateway_hint.clone())
    }
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        if let Some(names) = &self.materialized {
            return names.clone();
        }
        if !self.materializes {
            return Vec::new();
        }
        agent
            .channels
            .iter()
            .flat_map(|c| c.secret_vars())
            .map(str::to_string)
            .collect()
    }
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        self.check.as_ref().map_or_else(Vec::new, |f| f(agent))
    }
    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        if let Some(f) = &self.render {
            return Ok(f(agent, host));
        }
        let mut resources = vec![Resource {
            channel: None,
            id: format!("mem:/{}/role", agent.name),
            label: "role".into(),
            content: agent.role.clone(),
            uploads: Vec::new(),
        }];
        for skill in &agent.skills {
            resources.push(Resource {
                channel: None,
                id: format!("mem:/{}/skills/{}", agent.name, skill.name),
                label: format!("skills/{}", skill.name),
                content: skill.files.iter().map(|f| f.content.as_str()).collect(),
                uploads: Vec::new(),
            });
        }
        for channel in &agent.channels {
            let content = channel
                .secret_vars()
                .iter()
                .map(|name| {
                    let value = agent.vars.get(*name).map_or("", |v| v.expose());
                    format!("{name}={value}\n")
                })
                .collect();
            resources.push(Resource {
                id: format!("mem:/{}/channels/{}", agent.name, channel.name()),
                label: format!("channels/{}", channel.name()),
                content,
                channel: Some(channel.name().to_string()),
                uploads: Vec::new(),
            });
        }
        Ok(resources)
    }
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        Ok(self
            .inspect
            .as_ref()
            .map_or_else(Vec::new, |f| f(agent, ctx)))
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        assert!(ctx.state.is_none(), "read of {id} got a state");
        ctx.fs.read(id)
    }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        assert!(ctx.state.is_none(), "write of {} got a state", resource.id);
        if let Some(agent) = &self.fail_write_for
            && resource.id.starts_with(&format!("mem:/{agent}/"))
        {
            return Err(Error::Message("disk full".into()));
        }
        ctx.fs.write(&resource.id, &resource.content)?;
        if self.warns {
            self.warnings.lock().unwrap().push(Diagnostic::warning(
                "fake/wrote",
                format!("wrote {}", resource.id),
            ));
        }
        Ok(())
    }
    fn take_warnings(&self) -> Vec<Diagnostic> {
        std::mem::take(&mut *self.warnings.lock().unwrap())
    }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        assert!(ctx.state.is_none(), "remove of {id} got a state");
        if let Some(agent) = &self.fail_remove_for
            && id.starts_with(&format!("mem:/{agent}/"))
        {
            return Err(Error::Message("can't remove".into()));
        }
        ctx.fs.remove(id, None)
    }
}

pub struct FakeResolver(Vec<Arc<dyn Provider>>, escadre_core::Registry);

/// Resolves exactly these providers; they are also the built-ins.
pub fn resolver(providers: impl IntoIterator<Item = Arc<dyn Provider>>) -> FakeResolver {
    FakeResolver(
        providers.into_iter().collect(),
        escadre_core::Registry::new(),
    )
}

impl FakeResolver {
    /// Registers `service`, so its provider is an API provider.
    pub fn with_api(mut self, service: escadre_core::ApiService) -> FakeResolver {
        self.1.register_api(service);
        self
    }
}

impl ProviderResolver for FakeResolver {
    fn builtins(&self) -> Vec<String> {
        self.0.iter().map(|p| p.name().to_string()).collect()
    }
    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
        Ok(self.0.iter().find(|p| p.name() == name).cloned())
    }
    fn api_service(&self, provider: &str) -> Option<escadre_core::ApiService> {
        self.1.service(provider)
    }
}

/// The API service of the `cloud` provider in core tests.
pub const CLOUD: escadre_core::ApiService = escadre_core::ApiService {
    provider: "cloud",
    base_url: "https://api.cloud.test",
    base_url_env: "ESCADRE_CLOUD_BASE_URL",
    key_env: "CLOUD_API_KEY",
    auth: escadre_core::ApiAuth::Bearer,
    routes: &["/v1/docs"],
};

/// `fake` named `cloud`, rendering one resource `cloud://agents/<agent>` (label
/// `agents/<agent>`) whose content is the role. Register `CLOUD` to make it an API provider.
pub fn cloud() -> FakeProvider {
    fake().named("cloud").with_host_render(|a, host| {
        assert_eq!(host, &HostInfo::default(), "an account has no host");
        vec![Resource {
            id: format!("cloud://agents/{}", a.name),
            label: format!("agents/{}", a.name),
            content: a.role.clone(),
            channel: None,
            uploads: Vec::new(),
        }]
    })
}

/// The host `ctx_for` describes: home `/home/test`, empty environment.
pub fn test_host() -> HostInfo {
    HostInfo {
        home: "/home/test".into(),
        env: BTreeMap::new(),
    }
}

/// A context with a fake home and an empty environment.
pub fn ctx_for(fs: &dyn FileSystem) -> ProviderContext<'_> {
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

use escadre_core::{AgentState, ResolvedAgent, ResourceState, RightsState, State, hash_content};
use escadre_provider::Rights;

/// An agent named `name` for the `fake` provider, role `"Review.\n"`, nothing else.
pub fn spec(name: &str) -> AgentSpec {
    AgentSpec {
        name: name.into(),
        provider: "fake".into(),
        model: None,
        workspace: None,
        role: "Review.\n".into(),
        skills: vec![],
        tools: vec![],
        rights: Rights::default(),
        budget: None,
        ..Default::default()
    }
}

/// `spec` resolved with `provider`, its resources rendered.
pub fn resolved(spec: AgentSpec, provider: &Arc<dyn Provider>) -> ResolvedAgent {
    let resources = provider.render(&spec, &test_host()).unwrap();
    ResolvedAgent {
        materialized: Vec::new(),
        spec,
        provider: provider.clone(),
        resources,
        target: None,
        owner: None,
        audience: Default::default(),
    }
}

/// Writes every resource of `agents` into `fs` (without recording ops) and returns the matching state.
pub fn state_for(agents: &[ResolvedAgent], fs: &MemoryFs) -> State {
    let mut state = State::empty();
    for agent in agents {
        let mut resources = indexmap::IndexMap::new();
        for r in &agent.resources {
            fs.set(&r.id, &r.content);
            resources.insert(
                r.id.clone(),
                ResourceState {
                    label: r.label.clone(),
                    host: None,
                    user: None,
                    port: None,
                    hash: hash_content(&r.content),
                    ..Default::default()
                },
            );
        }
        state.agents.insert(
            agent.spec.name.clone(),
            AgentState {
                provider: agent.spec.provider.clone(),
                target: None,
                rights: RightsState::from_rights(&agent.spec.rights),
                resources,
                retiring: None,
                ..Default::default()
            },
        );
    }
    state
}

/// `fake` and `fake2`, which renders only `mem2:/<agent>/role`.
pub fn fakes() -> (Arc<dyn Provider>, Arc<dyn Provider>) {
    let fake2 = fake().named("fake2").with_render(|a| {
        vec![Resource {
            channel: None,
            id: format!("mem2:/{}/role", a.name),
            label: "role".into(),
            content: a.role.clone(),
            uploads: Vec::new(),
        }]
    });
    (fake().arc(), fake2.arc())
}

/// Named `fake`, rendering only `mem:<workspace>/role` (the role), so the id depends on the
/// workspace and not on the agent's name.
pub fn by_workspace() -> Arc<dyn Provider> {
    fake()
        .with_render(|a| {
            vec![Resource {
                channel: None,
                id: format!("mem:{}/role", a.workspace.as_deref().unwrap_or("")),
                label: "role".into(),
                content: a.role.clone(),
                uploads: Vec::new(),
            }]
        })
        .arc()
}

/// `spec(name)` with `workspace` and `role`.
pub fn spec_in(name: &str, workspace: &str, role: &str) -> AgentSpec {
    AgentSpec {
        workspace: Some(workspace.into()),
        role: role.into(),
        ..spec(name)
    }
}

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use escadre_core::{Hosts, ResolvedTarget, SshOutput, SshRunner};

/// `Hosts` over one in-memory `fs`, so operations on every host show up in one `ops()` list. This
/// machine is `ctx_for(&fs)`; each remote host `<key>` has home `/home/<key>` and an empty
/// environment unless `with_env` sets one. `down.internal` is unreachable; any other host not given to `new` is unknown.
pub struct MemoryHosts {
    pub fs: MemoryFs,
    hosts: Vec<String>,
    env: Vec<(String, String, String)>,
}

impl MemoryHosts {
    pub fn new(hosts: &[&str]) -> MemoryHosts {
        MemoryHosts {
            fs: MemoryFs::new(),
            hosts: hosts.iter().map(|h| h.to_string()).collect(),
            env: Vec::new(),
        }
    }
    /// Sets `key` to `value` in `host`'s environment.
    pub fn with_env(mut self, host: &str, key: &str, value: &str) -> MemoryHosts {
        self.env.push((host.into(), key.into(), value.into()));
        self
    }
}

/// Like a real host, a remote `env` holds only the `env_keys` its environment sets, and
/// `env_present` the presence keys it sets.
impl Hosts for MemoryHosts {
    fn context(
        &self,
        host: Option<&str>,
        env_keys: &[String],
        presence_keys: &[String],
    ) -> escadre_provider::Result<ProviderContext<'_>> {
        let Some(key) = host else {
            return Ok(ctx_for(&self.fs));
        };
        if key == "down.internal" {
            return Err(Diagnostic::error(
                "ssh/unreachable",
                "can't reach down.internal: ssh: connect to host down.internal port 22: Connection refused",
            )
            .with_fix("check that ssh down.internal works without a password prompt")
            .with_host(key)
            .into());
        }
        if !self.hosts.iter().any(|h| h == key) {
            return Err(Error::Message(format!("{key} isn't a known host")));
        }
        let env: BTreeMap<String, String> = self
            .env
            .iter()
            .filter(|(h, _, _)| h == key)
            .map(|(_, k, v)| (k.clone(), v.clone()))
            .collect();
        Ok(ProviderContext {
            fs: &self.fs,
            home: format!("/home/{key}"),
            env_present: presence_keys
                .iter()
                .filter(|k| env.contains_key(*k))
                .cloned()
                .collect(),
            env: env
                .into_iter()
                .filter(|(k, _)| env_keys.contains(k))
                .collect(),
            http: None,
            account: None,
            system_root: "/".into(),
            state: None,
        })
    }
}

/// Target `name` with these bare hosts.
pub fn target(name: &str, hosts: &[&str]) -> ResolvedTarget {
    ResolvedTarget {
        name: name.into(),
        hosts: hosts
            .iter()
            .map(|h| escadre_core::Host::new(h, None, None, None))
            .collect(),
        api_key: None,
    }
}

/// `fake`, rendering one resource `mem:<workspace>/role` (label `role`) from the agent's workspace.
pub fn in_workspace() -> Arc<dyn Provider> {
    fake()
        .with_render(|a| {
            vec![Resource {
                channel: None,
                id: format!("mem:{}/role", a.workspace.clone().unwrap_or_default()),
                label: "role".into(),
                content: a.role.clone(),
                uploads: Vec::new(),
            }]
        })
        .arc()
}

/// `name` on `target`, workspace `~/agents/<name>`, for `provider`; resources render per host.
pub fn on_target(
    name: &str,
    target: ResolvedTarget,
    provider: &Arc<dyn Provider>,
) -> ResolvedAgent {
    let mut spec = spec(name);
    spec.workspace = Some(format!("~/agents/{name}"));
    ResolvedAgent {
        materialized: Vec::new(),
        spec,
        provider: provider.clone(),
        resources: Vec::new(),
        target: Some(target),
        owner: None,
        audience: Default::default(),
    }
}

/// `<root>/<host>/home`: a host's home for `FakeSsh`.
pub fn home_of(root: &Path, host: &str) -> PathBuf {
    root.join(host).join("home")
}

/// An `SshRunner` that drops the ssh options and runs the command with `sh -c` in the host's
/// home (`home_of`), which is also its `HOME` (M2 spec §7). `down.internal` is unreachable.
pub struct FakeSsh {
    root: PathBuf,
    env: Vec<(String, String, String)>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl FakeSsh {
    pub fn new(root: &Path) -> FakeSsh {
        FakeSsh {
            root: root.to_path_buf(),
            env: Vec::new(),
            calls: Mutex::new(Vec::new()),
        }
    }

    /// Sets `key` to `value` in `host`'s environment.
    pub fn with_env(mut self, host: &str, key: &str, value: &str) -> FakeSsh {
        self.env.push((host.into(), key.into(), value.into()));
        self
    }

    /// The arguments of every invocation so far.
    pub fn calls(&self) -> Vec<Vec<String>> {
        self.calls.lock().unwrap().clone()
    }
}

impl SshRunner for FakeSsh {
    fn run(&self, args: &[String], input: Option<&str>) -> SshOutput {
        self.calls.lock().unwrap().push(args.to_vec());
        let dashes = args.iter().position(|a| a == "--").unwrap();
        let host = &args[dashes + 1];
        if host == "down.internal" {
            return SshOutput {
                code: 255,
                stdout: String::new(),
                stderr: "ssh: connect to host down.internal port 22: Connection refused\n".into(),
            };
        }
        let home = home_of(&self.root, host);
        std::fs::create_dir_all(&home).unwrap();
        let mut child = Command::new("sh")
            .arg("-c")
            .arg(args.last().unwrap())
            .current_dir(&home)
            .env_clear()
            // Only system tools, so a real tool installed elsewhere is never found.
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &home)
            .envs(
                self.env
                    .iter()
                    .filter(|(h, _, _)| h == host)
                    .map(|(_, k, v)| (k, v)),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        // A script that fails before it reads its input closes the pipe first, as the real
        // runner allows: what it printed is the result, not the broken pipe.
        let _ = stdin.write_all(input.unwrap_or_default().as_bytes());
        drop(stdin);
        let out = child.wait_with_output().unwrap();
        SshOutput {
            code: out.status.code().unwrap_or(255),
            stdout: String::from_utf8(out.stdout).unwrap(),
            stderr: String::from_utf8(out.stderr).unwrap(),
        }
    }
}
