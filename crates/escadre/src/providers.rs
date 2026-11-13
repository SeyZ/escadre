use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Once};

use escadre_claude_code::ClaudeCode;
use escadre_claude_managed_agents::ClaudeManagedAgents;
use escadre_codex::Codex;
use escadre_core::{ApiAuth, ApiService, ProviderResolver, Registry, is_name};
use escadre_hermes::Hermes;
use escadre_openclaw::OpenClaw;
use escadre_provider::plugin::{ExternalProvider, SpawnError, StderrSink};
use escadre_provider::{
    AgentSpec, Capabilities, ChangeAction, ChannelTypeSupport, Diagnostic, Error, HostInfo,
    Location, PathSegment, Provider, ProviderContext, Resource, Result, Support,
};

use crate::mask::Masker;

/// What resolving a name gave, kept so each plugin starts at most once.
type Outcome = Result<Option<Arc<dyn Provider>>>;

/// The API of `claude-managed-agents` (M6 spec §3.1): where its keys go, and only there.
pub const CLAUDE_MANAGED_AGENTS: ApiService = ApiService {
    provider: "claude-managed-agents",
    base_url: "https://api.anthropic.com",
    base_url_env: "ESCADRE_ANTHROPIC_BASE_URL",
    key_env: "ANTHROPIC_API_KEY",
    auth: ApiAuth::Bearer,
    routes: &["/v1/agents", "/v1/skills"],
};

/// The API services of the built-in providers (M6 spec §3.1). Only this CLI registers them, so
/// no plugin can choose the URL a key is sent to or which variable is sent.
pub fn registry() -> Registry {
    let mut registry = Registry::new();
    registry.register_api(CLAUDE_MANAGED_AGENTS);
    registry
}

/// Built-in providers first, then `escadre-provider-<name>` executables on `PATH`, each started at most once.
pub struct Providers<'a> {
    builtins: Vec<Arc<dyn Provider>>,
    /// The API services of `builtins`, from `registry`.
    registry: Registry,
    path: Option<OsString>,
    started: Mutex<HashMap<String, Outcome>>,
    /// Where plugins' stderr lines go.
    stderr: StderrSink,
    /// What plugins' words are masked with.
    masker: Masker,
    /// Every value Escadre could know, given to `masker` right before the first plugin starts,
    /// and never read when none does.
    known: Box<dyn Fn() -> Vec<(String, String)> + 'a>,
    knows: Once,
}

impl<'a> Providers<'a> {
    pub fn new(
        path: Option<OsString>,
        stderr: StderrSink,
        masker: Masker,
        known: Box<dyn Fn() -> Vec<(String, String)> + 'a>,
    ) -> Self {
        Providers {
            builtins: vec![
                Arc::new(ClaudeCode),
                Arc::new(Codex),
                Arc::new(OpenClaw),
                Arc::new(Hermes),
                Arc::new(ClaudeManagedAgents::default()),
            ],
            registry: registry(),
            path,
            started: Mutex::new(HashMap::new()),
            stderr,
            masker,
            known,
            knows: Once::new(),
        }
    }
}

impl ProviderResolver for Providers<'_> {
    fn builtins(&self) -> Vec<String> {
        self.builtins.iter().map(|p| p.name().to_string()).collect()
    }

    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
        if let Some(builtin) = self.builtins.iter().find(|p| p.name() == name) {
            return Ok(Some(builtin.clone()));
        }
        let mut started = self
            .started
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(outcome) = started.get(name) {
            return outcome.clone();
        }
        let outcome = match find_plugin(name, self.path.as_deref()) {
            Some(program) => {
                self.knows
                    .call_once(|| self.masker.add_known(&(self.known)()));
                let masker = self.masker.clone();
                ExternalProvider::spawn(name, &program, self.path.as_deref(), self.stderr.clone())
                    .map(|plugin| Some(Arc::new(Masked { plugin, masker }) as Arc<dyn Provider>))
                    .map_err(|error| match error {
                        // Escadre's own words about a program that never ran.
                        SpawnError::Start(error) => error,
                        SpawnError::Handshake(error) => masked_error(&self.masker, error),
                    })
            }
            None => Ok(None),
        };
        started.insert(name.to_string(), outcome.clone());
        outcome
    }

    fn api_service(&self, provider: &str) -> Option<ApiService> {
        self.registry.service(provider)
    }
}

