use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::{
    AgentSpec, Budget, ChannelSpec, ChannelSupport, Diagnostic, HostInfo, PathSegment, Provider,
    Resource, Result, Rights, Secret, SkillFile, SkillSpec, Sources, ToolSpec,
};
use indexmap::IndexMap;

use crate::api::{ApiService, agent_account};
use crate::channels::{capability_diagnostics, check_channel, shared_variables};
use crate::grammar::{
    RESERVED_TOOL_NAMES, VariableForm, is_name, malformed_variable, parse_budget, variable_form,
};
use crate::load::{LoadedConfig, RawAgent, RawTarget, RawTool, dotted};
use crate::paths::{normalize, resolve_path};
use crate::rights::parse_right;
use crate::targets::{BadHost, Host, ResolvedTarget, parse_host};
use crate::team::{self, Audience};

/// Finds providers by name: built-ins first, then community providers.
pub trait ProviderResolver {
    /// The built-in names, listed in the `provider/unknown` fix.
    fn builtins(&self) -> Vec<String>;
    /// `Ok(None)` when no provider has this name.
    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>>;
    /// A provider a state record names, when `recorded`, else `resolve`'s (DECISIONS 154 (a)):
    /// with shared state, only a built-in or a plugin `escadre.yaml` declares, so a state file
    /// can't start a program the config never names. `resolve` unless overridden.
    fn resolve_recorded(&self, name: &str, recorded: bool) -> Result<Option<Arc<dyn Provider>>> {
        let _ = recorded;
        self.resolve(name)
    }
    /// The API service the CLI registered for `provider` (M6 spec §3.1); `None` for every
    /// provider that runs on a machine, plugins included.
    fn api_service(&self, _provider: &str) -> Option<ApiService> {
        None
    }
}

pub struct ResolvedAgent {
    /// For an agent on a target with hosts, `workspace` is as written (`/...` or `~/...`) until
    /// plan time.
    /// `vars` holds a placeholder for each materialized name.
    pub spec: AgentSpec,
    pub provider: Arc<dyn Provider>,
    /// `provider.render(&spec, host)` for a local agent, with this machine's `host`, or for an
    /// agent in a provider account, with `HostInfo::default()`: the placeholder render. Empty for
    /// an agent on a target with hosts, which is rendered per host at plan time, and for every
    /// agent resolved with `Render::No`.
    pub resources: Vec<Resource>,
    /// The target the agent runs on; `None` for this machine, or for an agent on an API provider,
    /// its provider's default account.
    pub target: Option<ResolvedTarget>,
    /// What `provider.materializes` returned: the variables whose values it writes, in order.
    pub materialized: Vec<String>,
    /// M9: `owner` as written; `None` when the agent has none.
    pub owner: Option<String>,
    /// M9: `audience`, `shared` unless the agent says `private`.
    pub audience: Audience,
}

impl ResolvedAgent {
    /// `spec` with each materialized variable set to `values[name]`, or left a placeholder.
    pub fn spec_with(&self, values: &std::collections::BTreeMap<String, String>) -> AgentSpec {
        let mut spec = self.spec.clone();
        for name in &self.materialized {
            if let Some(value) = values.get(name) {
                spec.vars.insert(name.clone(), Secret::new(value.clone()));
            }
        }
        spec
    }
}

pub struct Resolution {
    /// Agents whose own checks passed, in config order.
    pub agents: Vec<ResolvedAgent>,
    /// Targets whose checks passed, in config order.
    pub targets: Vec<ResolvedTarget>,
    /// Channels whose checks passed, in config order.
    pub channels: Vec<ChannelSpec>,
    /// The core's channel checks (M4 spec §3), by location. Any error here means the caller must stop.
    pub channel_diagnostics: Vec<Diagnostic>,
    /// Everything else. Any error here means the caller must stop.
    pub diagnostics: Vec<Diagnostic>,
}

impl Resolution {
    /// The order diagnostics are shown in: the core's channel checks by location, then the rest.
    pub fn all_diagnostics(&self) -> Vec<Diagnostic> {
        let mut all = by_location(self.channel_diagnostics.clone());
        all.extend(self.diagnostics.iter().cloned());
        all
    }
}

/// The core's channel and secret diagnostics in the order `plan` and `apply` show them (M4 spec
/// §3): those in `config_file` by line and column, then those in other files (`.env`), then
/// unlocated ones, each group keeping emission order.
pub fn core_order(mut diagnostics: Vec<Diagnostic>, config_file: &str) -> Vec<Diagnostic> {
    diagnostics.sort_by_key(|d| match &d.location {
        Some(at) => (u8::from(at.file != config_file), at.line, at.col),
        None => (2, 0, 0),
    });
    diagnostics
}

/// Sorted by line, then column, unlocated ones last, each group keeping emission order.
pub fn by_location(mut diagnostics: Vec<Diagnostic>) -> Vec<Diagnostic> {
    diagnostics.sort_by_key(|d| match &d.location {
        Some(at) => (0, at.line, at.col),
        None => (1, 0, 0),
    });
    diagnostics
}

/// Whether resolving renders the agents that don't run on a target with hosts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Render {
    /// Each local agent's and API agent's placeholder render, as `plan` and `apply` use it.
    Yes,
    /// None (M9 spec §6.2): `plan --offline` never calls a provider's `render`, so it also skips
    /// the checks that need one (`resource/duplicate`, `provider/bad-channel-resource`).
    No,
}

/// Checks the config and builds each agent's spec. `host` is this machine: `~/` expands against
/// its home, and local agents render for it, seeing only the variables their provider declares.
/// Agents in a provider account render for a host with neither home nor environment.
pub fn resolve_config(
    config: &LoadedConfig,
    providers: &dyn ProviderResolver,
    host: &HostInfo,
) -> Resolution {
    resolve_config_with(config, providers, host, Render::Yes)
}