/// A plugin whose words reach Escadre masked with every value it knows (M4 spec §2.4): every
/// string it gives Escadre to print. Never its ids or contents, which Escadre uses.
struct Masked {
    plugin: ExternalProvider,
    masker: Masker,
}

impl Masked {
    fn words(&self, text: &str) -> String {
        self.masker.apply_to_plugin_output(text)
    }

    /// `text` as it is when it's one of Escadre's own names (`own`), else masked like any word.
    fn unless_own(&self, text: String, own: bool) -> String {
        if own { text } else { self.words(&text) }
    }

    fn diagnostics(&self, found: Vec<Diagnostic>) -> Vec<Diagnostic> {
        found
            .into_iter()
            .map(|d| masked_diagnostic(&self.masker, d))
            .collect()
    }

    fn result<T>(&self, result: Result<T>) -> Result<T> {
        result.map_err(|error| masked_error(&self.masker, error))
    }

    fn text(&self, result: Result<Option<String>>) -> Result<Option<String>> {
        self.result(result).map(|text| text.map(|t| self.words(&t)))
    }
}

/// `d` with every field Escadre prints masked. Taken apart field by field, so a new one can't be
/// left out.
fn masked_diagnostic(masker: &Masker, d: Diagnostic) -> Diagnostic {
    let words = |text: String| masker.apply_to_plugin_output(&text);
    let Diagnostic {
        severity,
        code,
        message,
        fix,
        agent,
        host,
        path,
        location,
    } = d;
    let path = path
        .into_iter()
        .map(|segment| match segment {
            PathSegment::Key(key) => PathSegment::Key(words(key)),
            PathSegment::Index(index) => PathSegment::Index(index),
        })
        .collect();
    let location = location.map(|Location { file, line, col }| Location {
        file: words(file),
        line,
        col,
    });
    Diagnostic {
        severity,
        code: words(code),
        message: words(message),
        fix: fix.map(words),
        agent: agent.map(words),
        host: host.map(words),
        path,
        location,
    }
}

fn masked_error(masker: &Masker, error: Error) -> Error {
    match error {
        Error::Diagnostic(d) => Error::Diagnostic(Box::new(masked_diagnostic(masker, *d))),
        Error::Message(message) => Error::Message(masker.apply_to_plugin_output(&message)),
    }
}