/// `resolve_config`, rendering only with `Render::Yes`. With `Render::No` every agent comes back
/// without resources, and no provider's `render` is called.
pub fn resolve_config_with(
    config: &LoadedConfig,
    providers: &dyn ProviderResolver,
    host: &HostInfo,
    render: Render,
) -> Resolution {
    let home = host.home.as_str();
    let channel_builtins: Vec<(String, ChannelSupport)> = providers
        .builtins()
        .into_iter()
        .filter_map(|name| {
            let channels = providers
                .resolve(&name)
                .ok()
                .flatten()?
                .capabilities()
                .channels?;
            Some((name, channels))
        })
        .collect();
    let mut r = Resolver {
        config,
        diagnostics: Vec::new(),
        channel_diagnostics: Vec::new(),
        channels: IndexMap::new(),
        with_channels: channel_builtins
            .iter()
            .map(|(name, _)| name.clone())
            .collect(),
        channel_builtins,
        key_owners: Vec::new(),
        render,
    };
    r.push_all(team::state_diagnostics(config.raw.state.as_ref()));
    let mut targets = Vec::new();
    for (name, target) in &config.raw.targets {
        if let Some(target) = r.target(name, target, home, &targets, providers) {
            targets.push(target);
        }
    }
    let mut valid_tools: HashSet<&str> = HashSet::new();
    for (name, _) in &config.raw.tools {
        if r.check_tool(name) {
            valid_tools.insert(name.as_str());
        }
    }
    r.check_channels();
    let bad_listens = r.check_listens();
    for (d, located_at) in team::people_diagnostics(&config.raw) {
        let location = r.config.locate(&located_at);
        r.diagnostics.push(d.with_location(location));
    }
    let mut agents = Vec::new();
    for (name, raw) in &config.raw.agents {
        if let Some(agent) = r.agent(name, raw, &valid_tools, &targets, providers, host)
            && !bad_listens.contains(name)
        {
            agents.push(agent);
        }
    }
    r.duplicate_resources(&agents);
    Resolution {
        agents,
        targets,
        channels: r.channels.into_values().collect(),
        channel_diagnostics: by_location(r.channel_diagnostics),
        diagnostics: r.diagnostics,
    }
}

struct Resolver<'a> {
    config: &'a LoadedConfig,
    diagnostics: Vec<Diagnostic>,
    channel_diagnostics: Vec<Diagnostic>,
    /// Channels whose own checks passed.
    channels: IndexMap<String, ChannelSpec>,
    /// Built-in providers that declare channels, in built-in order.
    with_channels: Vec<String>,
    /// The same, with what each supports (M9 spec §3.2's fix).
    channel_builtins: Vec<(String, ChannelSupport)>,
    /// Each API key variable in use and the provider whose agents use it first (config order).
    key_owners: Vec<(String, String)>,
    render: Render,
}

impl<'a> Resolver<'a> {
    /// Records `d` at `at`, with its location and, under `agents.<name>`, its agent.
    fn push(&mut self, d: Diagnostic, at: Vec<PathSegment>) {
        let location = self.config.locate(&at);
        let mut d = d.with_location(location);
        if let [PathSegment::Key(first), PathSegment::Key(agent), ..] = at.as_slice()
            && first == "agents"
            && d.agent.is_none()
        {
            d.agent = Some(agent.clone());
        }
        d.path = at;
        self.diagnostics.push(d);
    }

    /// Records each of `found` at its own path.
    fn push_all(&mut self, found: Vec<Diagnostic>) {
        for mut d in found {
            let at = std::mem::take(&mut d.path);
            self.push(d, at);
        }
    }

    /// Records a channel diagnostic located at its own path. Its agent stays as given.
    fn push_channel(&mut self, d: Diagnostic) {
        let location = self.config.locate(&d.path);
        self.channel_diagnostics.push(d.with_location(location));
    }

    /// Each channel's own keys, then `channel/shared-token` for variables two channels use.
    fn check_channels(&mut self) {
        let mut found = Vec::new();
        let mut valid = IndexMap::new();
        for (name, raw) in &self.config.raw.channels {
            if let Some(spec) = check_channel(name, raw, &mut found) {
                valid.insert(name.clone(), spec);
            }
        }
        let specs: Vec<&ChannelSpec> = valid.values().collect();
        let shared = shared_variables(&specs);
        let taken: HashSet<String> = shared
            .iter()
            .filter_map(|d| match d.path.get(1) {
                Some(PathSegment::Key(name)) => Some(name.clone()),
                _ => None,
            })
            .collect();
        found.extend(shared);
        valid.retain(|name, _| !taken.contains(name));
        self.channels = valid;
        for d in found {
            self.push_channel(d);
        }
    }

    /// What every agent lists under `listens`, whatever its provider: `channel/undefined`,
    /// `channel/listed-twice`, `channel/taken` and `channel/many-hosts`. Returns the agents that
    /// can't be planned because of them (a listed channel with errors included).
    fn check_listens(&mut self) -> HashSet<String> {
        let mut failed = HashSet::new();
        let mut first: HashMap<&str, &str> = HashMap::new();
        let mut found = Vec::new();
        for (agent, raw) in &self.config.raw.agents {
            let mut seen: Vec<&str> = Vec::new();
            for (i, channel) in raw.listens.iter().enumerate() {
                let path: Vec<PathSegment> = vec![
                    "agents".into(),
                    agent.as_str().into(),
                    "listens".into(),
                    i.into(),
                ];
                let d = if !self.config.raw.channels.contains_key(channel) {
                    Diagnostic::error(
                        "channel/undefined",
                        format!("channel \"{channel}\" isn't defined"),
                    )
                    .with_fix("add it under channels:")
                } else if seen.contains(&channel.as_str()) {
                    // Like tools, it's used once; report but don't block the agent.
                    found.push(
                        Diagnostic::error(
                            "channel/listed-twice",
                            format!("{agent} lists channel \"{channel}\" twice"),
                        )
                        .with_agent(agent)
                        .with_path(path),
                    );
                    continue;
                } else if let Some(earlier) = first.get(channel.as_str()) {
                    seen.push(channel);
                    Diagnostic::error(
                        "channel/taken",
                        format!("{earlier} and {agent} both listen to channel {channel}"),
                    )
                    .with_fix("keep it on one agent, so only one answers each message")
                } else {
                    seen.push(channel);
                    first.insert(channel, agent);
                    if !self.channels.contains_key(channel) {
                        // Its errors are already reported.
                        failed.insert(agent.clone());
                    }
                    continue;
                };
                failed.insert(agent.clone());
                found.push(d.with_agent(agent).with_path(path));
            }
            let on = raw.on.as_deref().filter(|on| *on != "local");
            let hosts = on
                .and_then(|on| self.config.raw.targets.get(on))
                .and_then(|t| t.hosts.as_ref())
                .map(Vec::len);
            if let (false, Some(on), Some(count @ 2..)) = (raw.listens.is_empty(), on, hosts) {
                failed.insert(agent.clone());
                found.push(
                    Diagnostic::error(
                        "channel/many-hosts",
                        format!(
                            "{agent} listens to channels, so it can run on one host only, but target {on} has {count}"
                        ),
                    )
                    .with_fix(format!("give {agent} a target with a single host"))
                    .with_agent(agent)
                    .with_path(vec!["agents".into(), agent.as_str().into(), "on".into()]),
                );
            }
        }
        for d in found {
            self.push_channel(d);
        }
        failed
    }