impl Provider for Masked {
    fn name(&self) -> &str {
        self.plugin.name()
    }
    fn env(&self) -> Vec<String> {
        self.plugin.env()
    }
    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        self.diagnostics(self.plugin.check(agent))
    }
    /// Labels are printed, and so is a channel the agent doesn't listen to (in Escadre's error
    /// about it); ids, contents and the agent's own channels are Escadre's to use, never masked.
    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        let resources = self.result(self.plugin.render(agent, host))?;
        let listened = |channel: &str| agent.channels.iter().any(|c| c.name() == channel);
        Ok(resources
            .into_iter()
            .map(|resource| {
                let channel = resource.channel.map(|channel| {
                    let own = listened(&channel);
                    self.unless_own(channel, own)
                });
                Resource {
                    label: self.words(&resource.label),
                    channel,
                    ..resource
                }
            })
            .collect())
    }
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        self.result(self.plugin.inspect(agent, ctx))
            .map(|found| self.diagnostics(found))
    }
    fn owns(&self, id: &str) -> bool {
        self.plugin.owns(id)
    }
    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        self.result(self.plugin.read(id, ctx))
    }
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        self.result(self.plugin.write(resource, ctx))
    }
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        self.result(self.plugin.remove(id, ctx))
    }
    /// The noun phrase of each experimental feature is printed in its warning.
    fn capabilities(&self) -> Capabilities {
        let mut capabilities = self.plugin.capabilities();
        let types = capabilities.channels.iter_mut().flat_map(|c| &mut c.types);
        for ChannelTypeSupport {
            kind: _,
            listen,
            places,
            users,
            dm_only,
        } in types
        {
            for support in [listen, places, users, dm_only] {
                if let Support::Experimental { feature } = support {
                    *feature = self.words(feature);
                }
            }
        }
        capabilities
    }
    /// A name the agent doesn't reference is printed in Escadre's error about it; the agent's own
    /// names are Escadre's to use, never masked.
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        let referenced = agent.referenced_variables();
        self.plugin
            .materializes(agent)
            .into_iter()
            .map(|name| {
                let own = referenced.contains(&name);
                self.unless_own(name, own)
            })
            .collect()
    }
    fn env_presence(&self) -> Vec<String> {
        self.plugin.env_presence()
    }
    fn gateway_name(&self, agent: &str) -> Result<Option<String>> {
        self.text(self.plugin.gateway_name(agent))
    }
    fn gateway_hint(&self, agent: &str, action: ChangeAction) -> Result<Option<String>> {
        self.text(self.plugin.gateway_hint(agent, action))
    }
    fn unmanaged_fix(&self, agent: &AgentSpec, resource: &Resource) -> Result<Option<String>> {
        self.text(self.plugin.unmanaged_fix(agent, resource))
    }
    fn apply_note(
        &self,
        agent: &str,
        action: ChangeAction,
        ctx: &ProviderContext,
    ) -> Result<Option<String>> {
        self.text(self.plugin.apply_note(agent, action, ctx))
    }
    fn take_warnings(&self) -> Vec<Diagnostic> {
        self.diagnostics(self.plugin.take_warnings())
    }
}

/// `escadre-provider-<name>` in the first `PATH` directory that has it as an executable file.
/// Names that aren't valid provider names are never looked up.
fn find_plugin(name: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    if !is_name(name) {
        return None;
    }
    let file = format!("escadre-provider-{name}");
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(&file))
        .find(|candidate| is_executable(candidate))
}