    fn check_tool(&mut self, name: &str) -> bool {
        let tool = &self.config.raw.tools[name];
        let path = vec!["tools".into(), name.into()];
        if !is_name(name) {
            self.push(
                Diagnostic::error(
                    "name/tool",
                    format!(
                        "tool name \"{}\" should use lowercase letters, digits and dashes",
                        name
                    ),
                ),
                path,
            );
            return false;
        }
        if RESERVED_TOOL_NAMES.contains(&name) {
            self.push(
                Diagnostic::error("name/reserved", format!("\"{}\" is a reserved name", name))
                    .with_fix("rename this tool"),
                path,
            );
            return false;
        }
        self.check_tool_transport(name, tool, &path) && self.check_tool_variables(name, tool)
    }

    /// Checks one target; `None` when it has an error.
    fn target(
        &mut self,
        name: &str,
        raw: &RawTarget,
        home: &str,
        targets: &[ResolvedTarget],
        providers: &dyn ProviderResolver,
    ) -> Option<ResolvedTarget> {
        let at = |segments: &[PathSegment]| {
            let mut p = vec!["targets".into(), name.into()];
            p.extend_from_slice(segments);
            p
        };
        if !is_name(name) {
            let message =
                format!("target name \"{name}\" should use lowercase letters, digits and dashes");
            self.push(Diagnostic::error("name/target", message), at(&[]));
            return None;
        }
        if name == "local" {
            let d = Diagnostic::error("name/reserved", "\"local\" is a reserved name")
                .with_fix("rename this target");
            self.push(d, at(&[]));
            return None;
        }
        let entries = match (&raw.hosts, &raw.api_key) {
            (Some(_), Some(_)) => {
                let d = Diagnostic::error(
                    "target/two-kinds",
                    format!("target \"{name}\" can't have both hosts and an api_key"),
                )
                .with_fix("use hosts for machines, or api_key for a provider account");
                self.push(d, at(&[]));
                return None;
            }
            (None, None) => {
                let d = Diagnostic::error(
                    "target/empty",
                    format!("target \"{name}\" needs hosts or an api_key"),
                )
                .with_fix(
                    "add hosts for machines over SSH, or api_key: ${VAR} for a provider account",
                );
                self.push(d, at(&[]));
                return None;
            }
            (None, Some(api_key)) => {
                let example = key_example(name, self.config, providers);
                return match key_variable(name, api_key, &example) {
                    Ok(variable) => Some(ResolvedTarget {
                        name: name.to_string(),
                        hosts: Vec::new(),
                        api_key: Some(variable),
                    }),
                    Err(d) => {
                        self.push(*d, at(&["api_key".into()]));
                        None
                    }
                };
            }
            (Some(entries), None) => entries,
        };
        let errors_before = self.diagnostics.len();
        if entries.is_empty() {
            let d = Diagnostic::error(
                "target/no-hosts",
                format!("target \"{name}\" needs at least one host"),
            );
            self.push(d, at(&[]));
        }
        let bad_port =
            || Diagnostic::error("target/bad-port", "port should be between 1 and 65535");
        let port = raw
            .port
            .and_then(|p| u16::try_from(p).ok())
            .filter(|p| *p >= 1);
        let bad_target_port = raw.port.is_some() && port.is_none();
        let identity = raw.identity.as_ref().map(|written| {
            resolve_path(written, &self.config.dir, home)
                .to_string_lossy()
                .into_owned()
        });
        let mut hosts: Vec<Host> = Vec::new();
        for (i, written) in entries.iter().enumerate() {
            let here = at(&["hosts".into(), i.into()]);
            let parsed = match parse_host(written) {
                Ok(parsed) => parsed,
                Err(BadHost::Malformed) => {
                    let d = Diagnostic::error(
                        "target/bad-host",
                        format!("\"{written}\" isn't a valid host"),
                    )
                    .with_fix("use host, user@host or user@host:port");
                    self.push(d, here);
                    continue;
                }
                Err(BadHost::Port) => {
                    self.push(bad_port(), here);
                    continue;
                }
            };
            let host = parsed.with_defaults(raw.user.as_deref(), port, identity.as_deref());
            // Entries that differ only by a part the target's defaults fill in reach the same account.
            let same = |h: &Host| (&h.host, &h.user, h.port) == (&host.host, &host.user, host.port);
            if hosts.iter().any(same) {
                let reached = Host::new(&host.host, host.user.as_deref(), host.port, None).key;
                let d = Diagnostic::error(
                    "target/duplicate-host",
                    format!("{reached} appears twice in target \"{name}\""),
                );
                self.push(d, here);
                continue;
            }
            // The host pool reaches a key through one connection, so every target that lists it
            // must give it the same user and port. A bad `port` is reported once, below.
            let differs =
                |h: &Host| h.user != host.user || h.port.unwrap_or(22) != host.port.unwrap_or(22);
            let conflict = targets
                .iter()
                .find(|t| {
                    !bad_target_port && t.hosts.iter().any(|h| h.key == host.key && differs(h))
                })
                .map(|t| t.name.clone());
            if let Some(earlier) = conflict {
                let d = Diagnostic::error(
                    "target/conflicting-host",
                    format!(
                        "{} is in targets {earlier} and {name} with different users or ports",
                        host.key
                    ),
                )
                .with_fix(format!(
                    "set the user and port on the host itself, for example deploy@{}:2222",
                    host.host
                ));
                self.push(d, here);
                continue;
            }
            hosts.push(host);
        }
        if bad_target_port {
            self.push(bad_port(), at(&["port".into()]));
        }
        if let (Some(written), Some(path)) = (&raw.identity, &identity)
            && !Path::new(path).is_file()
        {
            let d = Diagnostic::error(
                "target/identity-not-found",
                format!("can't find the identity file {written}"),
            )
            .with_fix(format!(
                "check identity in targets.{name}, or create the key"
            ));
            self.push(d, at(&["identity".into()]));
        }
        (self.diagnostics.len() == errors_before).then(|| ResolvedTarget {
            name: name.to_string(),
            hosts,
            api_key: None,
        })
    }

    fn check_tool_transport(&mut self, name: &str, tool: &RawTool, path: &[PathSegment]) -> bool {
        let has_command = tool.command.is_some();
        let has_url = tool.url.is_some();
        if !has_command && !has_url {
            self.push(
                Diagnostic::error(
                    "tool/no-transport",
                    format!("tool \"{}\" needs a command or a url", name),
                ),
                path.to_vec(),
            );
            return false;
        }
        if has_command && has_url {
            self.push(
                Diagnostic::error(
                    "tool/two-transports",
                    format!("tool \"{}\" can't have both a command and a url", name),
                ),
                path.to_vec(),
            );
            return false;
        }
        if has_url && (tool.args.is_some() || tool.env.is_some()) {
            self.push(
                Diagnostic::error(
                    "tool/url-options",
                    format!("tool \"{}\" uses a url, so it can't have args or env", name),
                ),
                path.to_vec(),
            );
            return false;
        }
        if has_command && tool.headers.is_some() {
            self.push(
                Diagnostic::error(
                    "tool/command-headers",
                    format!("tool \"{}\" uses a command, so it can't have headers", name),
                ),
                path.to_vec(),
            );
            return false;
        }
        true
    }

    fn check_tool_variables(&mut self, name: &str, tool: &RawTool) -> bool {
        let mut ok = true;
        // DECISIONS 104 (e): variables expand only in values, so one in an env key or a header
        // name would reach the tool as written. One error per tool and field.
        let keys = [
            (&tool.env, "env", "a key"),
            (&tool.headers, "headers", "a header name"),
        ];
        for (map, field, what) in keys {
            if map
                .as_ref()
                .is_some_and(|map| map.keys().any(|key| key.contains("${")))
            {
                self.push(
                    Diagnostic::error(
                        "tool/variable-in-name",
                        format!(
                            "tools.{name}.{field} has a variable in {what}, and Escadre expands variables only in values"
                        ),
                    )
                    .with_fix("write that key out"),
                    vec!["tools".into(), name.into(), field.into()],
                );
                ok = false;
            }
        }
        let mut check = |value: &str, path: Vec<PathSegment>| -> bool {
            if let Some(bad) = malformed_variable(value) {
                // DECISIONS 95 (b): import copies tool text here, so a secret is never quoted; the
                // reference is judged without its `${` and `}`.
                let message = match looks_secret(&bad.replace(['$', '{', '}'], " ")) {
                    true => format!("malformed variable in {} {NOT_SHOWN}", dotted(&path, "")),
                    false => format!("malformed variable \"{}\" in {}", bad, dotted(&path, "")),
                };
                self.push(
                    Diagnostic::error("tool/bad-variable", message)
                        .with_fix("use ${NAME} with uppercase letters, digits and underscores"),
                    path,
                );
                return false;
            }
            true
        };
        if let Some(command) = &tool.command {
            ok &= check(command, vec!["tools".into(), name.into(), "command".into()]);
        }
        if let Some(args) = &tool.args {
            for (i, arg) in args.iter().enumerate() {
                ok &= check(
                    arg,
                    vec!["tools".into(), name.into(), "args".into(), i.into()],
                );
            }
        }
        if let Some(env) = &tool.env {
            for (key, value) in env {
                ok &= check(
                    value,
                    vec![
                        "tools".into(),
                        name.into(),
                        "env".into(),
                        key.clone().into(),
                    ],
                );
            }
        }
        if let Some(url) = &tool.url {
            ok &= check(url, vec!["tools".into(), name.into(), "url".into()]);
        }
        if let Some(headers) = &tool.headers {
            for (key, value) in headers {
                ok &= check(
                    value,
                    vec![
                        "tools".into(),
                        name.into(),
                        "headers".into(),
                        key.clone().into(),
                    ],
                );
            }
        }
        ok
    }