#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn looks_up_valid_names_on_path_only() {
        let dir = tempfile::TempDir::new().unwrap();
        let plugin = dir.path().join("escadre-provider-acme");
        std::fs::write(&plugin, "#!/bin/sh\n").unwrap();
        let path = Some(dir.path().as_os_str());
        assert_eq!(find_plugin("acme", path), None, "not executable yet");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(find_plugin("acme", path), Some(plugin));
        }
        assert_eq!(find_plugin("../acme", path), None);
        assert_eq!(find_plugin("acme", None), None);
        let long = "a".repeat(64);
        assert_eq!(find_plugin(&long, path), None, "64 characters");
    }

    #[test]
    fn skips_relative_path_entries() {
        let relative = std::path::PathBuf::from("relative");
        let path = std::ffi::OsString::from(relative);
        assert_eq!(find_plugin("fake", Some(&path)), None, "relative path");
        let empty = std::ffi::OsString::from(":");
        assert_eq!(find_plugin("fake", Some(&empty)), None, "empty entry");
    }

    #[test]
    fn masks_the_notes_and_warnings_a_plugin_gives() {
        let leaked = "docs-canary-77bb22";
        let answers = [
            r#"{"jsonrpc":"2.0","id":1,"result":{"name":"leaky","protocol":1}}"#.to_string(),
            format!(r#"{{"jsonrpc":"2.0","id":2,"result":{{"note":"ready with {leaked}"}}}}"#),
            format!(
                r#"{{"jsonrpc":"2.0","id":3,"result":{{"diagnostics":[{{"severity":"warning","code":"leaky/{leaked}","message":"kept {leaked}","fix":"drop {leaked}","agent":"ag-{leaked}"}}]}}}}"#
            ),
        ];
        let input = std::io::Cursor::new(answers.map(|line| line + "\n").concat().into_bytes());
        let plugin =
            ExternalProvider::connect("leaky", Box::new(input), Box::new(std::io::sink())).unwrap();
        let masker = Masker::default();
        masker.add_known(&[("DOCS_TOKEN".into(), leaked.into())]);
        let masked = Masked { plugin, masker };
        let fs = escadre_provider::testing::MemoryFs::new();
        let ctx = ProviderContext {
            fs: &fs,
            home: String::new(),
            env: Default::default(),
            env_present: Default::default(),
            http: None,
            account: None,
        };
        assert_eq!(
            masked.apply_note("a", ChangeAction::Create, &ctx),
            Ok(Some("ready with ${DOCS_TOKEN}".into()))
        );
        assert_eq!(
            masked.take_warnings(),
            [
                Diagnostic::warning("leaky/${DOCS_TOKEN}", "kept ${DOCS_TOKEN}")
                    .with_fix("drop ${DOCS_TOKEN}")
                    .with_agent("ag-${DOCS_TOKEN}")
            ]
        );
    }

    #[test]
    fn sends_account_requests_only_to_the_agent_and_skill_routes() {
        use escadre_core::{AccountTransport, ApiClient, ThreadSleeper};
        use escadre_provider::Secret;
        use escadre_provider::http::{HttpRequest, HttpResponse, HttpTransport, Method};

        /// Answers every request with `200`, and keeps the urls it got.
        #[derive(Clone, Default)]
        struct Seen(Arc<Mutex<Vec<String>>>);

        impl ApiClient for Seen {
            fn exchange(
                &self,
                _method: Method,
                url: &str,
                _headers: &[(String, String)],
                _body: &[u8],
            ) -> std::result::Result<HttpResponse, String> {
                self.0.lock().unwrap().push(url.into());
                Ok(HttpResponse {
                    status: 200,
                    headers: Vec::new(),
                    body: b"{}".to_vec(),
                })
            }
        }

        let seen = Seen::default();
        let transport = AccountTransport::new(
            CLAUDE_MANAGED_AGENTS,
            "http://127.0.0.1:9".into(),
            Secret::new("sk-ant-test-canary-41d0".into()),
            Box::new(seen.clone()),
            Arc::new(ThreadSleeper),
        );
        let send = |path: &str| {
            let request = HttpRequest {
                method: Method::Get,
                path: path.into(),
                query: Vec::new(),
                headers: Vec::new(),
                body: Vec::new(),
            };
            transport.send(&request).map(|response| response.status)
        };
        let routes = [
            "/v1/agents",
            "/v1/agents/agent_01/archive",
            "/v1/skills",
            "/v1/skills/skill_01",
        ];
        for path in routes {
            assert_eq!(send(path), Ok(200), "{path}");
        }
        let refused = Err(Error::from(Diagnostic::error(
            "provider/bad-request",
            "claude-managed-agents sent a request Escadre won't forward",
        )));
        for path in [
            "/",
            "/v1",
            "/v1/",
            "/v1/vaults",
            "/v1/sessions/sesn_01",
            "/v1/agentsx",
            "/v1/skills-x",
            "/v2/agents",
            "/V1/agents",
            "/v1/agents/../vaults/vlt_01",
            "/v1/skills/./skill_01",
            "/v1/agents/..",
            "/v1/agents/%2e%2e/vaults",
            "/v1/skills/%2E/skill_01",
            // Encoded or other separators a server or gateway could resolve.
            "/v1/agents/%2e%2e%2fvaults",
            "/v1/agents/..%2f..%2fvaults",
            "/v1/agents/%2E%2e%2F..%2Fvaults",
            "/v1/agents/%2e%2e%5cvaults",
            "/v1/agents/..\\vaults",
            "/v1/agents/..;/vaults",
            "/v1/agents/%252e%252e/vaults",
            "/v1/agents/agent%00",
            "/v1/agents/agent\0",
            "/v1/agents/agent 01",
            "/v1/agents/\u{e9}",
        ] {
            assert_eq!(send(path), refused, "{path:?}");
        }
        let sent: Vec<String> = routes
            .iter()
            .map(|path| format!("http://127.0.0.1:9{path}"))
            .collect();
        assert_eq!(*seen.0.lock().unwrap(), sent, "nothing else was sent");
    }
}