    fn agent(
        &mut self,
        name: &str,
        raw: &RawAgent,
        valid_tools: &HashSet<&str>,
        targets: &[ResolvedTarget],
        providers: &dyn ProviderResolver,
        host: &HostInfo,
    ) -> Option<ResolvedAgent> {
        let home = host.home.as_str();
        let at = |segments: &[PathSegment]| {
            let mut p = vec!["agents".into(), name.into()];
            p.extend_from_slice(segments);
            p
        };
        if !is_name(name) {
            let message =
                format!("agent name \"{name}\" should use lowercase letters, digits and dashes");
            self.push(Diagnostic::error("name/agent", message), at(&[]));
            return None;
        }
        // Checked whatever the provider, so a bad owner is reported with everything else.
        let ownership = match team::ownership(name, raw) {
            Ok(ownership) => Some(ownership),
            Err(found) => {
                self.push_all(found);
                None
            }
        };
        let name_of_provider = official_name(&raw.provider, providers);
        // Other `@` names are never looked up: only official providers have one.
        let found = if name_of_provider.starts_with('@') {
            Ok(None)
        } else {
            providers.resolve(name_of_provider)
        };
        let provider = match found {
            Ok(Some(p)) => p,
            Ok(None) => {
                let builtins = providers.builtins().join(", ");
                self.push(
                    Diagnostic::error(
                        "provider/unknown",
                        format!("unknown provider \"{}\"", raw.provider),
                    )
                    .with_fix(format!("available providers: {}", builtins)),
                    at(&["provider".into()]),
                );
                return None;
            }
            Err(e) => {
                self.push(
                    e.into_diagnostic("provider/failed"),
                    at(&["provider".into()]),
                );
                return None;
            }
        };
        let service = providers.api_service(name_of_provider);
        let target = match raw.on.as_deref() {
            None => None,
            Some("local") if service.is_some() => {
                let d = Diagnostic::error(
                    "target/api-local",
                    format!("{name} uses {name_of_provider}, which doesn't run on a machine"),
                )
                .with_fix("remove on: local");
                self.push(d, at(&["on".into()]));
                return None;
            }
            Some("local") => None,
            Some(on) => match targets.iter().find(|t| t.name == on) {
                Some(target) => Some(target.clone()),
                // A target with errors was already reported.
                None if self.config.raw.targets.contains_key(on) => return None,
                None => {
                    let d = Diagnostic::error(
                        "target/undefined",
                        format!("target \"{on}\" isn't defined"),
                    )
                    .with_fix("add it under targets:");
                    self.push(d, at(&["on".into()]));
                    return None;
                }
            },
        };
        match (&service, &target) {
            (Some(service), Some(t)) if t.api_key.is_none() => {
                let d = Diagnostic::error(
                    "target/needs-api",
                    format!(
                        "{name} uses {name_of_provider}, which runs in a provider account, but target {} lists hosts",
                        t.name
                    ),
                )
                .with_fix(format!(
                    "point on at a target with an api_key, or remove on to use {}",
                    service.key_env
                ));
                self.push(d, at(&["on".into()]));
                return None;
            }
            (None, Some(t)) if t.api_key.is_some() => {
                let d = Diagnostic::error(
                    "target/needs-hosts",
                    format!(
                        "{name} uses {name_of_provider}, which runs on a machine, but target {} is a provider account",
                        t.name
                    ),
                )
                .with_fix("point on at a target with hosts, or remove on");
                self.push(d, at(&["on".into()]));
                return None;
            }
            _ => {}
        }
        if let Some(service) = &service {
            let (key, _) = agent_account(service, target.as_ref());
            match self.key_owners.iter().find(|(k, _)| *k == key) {
                Some((_, owner)) if owner != name_of_provider => {
                    let d = Diagnostic::error(
                        "target/shared-key",
                        format!("{key} is used by {owner} and {name_of_provider} agents"),
                    )
                    .with_fix("give each provider its own key variable")
                    .with_agent(name);
                    let here = match &target {
                        Some(t) => vec!["targets".into(), t.name.as_str().into(), "api_key".into()],
                        None => at(&["provider".into()]),
                    };
                    self.push(d, here);
                    return None;
                }
                Some(_) => {}
                None => self.key_owners.push((key, name_of_provider.to_string())),
            }
        }
        // An agent in a provider account renders like a local one: the account has no host.
        let on_hosts = target.as_ref().is_some_and(|t| t.api_key.is_none());

        let role_path = resolve_path(&raw.role, &self.config.dir, home);
        let role = match self.config.overlay.get(&role_path) {
            Some(content) => Ok(content.clone()),
            None => std::fs::read_to_string(&role_path),
        };
        let role = match role {
            Ok(content) => content,
            Err(_) => {
                self.push(
                    Diagnostic::error(
                        "role/not-found",
                        format!("can't find the role file {}", raw.role),
                    ),
                    at(&["role".into()]),
                );
                return None;
            }
        };

        let errors_before = self.diagnostics.len();
        let skills = self.resolve_skills(&raw.skills, &at(&[]), home);
        let tools = self.resolve_agent_tools(&raw.tools, valid_tools, &at(&[]));
        let rights = self.resolve_rights(name, &raw.rights, &raw.tools, &at(&[]));
        let budget = self.resolve_budget(&raw.budget, &at(&[]));

        if let (Some(target), Some(workspace)) = (&target, &raw.workspace)
            && on_hosts
            && !(workspace.starts_with('/') || workspace.starts_with("~/"))
        {
            let d = Diagnostic::error(
                "target/relative-workspace",
                format!(
                    "{name} runs on {}, so its workspace must start with / or ~/",
                    target.name
                ),
            )
            .with_fix(format!("use workspace: ~/agents/{name}"));
            self.push(d, at(&["workspace".into()]));
        }
        if let Some(workspace) = &raw.workspace
            && is_home(workspace, on_hosts, &self.config.dir, home)
        {
            self.push(workspace_is_home(name), at(&["workspace".into()]));
        }
        // The channels it listens to, in `listens` order, and what its provider can't do with them.
        // Like tools, a channel listed twice is used once.
        let mut seen_channels: HashSet<String> = HashSet::new();
        let listens: Vec<(usize, ChannelSpec)> = raw
            .listens
            .iter()
            .enumerate()
            .filter_map(|(i, c)| {
                self.channels.get(c).and_then(|spec| {
                    if seen_channels.insert(c.clone()) {
                        Some((i, spec.clone()))
                    } else {
                        None
                    }
                })
            })
            .collect();
        let refs: Vec<(usize, &ChannelSpec)> = listens.iter().map(|(i, c)| (*i, c)).collect();
        // A private agent's rules replace M4's for `users` and `dm_only` (M9 spec §3.2).
        let capabilities = provider.capabilities();
        let private = raw.audience.as_deref() == Some("private");
        let mut found = capability_diagnostics(
            provider.name(),
            &capabilities,
            name,
            &refs,
            &self.with_channels,
            private,
        );
        if private {
            found.extend(team::private_diagnostics(
                self.config,
                name,
                raw.owner.as_deref(),
                provider.name(),
                capabilities.channels.as_ref(),
                &refs,
                &self.channel_builtins,
            ));
        }
        let channel_errors = found.iter().any(Diagnostic::is_error);
        for d in found {
            self.push_channel(d);
        }
        if self.diagnostics.len() > errors_before || channel_errors {
            return None;
        }

        let workspace = if on_hosts {
            // Expanded per host at plan time, against that host's home.
            raw.workspace.clone()
        } else {
            raw.workspace.as_ref().map(|w| {
                resolve_path(w, &self.config.dir, home)
                    .to_string_lossy()
                    .into_owned()
            })
        };

        let body = strip_front_matter(&role);
        let mut spec = AgentSpec {
            name: name.to_string(),
            provider: name_of_provider.to_string(),
            model: raw.model.clone(),
            workspace,
            role: body.to_string(),
            skills,
            tools,
            rights,
            budget,
            channels: listens.into_iter().map(|(_, c)| c).collect(),
            sources: Sources {
                workspace: raw.workspace.clone(),
                role: raw.role.clone(),
                // The lines the front matter took, plus one.
                role_line: role[..role.len() - body.len()].matches('\n').count() + 1,
                skills: raw.skills.clone(),
            },
            ..AgentSpec::default()
        };
        let checks = provider.check(&spec);
        let mut failed = false;
        for mut d in checks {
            if d.agent.is_none() {
                d.agent = Some(name.to_string());
            }
            failed |= d.is_error();
            if d.path.is_empty() {
                self.diagnostics.push(d);
            } else {
                let path = d.path.clone();
                self.push(d, path);
            }
        }
        if failed {
            return None;
        }
        // The values it writes: names its channels or tools reference, nothing else.
        let materialized = provider.materializes(&spec);
        let referenced = spec.referenced_variables();
        if let Some(extra) = materialized.iter().find(|n| !referenced.contains(n)) {
            let d = Diagnostic::error(
                "provider/bad-variable-request",
                format!(
                    "{} asked for the value of {extra}, which {name} doesn't use",
                    provider.name()
                ),
            );
            self.push(d, at(&[]));
            return None;
        }
        spec.vars = materialized
            .iter()
            .map(|n| (n.clone(), Secret::placeholder(n)))
            .collect();
        let (owner, audience) = ownership?;
        if on_hosts || self.render == Render::No {
            return Some(ResolvedAgent {
                spec,
                provider,
                resources: Vec::new(),
                target,
                materialized,
                owner,
                audience,
            });
        }
        // Like every context, the host a local agent renders for holds only the declared variables.
        // A provider account has neither a home nor an environment.
        let declared = provider.env();
        let local = match service {
            Some(_) => HostInfo::default(),
            None => HostInfo {
                home: host.home.clone(),
                env: host
                    .env
                    .iter()
                    .filter(|(key, _)| declared.contains(key))
                    .map(|(key, value)| (key.clone(), value.clone()))
                    .collect(),
            },
        };
        match provider.render(&spec, &local) {
            Ok(resources) => {
                if service.is_none()
                    && let Some(d) = escadre_ids(provider.name(), &spec, &resources)
                {
                    self.push(*d, at(&["provider".into()]));
                    return None;
                }
                if let Some(d) = channel_marks(provider.name(), &spec, &resources) {
                    self.push(*d, at(&[]));
                    return None;
                }
                Some(ResolvedAgent {
                    spec,
                    provider,
                    resources,
                    target,
                    materialized,
                    owner,
                    audience,
                })
            }
            Err(error) => {
                self.push(error.into_diagnostic("provider/failed"), at(&[]));
                None
            }
        }
    }

    fn duplicate_resources(&mut self, agents: &[ResolvedAgent]) {
        let mut seen: HashMap<String, (String, String)> = HashMap::new();
        for agent in agents {
            for resource in &agent.resources {
                if let Some((first_agent, first_label)) = seen.get(&resource.id) {
                    self.diagnostics.push(
                        Diagnostic::error(
                            "resource/duplicate",
                            format!(
                                "{} and {} both write {}",
                                first_agent, agent.spec.name, first_label
                            ),
                        )
                        .with_fix("give each agent its own workspace"),
                    );
                    return;
                }
                seen.insert(
                    resource.id.clone(),
                    (agent.spec.name.clone(), resource.label.clone()),
                );
            }
        }
    }
}

/// `provider/bad-id` when a resource of an agent that isn't in an account has an id that starts
/// with `api://` or `ssh://`, which only Escadre writes, when it places a resource in an account
/// or on a host: such an id could stand for another agent's resource in state (DECISIONS 127
/// (c), 129 R8). A provider bug.
pub(crate) fn escadre_ids(
    provider: &str,
    spec: &AgentSpec,
    resources: &[Resource],
) -> Option<Box<Diagnostic>> {
    let scheme = resources.iter().find_map(|resource| {
        ["api", "ssh"]
            .into_iter()
            .find(|scheme| resource.id.starts_with(&format!("{scheme}://")))
    })?;
    let agent = &spec.name;
    Some(Box::new(
        Diagnostic::error(
            "provider/bad-id",
            format!(
                "{provider} rendered a resource for {agent} whose id starts with {scheme}://, which only Escadre writes"
            ),
        )
        .with_fix(format!("this is a bug in {provider}: report it to its authors")),
    ))
}

/// `provider/bad-channel-resource` when a resource is marked with a channel `spec` doesn't listen
/// to, or a channel it listens to has no marked resource (M4 spec §4.3). A provider bug.
pub(crate) fn channel_marks(
    provider: &str,
    spec: &AgentSpec,
    resources: &[Resource],
) -> Option<Box<Diagnostic>> {
    let name = &spec.name;
    for resource in resources {
        if let Some(channel) = &resource.channel
            && !spec.channels.iter().any(|c| c.name() == channel)
        {
            return Some(Box::new(Diagnostic::error(
                "provider/bad-channel-resource",
                format!(
                    "{provider} marked {} with channel {channel}, which {name} doesn't listen to",
                    resource.label
                ),
            )));
        }
    }
    let unmarked = spec.channels.iter().find(|c| {
        !resources
            .iter()
            .any(|r| r.channel.as_deref() == Some(c.name()))
    })?;
    Some(Box::new(Diagnostic::error(
        "provider/bad-channel-resource",
        format!(
            "{provider} marked no resource with channel {}, which {name} listens to",
            unmarked.name()
        ),
    )))
}

/// The short name of an official provider written in its long form, `@escadre/<name>`, so state
/// and output always use `<name>`. Any other name as written.
pub(crate) fn official_name<'a>(written: &'a str, providers: &dyn ProviderResolver) -> &'a str {
    match written.strip_prefix("@escadre/") {
        Some(short) if providers.builtins().iter().any(|b| b == short) => short,
        _ => written,
    }
}

/// The variable an `api_key` holds (M6 spec §5.9), or why it can't be used. Messages never quote
/// the value, at most a well-formed variable name in it (DECISIONS 61): a pasted key is never
/// echoed.
fn key_variable(
    target: &str,
    value: &str,
    example: &str,
) -> std::result::Result<String, Box<Diagnostic>> {
    let d = match variable_form(value) {
        VariableForm::Exact(name) => return Ok(name.to_string()),
        VariableForm::Literal => Diagnostic::error(
            "target/literal-secret",
            format!(
                "targets.{target}.api_key should be a variable, so the key stays out of your repo"
            ),
        )
        .with_fix(format!(
            "use api_key: ${{{example}}} and set its value in your environment or .env"
        )),
        VariableForm::Malformed => Diagnostic::error(
            "target/bad-variable",
            format!("malformed variable in targets.{target}.api_key"),
        )
        .with_fix("use ${NAME} with uppercase letters, digits and underscores"),
        // Name the first whole variable, or the example when there's none.
        VariableForm::Around(name) => Diagnostic::error(
            "target/bad-variable",
            format!(
                "targets.{target}.api_key should hold ${{{}}} and nothing else",
                name.unwrap_or(example)
            ),
        )
        .with_fix("remove the text around it, and keep the key in your environment or .env"),
    };
    Err(Box::new(d))
}

/// The variable `target/literal-secret` suggests: `PROD_ANTHROPIC_API_KEY` for target `prod`,
/// after the default key variable of the first API provider an agent on it uses (or the first
/// built-in API provider), `PROD_API_KEY` when none is known.
fn key_example(target: &str, config: &LoadedConfig, providers: &dyn ProviderResolver) -> String {
    let builtins = providers.builtins();
    let key = config
        .raw
        .agents
        .values()
        .filter(|a| a.on.as_deref() == Some(target))
        .filter_map(|a| providers.api_service(official_name(&a.provider, providers)))
        .chain(builtins.iter().filter_map(|b| providers.api_service(b)))
        .map(|s| s.key_env)
        .next()
        .unwrap_or("API_KEY");
    format!("{}_{key}", target.to_uppercase().replace('-', "_"))
}

impl<'a> Resolver<'a> {
    fn resolve_skills(
        &mut self,
        skills: &[String],
        path: &[PathSegment],
        home: &str,
    ) -> Vec<SkillSpec> {
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        for (i, written) in skills.iter().enumerate() {
            let skill_path = [path, &["skills".into(), i.into()]].concat();
            let dir = resolve_path(written, &self.config.dir, home);
            let name = dir
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_string();
            let pending = overlay_skill(&self.config.overlay, &dir);
            let in_overlay = pending.iter().any(|f| f.path == "SKILL.md");
            if !in_overlay && !dir.join("SKILL.md").exists() {
                self.push(
                    Diagnostic::error("skill/no-skill-md", format!("{} has no SKILL.md", written)),
                    skill_path.clone(),
                );
                continue;
            }
            if !seen.insert(name.clone()) {
                self.push(
                    Diagnostic::error(
                        "skill/duplicate",
                        format!("two skills are named \"{}\"", name),
                    ),
                    skill_path.clone(),
                );
                continue;
            }
            let read = if in_overlay {
                Ok(pending)
            } else {
                read_skill(&dir)
            };
            let error = match read {
                Ok(files) => {
                    result.push(SkillSpec { name, files });
                    continue;
                }
                Err(SkillError::NotText(relative)) => Diagnostic::error(
                    "skill/not-text",
                    format!("{}/{} isn't a text file", written, relative),
                ),
                Err(SkillError::Unreadable(relative, reason)) => {
                    let shown = if relative.is_empty() {
                        written.clone()
                    } else {
                        format!("{written}/{relative}")
                    };
                    Diagnostic::error("skill/unreadable", format!("can't read {shown}: {reason}"))
                }
            };
            self.push(error, skill_path.clone());
        }
        result
    }

    fn resolve_agent_tools(
        &mut self,
        tools: &[String],
        valid_tools: &HashSet<&str>,
        path: &[PathSegment],
    ) -> Vec<ToolSpec> {
        let mut result = Vec::new();
        let mut seen = HashSet::new();
        for (i, name) in tools.iter().enumerate() {
            let tool_path = [path, &["tools".into(), i.into()]].concat();
            if !self.config.raw.tools.contains_key(name) {
                self.push(
                    Diagnostic::error("tool/undefined", format!("tool \"{}\" isn't defined", name))
                        .with_fix("add it under tools:"),
                    tool_path.clone(),
                );
                continue;
            }
            if !valid_tools.contains(name.as_str()) {
                continue;
            }
            if seen.contains(name) {
                // Duplicate tool in the same agent - ignore silently
                continue;
            }
            seen.insert(name.clone());
            let tool = &self.config.raw.tools[name];
            if let Some(command) = &tool.command {
                result.push(ToolSpec::Stdio {
                    name: name.clone(),
                    command: command.clone(),
                    args: tool.args.clone().unwrap_or_default(),
                    env: tool.env.clone().unwrap_or_default(),
                });
            } else if let Some(url) = &tool.url {
                result.push(ToolSpec::Http {
                    name: name.clone(),
                    url: url.clone(),
                    headers: tool.headers.clone().unwrap_or_default(),
                });
            }
        }
        result
    }

    fn resolve_rights(
        &mut self,
        agent: &str,
        rights: &crate::load::RawRights,
        tools: &[String],
        path: &[PathSegment],
    ) -> Rights {
        let mut result = Rights::default();
        let mut first_level: HashMap<String, &str> = HashMap::new();

        for (level_name, level_rights, output) in [
            ("allow", &rights.allow, &mut result.allow),
            ("ask", &rights.ask, &mut result.ask),
            ("deny", &rights.deny, &mut result.deny),
        ] {
            for (i, s) in level_rights.iter().enumerate() {
                let right_path = [path, &["rights".into(), level_name.into(), i.into()]].concat();
                if let Some(first) = first_level.get(s.as_str()) {
                    if *first == level_name {
                        // Duplicate in same level - ignore silently
                        continue;
                    } else {
                        // Conflict across levels
                        self.push(
                            Diagnostic::error(
                                "right/conflict",
                                format!("\"{}\" is in both {} and {}", s, first, level_name),
                            )
                            .with_fix("keep it in one list"),
                            right_path.clone(),
                        );
                        continue;
                    }
                }
                first_level.insert(s.clone(), level_name);
                let Some(right) = parse_right(s) else {
                    self.push(
                        Diagnostic::error("right/invalid", format!("\"{}\" isn't a valid right", s))
                            .with_fix("use shell, files.read, files.write, web.fetch, web.search, or tool.name"),
                        right_path.clone(),
                    );
                    continue;
                };
                if let escadre_provider::Right::Mcp { tool, .. } = &right
                    && !tools.contains(tool)
                {
                    self.push(
                        Diagnostic::error(
                            "right/missing-tool",
                            format!("right \"{}\" needs tool \"{}\"", s, tool),
                        )
                        .with_fix(format!("add {} to agents.{}.tools", tool, agent)),
                        right_path.clone(),
                    );
                    continue;
                }
                output.push(right);
            }
        }
        result
    }

    fn resolve_budget(&mut self, budget: &Option<String>, path: &[PathSegment]) -> Option<Budget> {
        let Some(budget_str) = budget else {
            return None;
        };
        match parse_budget(budget_str) {
            Some(amount) => Some(Budget {
                amount,
                currency: "usd".to_string(),
                period: "month".to_string(),
            }),
            None => {
                let budget_path = [path, &["budget".into()]].concat();
                self.push(
                    Diagnostic::error("budget/format", "budget should look like 50usd/month"),
                    budget_path,
                );
                None
            }
        }
    }
}

/// Removes a leading `---` … `---` block.
pub fn strip_front_matter(content: &str) -> &str {
    let Some(rest) = content
        .strip_prefix("---\n")
        .or_else(|| content.strip_prefix("---\r\n"))
    else {
        return content;
    };
    let mut offset = content.len() - rest.len();
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        if line.trim_end_matches(['\r', '\n']) == "---" {
            return &content[offset..];
        }
    }
    content
}

/// Why a skill can't be loaded. Paths are relative to the skill directory.
enum SkillError {
    /// A file that isn't UTF-8.
    NotText(String),
    /// A file or directory that can't be read; `""` is the skill directory itself.
    Unreadable(String, std::io::Error),
}

/// The files `overlay` holds under the skill folder `dir`, as `read_skill` would read them once
/// written: posix paths relative to `dir`, hidden entries left out, sorted by path.
fn overlay_skill(overlay: &BTreeMap<PathBuf, String>, dir: &Path) -> Vec<SkillFile> {
    let mut files: Vec<SkillFile> = overlay
        .iter()
        .filter_map(|(path, content)| {
            let mut parts = Vec::new();
            for part in path.strip_prefix(dir).ok()?.components() {
                let Component::Normal(part) = part else {
                    return None;
                };
                let part = part.to_str()?;
                if part.starts_with('.') {
                    return None;
                }
                parts.push(part);
            }
            (!parts.is_empty()).then(|| SkillFile {
                path: parts.join("/"),
                content: content.clone(),
            })
        })
        .collect();
    files.sort_by(|a, b| a.path.cmp(&b.path));
    files
}

/// Every file under `dir`, posix paths relative to it, sorted. Hidden entries (`.git`, `.DS_Store`)
/// and symlinks are skipped at every level.
fn read_skill(dir: &Path) -> std::result::Result<Vec<SkillFile>, SkillError> {
    let mut files = Vec::new();
    walk(dir, "", &mut files)?;
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(files)
}

fn walk(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<SkillFile>,
) -> std::result::Result<(), SkillError> {
    let unreadable = |e| SkillError::Unreadable(prefix.to_string(), e);
    for entry in std::fs::read_dir(dir).map_err(unreadable)? {
        let entry = entry.map_err(unreadable)?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            continue;
        }
        let relative = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let kind = entry
            .file_type()
            .map_err(|e| SkillError::Unreadable(relative.clone(), e))?;
        if kind.is_dir() {
            walk(&entry.path(), &relative, files)?;
        } else if kind.is_file() {
            let bytes = std::fs::read(entry.path())
                .map_err(|e| SkillError::Unreadable(relative.clone(), e))?;
            let content =
                String::from_utf8(bytes).map_err(|_| SkillError::NotText(relative.clone()))?;
            files.push(SkillFile {
                path: relative,
                content,
            });
        }
    }
    Ok(())
}

/// `workspace/home` for `agent`, whose workspace is the home of where it runs.
pub(crate) fn workspace_is_home(agent: &str) -> Diagnostic {
    Diagnostic::error(
        "workspace/home",
        "its workspace is your home folder, so Escadre would write your own settings as the agent's",
    )
    .with_fix(format!("use a folder under your home, such as ~/agents/{agent}"))
}

/// Whether the workspace `written` is the home: `~` itself (taken as written elsewhere), or a
/// path that leads there after `~/` is expanded and `.` and `..` are resolved. On this machine
/// it is also compared with links resolved, so `$HOME` written out or a link to the home count;
/// on a host (`on_hosts`) only the `~/` forms can be told before the host is reached; the plan
/// checks the home written out once it has read the host's (DECISIONS 177 (c)).
fn is_home(written: &str, on_hosts: bool, dir: &Path, home: &str) -> bool {
    if written == "~" {
        return !on_hosts;
    }
    if on_hosts {
        // A stand-in home deep enough that `~/..` can't lead back to it.
        const HOME: &str = "/escadre/stand-in/home";
        return written.starts_with("~/")
            && resolve_path(written, Path::new("/"), HOME) == Path::new(HOME);
    }
    let workspace = resolve_path(written, dir, home);
    if workspace == normalize(Path::new(home)) {
        return true;
    }
    match (
        std::fs::canonicalize(&workspace),
        std::fs::canonicalize(home),
    ) {
        (Ok(workspace), Ok(home)) => workspace == home,
        _ => false,
    }
}
