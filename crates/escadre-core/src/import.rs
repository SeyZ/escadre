//! `import` (M7 spec §7): find agents a tool already has, decide for each whether it's new, the
//! same as one in `escadre.yaml`, already managed, or blocked, and check that the next `plan`
//! would change nothing but the formatting of the files it lists. Nothing here writes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use escadre_provider::kit::detect::tilde;
use escadre_provider::kit::grammar::references;
use escadre_provider::kit::import::{
    SecretSlot, follows_value_rules, looks_secret, role_file, variable_candidates,
};
use escadre_provider::{
    ChannelSpec, Diagnostic, HostInfo, ImportedAgent, ImportedSecret, ListContext, ListPaths,
    Provider, ReadOnlyFs, Resource, Secret, ToolSpec, Unsupported, values_of,
};

use crate::ansi::{cyan, dim, green, red, yellow};
use crate::api::account_id;
use crate::detect::detect_on;
use crate::edit::{Field, NewEntry, Section, add_entries};
use crate::hosts::{Hosts, display_label, located_id, provider_context};
use crate::init::{Link, link_on_the_way};
use crate::load::{LoadedConfig, RawConfig, RawTool, load_config_source};
use crate::paths::resolve_path;
use crate::plan::{
    Placement, RightsChange, Sign, agent_placements, diff_rights, inspect_on, placed, seen,
};
use crate::resolve::{ProviderResolver, Resolution, ResolvedAgent, resolve_config};
use crate::secrets::{Secrets, ValueMode, plan_texts, resolve_values};
use crate::shown;
use crate::state::{AgentState, ResourceState, RightsState, State, hash_content};
use crate::team::team_features;

/// What `escadre import` was asked (§2).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportRequest {
    /// `<name>...`: keep only these candidates.
    pub names: Vec<String>,
    pub provider: Option<String>,
    /// `--on <target>`.
    pub on: Option<String>,
    /// `--path`, absolute on the placement (`~/` for a remote home).
    pub paths: Vec<String>,
    /// `--as <name>`.
    pub rename: Option<String>,
}

/// What `import` does with a candidate (§7.8).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Import,
    Adopt,
    Managed,
    Blocked,
}

impl Action {
    pub fn as_str(self) -> &'static str {
        match self {
            Action::Import => "import",
            Action::Adopt => "adopt",
            Action::Managed => "managed",
            Action::Blocked => "blocked",
        }
    }
}

/// A file Escadre will rewrite in its format on the next `apply` (§7.6 step 5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Formatting {
    pub host: Option<String>,
    pub label: String,
}

/// One candidate, as the preview shows it.
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub name: String,
    pub provider: String,
    pub target: Option<String>,
    pub native: String,
    pub action: Action,
    /// Named on the command line.
    pub named: bool,
    pub rights: Vec<RightsChange>,
    pub listens: Vec<String>,
    /// The `+ <path>` lines: role file, skill folders, new `tools.<t>` and `channels.<c>`.
    pub writes: Vec<String>,
    pub formatting: Vec<Formatting>,
    /// Every reason it can't be imported, in order.
    pub reasons: Vec<Unsupported>,
    /// Its variables to set before `apply` (not those already set to the same value).
    pub secrets: Vec<ImportedSecret>,
}

/// A native resource the preview read, to check again before and after writing (§7.7). Its
/// content may hold values, so it has no `Debug`.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Seen {
    pub provider: String,
    pub placement: Placement,
    pub id: String,
    pub label: String,
    /// The variables its agent materializes, which this machine's `env_present` leaves out, as
    /// when the preview read it.
    pub materialized: Vec<String>,
    pub content: Option<String>,
}

/// What `--yes` writes, worked out by the preview. `Debug` would show values: it isn't derived.
#[derive(Clone, Default, PartialEq)]
pub struct Writes {
    /// `escadre.yaml`'s bytes as read, `None` when there was none.
    pub config_before: Option<String>,
    /// The state's bytes as read, `None` when there was no state file.
    pub state_before: Option<String>,
    /// Its bytes with the new entries, `None` when it gains none.
    pub config_after: Option<String>,
    /// Role and skill files to create, relative to the config's directory.
    pub files: Vec<(String, String)>,
    /// The agents to record, in candidate order.
    pub records: Vec<(String, AgentState)>,
    /// Bots those records hold: their tombstones go.
    pub bots: Vec<String>,
    /// The entries `escadre.yaml` gains, for the final check.
    pub entries: Vec<NewEntry>,
    pub(crate) seen: Vec<Seen>,
    /// Imported and adopted agents, and the located ids of their formatting updates.
    pub(crate) formatting: BTreeMap<String, Vec<String>>,
    /// Files of yours the accepted agents use as they are, as the preview read them: role files
    /// and skill folders rule 4 found identical, and those `escadre.yaml` names for an agent to
    /// adopt.
    pub(crate) adopted: Vec<AdoptedFile>,
    /// Every value this run holds in memory, by variable name: to mask, never to print.
    pub values: BTreeMap<String, String>,
    /// The values the accepted agents hold, under their final names: what the final plan needs
    /// beyond the environment and `.env` (plan Decision 32). A listing's proposed names never
    /// get here, so one value can't sit under two names.
    pub(crate) plan_values: BTreeMap<String, String>,
}

/// The preview (§7.8), and what `--yes` would write.
#[derive(Clone, Default, PartialEq)]
pub struct Preview {
    pub candidates: Vec<Candidate>,
    /// Variables to set before `apply`, in candidate order.
    pub variables: Vec<ImportedSecret>,
    /// Errors (collisions, unknown names) and warnings, in the order found.
    pub diagnostics: Vec<Diagnostic>,
    /// `on this machine`, `on ci-1.internal`, `in the account of PROD_ANTHROPIC_API_KEY`.
    pub place: String,
    /// It stopped before any candidate was judged (an unknown target, `--as` misused, a listing
    /// that failed): there's no preview to show, only `diagnostics` (DECISIONS 83 (e)).
    pub stopped: bool,
    pub writes: Writes,
}

/// Takes values a listing found, as name and value pairs.
pub type FoundValues<'a> = dyn Fn(&[(String, String)]) + 'a;

/// What `entries` plans for a new agent: its `+ <path>` lines, the files to create, the entries
/// to add, and the files of yours it uses as they are.
type Planned = (
    Vec<String>,
    Vec<(String, String)>,
    Vec<NewEntry>,
    Vec<AdoptedFile>,
);

/// A file of yours `--yes` checks again before it writes: how messages name it, where it is, and
/// what the preview read there.
pub(crate) type AdoptedFile = (String, PathBuf, Adopted);

/// A file of yours in the project that the preview found identical and uses as it is: checked
/// again before anything is written (§7.7 step 1).
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Adopted {
    /// A role file, with its text.
    File(String),
    /// A skill folder, as `skill_folder` reads it.
    Folder(Vec<(String, String)>),
}

impl Adopted {
    /// Whether `path` still holds it.
    pub(crate) fn holds(&self, path: &Path) -> bool {
        match self {
            Adopted::File(text) => matches!(on_disk(path), OnDisk::File(now) if now == *text),
            Adopted::Folder(files) => skill_folder(path).as_ref() == Some(files),
        }
    }
}

/// What `variables` names for a new agent: the variables to set, and the names it takes with
/// their values.
type Named = (Vec<ImportedSecret>, BTreeMap<String, String>);

/// What the preview works from.
pub struct ImportInputs<'a> {
    /// The config as loaded, or one without agents at the path import would create.
    pub config: &'a LoadedConfig,
    /// `escadre.yaml`'s text, `None` when there's none yet.
    pub text: Option<String>,
    pub state: &'a State,
    /// The state file's text, the bytes `state` was parsed from; `None` without one.
    pub state_text: Option<String>,
    pub providers: &'a dyn ProviderResolver,
    pub hosts: &'a dyn Hosts,
    /// This process's environment.
    pub env: &'a BTreeMap<String, String>,
    /// This machine.
    pub host: &'a HostInfo,
    /// Gets every value the preview holds, as name and value pairs, as soon as it holds it:
    /// those a listing found right when its `list` returns, before anything else runs, and
    /// those it resolves. They mask everything printed from then on.
    pub found: &'a FoundValues<'a>,
    /// M9 `--owner`: the owner each imported agent's entry and record get (spec §3.3, §7.7).
    pub owner: Option<&'a str>,
    /// M9: the state is shared (the git backend), so records go to `State.imported`.
    pub shared: bool,
    /// How messages name the state: `.escadre/state.json`, or `the state on origin` (§4.3).
    pub location: String,
}

fn d(code: &str, message: impl Into<String>) -> Diagnostic {
    Diagnostic::error(code, message)
}

/// Where the candidate's identity points, in `escadre.yaml` (§7.5 rule 1): its workspace,
/// absolute, when the provider says the workspace is the identity, else its name.
fn identity_of(agent: &ResolvedAgent, workspace_identity: bool, home: &str) -> String {
    match (workspace_identity, &agent.spec.workspace) {
        (true, Some(w)) => resolve_path(w, Path::new("/"), home)
            .to_string_lossy()
            .into_owned(),
        _ => agent.spec.name.clone(),
    }
}

/// `~/rel`, `./rel` or absolute, as §7.7.1 writes workspaces.
fn shown_workspace(workspace: &str, dir: &Path, home: &str, remote: bool) -> String {
    let under = |base: &str| {
        workspace
            .strip_prefix(base.trim_end_matches('/'))
            .and_then(|rest| rest.strip_prefix('/'))
            .filter(|rest| !rest.is_empty())
            .map(String::from)
    };
    if !remote && let Some(rest) = under(&dir.to_string_lossy()) {
        return format!("./{rest}");
    }
    match under(home) {
        Some(rest) => format!("~/{rest}"),
        None => workspace.to_string(),
    }
}

fn tool_matches(raw: &RawTool, tool: &ToolSpec) -> bool {
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            raw.url.is_none()
                && raw.headers.is_none()
                && raw.command.as_ref() == Some(command)
                && raw.args.clone().unwrap_or_default() == *args
                && raw.env.clone().unwrap_or_default() == *env
        }
        ToolSpec::Http { url, headers, .. } => {
            raw.command.is_none()
                && raw.args.is_none()
                && raw.env.is_none()
                && raw.url.as_ref() == Some(url)
                && raw.headers.clone().unwrap_or_default() == *headers
        }
    }
}

fn tool_entry(tool: &ToolSpec) -> NewEntry {
    let map = |m: &indexmap::IndexMap<String, String>| {
        Field::Map(
            m.iter()
                .map(|(k, v)| (k.clone(), Field::Scalar(v.clone())))
                .collect(),
        )
    };
    let mut fields = Vec::new();
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            fields.push(("command".to_string(), Field::Scalar(command.clone())));
            if !args.is_empty() {
                fields.push(("args".into(), Field::List(args.clone())));
            }
            if !env.is_empty() {
                fields.push(("env".into(), map(env)));
            }
        }
        ToolSpec::Http { url, headers, .. } => {
            fields.push(("url".to_string(), Field::Scalar(url.clone())));
            if !headers.is_empty() {
                fields.push(("headers".into(), map(headers)));
            }
        }
    }
    NewEntry {
        section: Section::Tools,
        name: tool.name().to_string(),
        fields,
    }
}

fn channel_entry(channel: &ChannelSpec) -> NewEntry {
    let var = |name: &str| format!("${{{name}}}");
    let mut fields = vec![(
        "type".to_string(),
        Field::Scalar(channel.kind().as_str().into()),
    )];
    match channel {
        ChannelSpec::Slack {
            token,
            app_token,
            channel,
            ..
        } => {
            fields.push(("token".into(), Field::Scalar(var(token))));
            fields.push(("app_token".into(), Field::Scalar(var(app_token))));
            if let Some(place) = channel {
                fields.push(("channel".into(), Field::Scalar(place.clone())));
            }
        }
        ChannelSpec::Telegram { token, chats, .. } => {
            fields.push(("token".into(), Field::Scalar(var(token))));
            if !chats.is_empty() {
                fields.push(("chats".into(), Field::List(chats.clone())));
            }
        }
    }
    if !channel.users().is_empty() {
        fields.push(("users".into(), Field::List(channel.users().to_vec())));
    }
    if channel.dm_only() {
        fields.push(("dm_only".into(), Field::Scalar("true".into())));
    }
    NewEntry {
        section: Section::Channels,
        name: channel.name().to_string(),
        fields,
    }
}

/// Whether `channels.<name>` of `raw` reads as `channel` does.
fn channel_matches(raw: &RawConfig, channel: &ChannelSpec) -> bool {
    let Some(found) = raw.channels.get(channel.name()) else {
        return false;
    };
    let var = |name: &str| format!("${{{name}}}");
    let ids = |list: &Option<Vec<crate::load::RawId>>| -> Vec<String> {
        list.iter().flatten().map(|id| id.text()).collect()
    };
    found.kind == channel.kind().as_str()
        && found.token == var(channel.bot())
        && found.app_token
            == match channel {
                ChannelSpec::Slack { app_token, .. } => Some(var(app_token)),
                _ => None,
            }
        && found.channel
            == match channel {
                ChannelSpec::Slack { channel, .. } => channel.clone(),
                _ => None,
            }
        && ids(&found.chats)
            == match channel {
                ChannelSpec::Telegram { chats, .. } => chats.clone(),
                _ => Vec::new(),
            }
        && ids(&found.users) == channel.users()
        && found.dm_only.unwrap_or(false) == channel.dm_only()
}

/// The secret slot of each variable `agent` moved to `vars`, by its current name.
fn slots(agent: &ImportedAgent) -> Vec<(String, SecretSlot)> {
    let mut found = Vec::new();
    let whole = |v: &str| {
        v.strip_prefix("${")
            .and_then(|r| r.strip_suffix('}'))
            .map(String::from)
    };
    for tool in &agent.tools {
        match tool {
            ToolSpec::Stdio { name, env, .. } => {
                for (key, value) in env {
                    if let Some(var) = whole(value).filter(|v| agent.vars.contains_key(v)) {
                        let slot = SecretSlot::Env {
                            tool: name.clone(),
                            key: key.clone(),
                        };
                        found.push((var, slot));
                    }
                }
            }
            ToolSpec::Http { name, headers, .. } => {
                for (header, value) in headers {
                    let bearer = value.strip_prefix("Bearer ").and_then(whole);
                    if let Some(var) = bearer.filter(|v| agent.vars.contains_key(v)) {
                        found.push((var, SecretSlot::Bearer { tool: name.clone() }));
                    } else if let Some(var) = whole(value).filter(|v| agent.vars.contains_key(v)) {
                        let slot = SecretSlot::Header {
                            tool: name.clone(),
                            header: header.clone(),
                        };
                        found.push((var, slot));
                    }
                }
            }
        }
    }
    for channel in &agent.channels {
        let kind = channel.kind().as_str().to_uppercase();
        let names: Vec<(&str, String)> = match channel {
            ChannelSpec::Slack {
                token, app_token, ..
            } => vec![
                (token.as_str(), format!("{kind}_BOT_TOKEN")),
                (app_token.as_str(), format!("{kind}_APP_TOKEN")),
            ],
            ChannelSpec::Telegram { token, .. } => {
                vec![(token.as_str(), format!("{kind}_BOT_TOKEN"))]
            }
        };
        for (var, suffix) in names {
            if agent.vars.contains_key(var) {
                let slot = SecretSlot::Channel {
                    channel: channel.name().to_string(),
                    suffix,
                };
                found.push((var.to_string(), slot));
            }
        }
    }
    found
}

/// Where a secret slot sits in `escadre.yaml`, as `import/variable-taken` names it.
fn slot_path(slot: &SecretSlot) -> String {
    match slot {
        SecretSlot::Env { tool, key } => format!("tools.{tool}.env.{key}"),
        SecretSlot::Header { tool, header } => format!("tools.{tool}.headers.{header}"),
        SecretSlot::Bearer { tool } => format!("tools.{tool}.headers.Authorization"),
        SecretSlot::Channel { channel, suffix } => format!("channels.{channel} ({suffix})"),
    }
}

/// Replaces variable `from` with `to` everywhere in `agent`.
fn rename_var(agent: &mut ImportedAgent, from: &str, to: &str) {
    if from == to {
        return;
    }
    let old = format!("${{{from}}}");
    let new = format!("${{{to}}}");
    let swap = |v: &mut String| *v = v.replace(&old, &new);
    for tool in &mut agent.tools {
        match tool {
            ToolSpec::Stdio { env, .. } => env.values_mut().for_each(swap),
            ToolSpec::Http { headers, .. } => headers.values_mut().for_each(swap),
        }
    }
    for channel in &mut agent.channels {
        let tokens = match channel {
            ChannelSpec::Slack {
                token, app_token, ..
            } => vec![token, app_token],
            ChannelSpec::Telegram { token, .. } => vec![token],
        };
        for t in tokens.into_iter().filter(|t| *t == from) {
            *t = to.to_string();
        }
    }
    if let Some(value) = agent.vars.remove(from) {
        agent.vars.insert(to.to_string(), value);
    }
    for secret in &mut agent.secrets {
        if secret.name == from {
            secret.name = to.to_string();
        }
    }
}

/// Every `${NAME}` `raw` already uses.
fn used_variables(raw: &RawConfig) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    let mut add = |value: &str| {
        names.extend(references(value).into_iter().map(String::from));
    };
    for tool in raw.tools.values() {
        tool.command.iter().chain(&tool.url).for_each(|v| add(v));
        tool.args.iter().flatten().for_each(|v| add(v));
        tool.env
            .iter()
            .flat_map(|m| m.values())
            .for_each(|v| add(v));
        tool.headers
            .iter()
            .flat_map(|m| m.values())
            .for_each(|v| add(v));
    }
    for channel in raw.channels.values() {
        add(&channel.token);
        channel.app_token.iter().for_each(|v| add(v));
    }
    for target in raw.targets.values() {
        target.api_key.iter().for_each(|v| add(v));
    }
    names
}

/// The preview of `request` (§7.1 to §7.6, §7.8). Writes nothing, takes no lock, and makes no
/// value render (DECISIONS 47, 73 R13).
pub fn preview_import(inputs: &ImportInputs, request: &ImportRequest) -> Preview {
    let mut preview = Preview::default();
    let config = inputs.config;
    let providers = inputs.providers;
    let current = resolve_config(config, providers, inputs.host);
    // §7.1: the placement.
    let mut placement = Placement::Local;
    let mut all_hosts: Vec<String> = Vec::new();
    preview.place = "on this machine".into();
    if let Some(on) = &request.on {
        let target = current.targets.iter().find(|t| &t.name == on);
        // A provider that can't run on the target is refused before anything is reached, in
        // `target/needs-api`'s and `target/needs-hosts`' words.
        if let (Some(target), Some(p)) = (target, request.provider.as_deref()) {
            let refused = match (providers.api_service(p), &target.api_key) {
                (Some(service), None) => Some(
                    d(
                        "target/needs-api",
                        format!("{p} runs in a provider account, but target {on} lists hosts"),
                    )
                    .with_fix(format!(
                        "point --on at a target with an api_key, or leave --on out to use {}",
                        service.key_env
                    )),
                ),
                // A name that resolves to no provider gets its own error below.
                (None, Some(_)) if matches!(providers.resolve(p), Ok(Some(_))) => Some(
                    d(
                        "target/needs-hosts",
                        format!("{p} runs on a machine, but target {on} is a provider account"),
                    )
                    .with_fix("point --on at a target with hosts, or leave --on out"),
                ),
                _ => None,
            };
            if let Some(refused) = refused {
                preview.diagnostics.push(refused);
                preview.stopped = true;
                return preview;
            }
        }
        match target {
            Some(target) => match &target.api_key {
                Some(var) => {
                    placement = Placement::Account(var.clone());
                    preview.place = format!("in the account of {var}");
                }
                None => {
                    all_hosts = target.hosts.iter().map(|h| h.key.clone()).collect();
                    let first = all_hosts.first().cloned().unwrap_or_default();
                    preview.place = format!("on {first}");
                    placement = Placement::Host(first);
                }
            },
            None => {
                preview.diagnostics.push(
                    d(
                        "import/unknown-target",
                        format!("there's no target named \"{on}\" in {}", config.file_name()),
                    )
                    .with_fix("add it under targets:, or leave --on out"),
                );
                preview.stopped = true;
                return preview;
            }
        }
    } else if let Some(service) = request
        .provider
        .as_deref()
        .and_then(|p| providers.api_service(p))
    {
        // An API provider you name without `--on` lists its default account (§7.1).
        placement = Placement::Account(service.key_env.to_string());
        preview.place = format!("in the account of {}", service.key_env);
    }
    let host_key = match &placement {
        Placement::Host(key) => Some(key.as_str()),
        _ => None,
    };
    // §7.1: the providers.
    let names: Vec<String> = match &request.provider {
        Some(p) => vec![p.clone()],
        None => providers
            .builtins()
            .into_iter()
            .filter(|name| {
                let api = providers.api_service(name).is_some();
                match placement {
                    Placement::Account(_) => api,
                    _ => {
                        !api && providers.resolve(name).ok().flatten().is_some_and(|p| {
                            detect_on(p.as_ref(), inputs.hosts, host_key).installed
                        })
                    }
                }
            })
            .collect(),
    };
    let mut listed: Vec<(Arc<dyn Provider>, ImportedAgent)> = Vec::new();
    for name in &names {
        let provider = match providers.resolve(name) {
            Ok(Some(p)) => p,
            Ok(None) => {
                preview.diagnostics.push(
                    d("provider/unknown", format!("unknown provider \"{name}\"")).with_fix(
                        format!("available providers: {}", providers.builtins().join(", ")),
                    ),
                );
                continue;
            }
            Err(error) => {
                preview
                    .diagnostics
                    .push(error.into_diagnostic("provider/failed"));
                continue;
            }
        };
        // M8 spec §3.5: a provider that keeps no list of its workspaces finds none without them.
        if request.paths.is_empty() && provider.capabilities().list_paths == ListPaths::Required {
            let warning = Diagnostic::warning(
                "import/needs-path",
                format!(
                    "{name} keeps no list of its workspaces, so import can't find them on its own"
                ),
            )
            .with_fix(format!(
                "run escadre import --provider {name} --path <workspace>"
            ));
            preview.diagnostics.push(on_host(warning, host_key));
        }
        let ctx = match &placement {
            Placement::Account(var) => inputs.hosts.account(name, var),
            _ => inputs
                .hosts
                .context(host_key, &provider.env(), &provider.env_presence()),
        };
        let ctx = match ctx {
            Ok(ctx) => ctx,
            Err(error) => {
                preview
                    .diagnostics
                    .push(on_host(error.into_diagnostic("provider/failed"), host_key));
                continue;
            }
        };
        let fs = ReadOnlyFs::new(ctx.fs, name, "listing");
        // Remote `--path`s start with `/` or `~/`, the host's home.
        let paths = request
            .paths
            .iter()
            .map(|p| match p.strip_prefix("~/") {
                Some(rest) => format!("{}/{rest}", ctx.home.trim_end_matches('/')),
                None => p.clone(),
            })
            .collect();
        let found = provider.list(&ListContext {
            host: ctx.with_fs(&fs),
            paths,
        });
        match found {
            Ok(agents) => {
                // Whatever happens next, these values mask everything Escadre prints.
                let values: Vec<(String, String)> = agents.iter().flat_map(maskable).collect();
                (inputs.found)(&values);
                let mut agents: Vec<ImportedAgent> = agents
                    .into_iter()
                    .filter(|a| {
                        // Decision 20: warnings about the listing as a whole.
                        if a.name.is_empty() {
                            preview.diagnostics.extend(a.warnings.iter().cloned());
                        }
                        !a.name.is_empty()
                    })
                    .collect();
                agents.sort_by(|a, b| a.name.cmp(&b.name));
                listed.extend(agents.into_iter().map(|a| (provider.clone(), a)));
            }
            Err(error) => {
                let diagnostic = error.into_diagnostic("provider/failed");
                preview.diagnostics.push(on_host(diagnostic, host_key));
            }
        }
    }
    // Without every listing, nothing found or missing can be told (DECISIONS 83 (e)).
    if preview.diagnostics.iter().any(Diagnostic::is_error) {
        preview.stopped = true;
        return preview;
    }
    // §7.1: `<name>...`, whose misses fail the run but keep what was found; §7.5 rule 3: `--as`.
    for name in &request.names {
        if !listed.iter().any(|(_, a)| &a.name == name) {
            preview.diagnostics.push(
                d(
                    "import/not-found",
                    format!("no agent named {name} to import {}", preview.place),
                )
                .with_fix("run escadre import to see what's there"),
            );
        }
    }
    if !request.names.is_empty() {
        listed.retain(|(_, a)| request.names.contains(&a.name));
        // Every name missed: the errors say it, and there's nothing to show (DECISIONS 83 (g)).
        if listed.is_empty() {
            preview.stopped = true;
            return preview;
        }
    }
    if let Some(new) = &request.rename {
        if request.names.len() != 1 {
            preview.diagnostics.push(
                d(
                    "import/as-needs-one",
                    "--as renames one agent, so name exactly one",
                )
                .with_fix("run escadre import reviewer --as reviewer-2"),
            );
            preview.stopped = true;
            return preview;
        }
        for (_, agent) in &mut listed {
            if agent.name_is_native {
                preview.diagnostics.push(
                    d(
                        "import/as-native",
                        format!(
                            "{}'s name comes from {}, so --as can't change it",
                            agent.name, agent.native
                        ),
                    )
                    .with_fix("rename the other agent in escadre.yaml first"),
                );
                preview.stopped = true;
                return preview;
            }
            agent.name = new.clone();
        }
    }
    let mut engine = Engine::new(inputs, request, &current, placement, all_hosts);
    for (provider, agent) in listed {
        let candidate = engine.candidate(provider.as_ref(), agent);
        preview.candidates.push(candidate);
    }
    preview.diagnostics.extend(engine.diagnostics);
    for candidate in &preview.candidates {
        if candidate.named && candidate.action == Action::Blocked {
            preview.diagnostics.push(d(
                "import/blocked",
                format!("{} can't be imported", candidate.name),
            ));
        }
    }
    for candidate in &preview.candidates {
        if candidate.action == Action::Import {
            preview.variables.extend(candidate.secrets.iter().cloned());
        }
    }
    let mut writes = engine.writes;
    writes.config_before = inputs.text.clone();
    writes.state_before = inputs.state_text.clone();
    writes.config_after = (!writes.entries.is_empty()).then_some(engine.text);
    // The values the config's agents use are held too: they mask what's printed.
    let secrets = Secrets::new(inputs.env.clone(), config);
    let values = resolve_values(&current, config, &secrets, ValueMode::Plan);
    (inputs.found)(&pairs(&values.values));
    for (name, value) in values.values {
        writes.values.entry(name).or_insert(value);
    }
    // Every other agent's plan is computed by `--yes` only, under the lock (§7.7): a preview
    // never reaches a host or an account for an agent it doesn't import.
    preview.writes = writes;
    preview
}

/// The values `agent`'s listing found that can mask what's printed: those M4's value rules
/// accept (DECISIONS 87). Any other can never be applied, nothing prints it, and its candidate is
/// blocked by the rule, which names the variable only.
fn maskable(agent: &ImportedAgent) -> Vec<(String, String)> {
    values_of(&agent.vars)
        .into_iter()
        .filter(|(_, value)| follows_value_rules(value))
        .collect()
}

/// `values` as name and value pairs, for `found`.
pub(crate) fn pairs(values: &BTreeMap<String, String>) -> Vec<(String, String)> {
    values.iter().map(|(k, v)| (k.clone(), v.clone())).collect()
}

/// `d` naming the host `key` it came from, when it doesn't yet.
fn on_host(mut d: Diagnostic, key: Option<&str>) -> Diagnostic {
    if let (Some(key), None) = (key, &d.host) {
        d.host = Some(key.to_string());
    }
    d
}

/// The checks of §7.5 and §7.6, one candidate at a time, each seeing what earlier ones add.
struct Engine<'a> {
    inputs: &'a ImportInputs<'a>,
    request: &'a ImportRequest,
    placement: Placement,
    /// Every host of an SSH target, the listed one first.
    hosts: Vec<String>,
    /// The config as it is.
    current: &'a Resolution,
    /// The config's own errors: only what a merge adds blocks (Decision 28).
    before: Vec<String>,
    /// Values from this process's environment, then `.env`, compared in memory only.
    secrets: Secrets,
    /// Whether `.env`'s problems were reported already.
    dotenv_reported: bool,
    /// `escadre.yaml` as it would be with the candidates accepted so far.
    text: String,
    raw: RawConfig,
    /// Variables this run gave a value to, with the value.
    taken: BTreeMap<String, String>,
    /// The tools this run adds to `escadre.yaml`, with the agent that brings each.
    brought: BTreeMap<String, String>,
    used: BTreeSet<String>,
    overlay: BTreeMap<PathBuf, String>,
    writes: Writes,
    diagnostics: Vec<Diagnostic>,
}

impl<'a> Engine<'a> {
    fn new(
        inputs: &'a ImportInputs<'a>,
        request: &'a ImportRequest,
        current: &'a Resolution,
        placement: Placement,
        hosts: Vec<String>,
    ) -> Engine<'a> {
        let before = current
            .all_diagnostics()
            .into_iter()
            .filter(Diagnostic::is_error)
            .map(|d| d.message)
            .collect();
        Engine {
            inputs,
            request,
            placement,
            hosts,
            current,
            before,
            secrets: Secrets::new(inputs.env.clone(), inputs.config),
            dotenv_reported: false,
            text: inputs.text.clone().unwrap_or_else(|| "version: 1\n".into()),
            raw: inputs.config.raw.clone(),
            taken: BTreeMap::new(),
            brought: BTreeMap::new(),
            used: used_variables(&inputs.config.raw),
            overlay: BTreeMap::new(),
            writes: Writes::default(),
            diagnostics: Vec::new(),
        }
    }

    fn blocked(
        &self,
        provider: &str,
        agent: &ImportedAgent,
        reasons: Vec<Unsupported>,
    ) -> Candidate {
        Candidate {
            name: agent.name.clone(),
            provider: provider.into(),
            target: self.request.on.clone(),
            native: agent.native.clone(),
            action: Action::Blocked,
            named: self.named(&agent.name),
            rights: Vec::new(),
            listens: Vec::new(),
            writes: Vec::new(),
            formatting: Vec::new(),
            reasons,
            secrets: Vec::new(),
        }
    }

    /// Named on the command line, under its own name or the one `--as` gave it.
    fn named(&self, name: &str) -> bool {
        self.request.names.iter().any(|n| n == name) || self.request.rename.as_deref() == Some(name)
    }

    /// The home of the placement: this machine's, or the listed host's.
    fn home(&self) -> String {
        match &self.placement {
            Placement::Host(key) => self
                .inputs
                .hosts
                .context(Some(key), &[], &[])
                .map(|c| c.home)
                .unwrap_or_default(),
            _ => self.inputs.host.home.clone(),
        }
    }

    /// A variable's value as the environment or `.env` gives it. A `.env` that can't be read
    /// is reported once (DECISIONS 43), and its names count as unknown: `Err`.
    fn set_value(&mut self, name: &str) -> Result<Option<String>, ()> {
        match self.secrets.get(name) {
            Ok(value) => Ok(value),
            Err(found) => {
                if !self.dotenv_reported {
                    self.diagnostics.extend(found);
                    self.dotenv_reported = true;
                }
                Err(())
            }
        }
    }

    fn candidate(&mut self, provider: &dyn Provider, mut agent: ImportedAgent) -> Candidate {
        let inputs = self.inputs;
        for (name, value) in maskable(&agent) {
            self.writes.values.insert(name, value);
        }
        let name_of = provider.name().to_string();
        let config = inputs.config;
        let state = inputs.state;
        let workspace_identity = agent.workspace.as_deref() == Some(agent.identity.as_str());
        // §7.5 rule 1: the same agent. A workspace can hold several agents whose names come from
        // their own files (kimi's agent files), so such a one is the same only by name too (R26).
        let home = self.home();
        let by_name = workspace_identity && agent.name_is_native;
        let same = self.current.agents.iter().find(|a| {
            a.spec.provider == name_of
                && a.target.as_ref().map(|t| t.name.clone()) == self.request.on
                && identity_of(a, workspace_identity, &home) == agent.identity
                && (!by_name || a.spec.name == agent.name)
        });
        if let Some(existing) = same {
            if recorded(state, &existing.spec.name) {
                let mut c = self.blocked(&name_of, &agent, Vec::new());
                c.name = existing.spec.name.clone();
                c.action = Action::Managed;
                return c;
            }
            agent.name = existing.spec.name.clone();
            return self.check(provider, agent, Some(existing));
        }
        // §7.5 rule 2: a free name.
        let in_file = config.raw.agents.get(&agent.name);
        let in_config = in_file.or_else(|| self.raw.agents.get(&agent.name));
        if in_config.is_some() || recorded(state, &agent.name) {
            let fix = match agent.name_is_native {
                true => format!(
                    "its name comes from {}, so rename the other agent in escadre.yaml first",
                    agent.native
                ),
                false => format!(
                    "import it under another name: escadre import {} --as {}-2",
                    agent.name, agent.name
                ),
            };
            let message = match in_config {
                Some(raw) => format!(
                    "{} is already in {} ({}{})",
                    agent.name,
                    config.file_name(),
                    raw.provider,
                    raw.workspace
                        .as_ref()
                        .map(|w| format!(", {w}"))
                        .unwrap_or_default()
                ),
                None => format!("{} is already in {}", agent.name, inputs.location),
            };
            let mut error = d("import/name-taken", message).with_fix(fix);
            if in_config.is_some() {
                error = error.with_path(vec!["agents".into(), agent.name.as_str().into()]);
            }
            if in_file.is_some() {
                error.location = Some(config.locate(&error.path));
            }
            self.diagnostics.push(error);
            let taken = Unsupported::new("", format!("{} is already taken", agent.name));
            return self.blocked(&name_of, &agent, vec![taken]);
        }
        self.check(provider, agent, None)
    }

    /// §7.4: the first free variable name for each secret the candidate moved to `vars`: the
    /// variables to set before `apply`, and the names it takes with their values, which count as
    /// taken for later candidates only once it's accepted. `Err` holds the blocked candidate.
    fn variables(
        &mut self,
        name_of: &str,
        agent: &mut ImportedAgent,
    ) -> Result<Named, Box<Candidate>> {
        let mut to_set = Vec::new();
        let mut taking: BTreeMap<String, String> = BTreeMap::new();
        let mut named: BTreeSet<String> = BTreeSet::new();
        for (var, slot) in slots(agent) {
            // A variable several places read is named once, by the first of them.
            if !named.insert(var.clone()) {
                continue;
            }
            let value = agent
                .vars
                .get(&var)
                .map(|s| s.expose().to_string())
                .unwrap_or_default();
            let candidates = variable_candidates(&agent.name, &slot);
            let mut free = None;
            for n in &candidates {
                let set = match self.set_value(n) {
                    Ok(set) => set,
                    Err(()) => {
                        let reason = Unsupported::new(
                            "",
                            "has a secret import can't name while .env can't be read",
                        );
                        return Err(Box::new(self.blocked(name_of, agent, vec![reason])));
                    }
                };
                // Read in `escadre.yaml` already: free only for the value it's set to, which
                // the next `apply` writes anyway (DECISIONS 91 (d)).
                let in_yaml = self.used.contains(n) && set.as_ref() != Some(&value);
                let this_run = self
                    .taken
                    .get(n)
                    .or(taking.get(n))
                    .is_some_and(|v| *v != value);
                let elsewhere = set.as_ref().is_some_and(|v| *v != value);
                // Another of its own secrets, not named yet, still goes by `n`.
                let its_own = *n != var && agent.vars.contains_key(n) && !taking.contains_key(n);
                if !in_yaml && !this_run && !elsewhere && !its_own {
                    free = Some((n.clone(), set.is_some()));
                    break;
                }
            }
            let Some((free, already)) = free else {
                let first = candidates.first().cloned().unwrap_or_default();
                self.diagnostics.push(
                    d(
                        "import/variable-taken",
                        format!(
                            "every name import tried for the secret of {} is taken: {}",
                            slot_path(&slot),
                            candidates.join(", ")
                        ),
                    )
                    .with_fix(format!(
                        "import {} under another name with --as, or unset {first} where you run escadre",
                        agent.name
                    )),
                );
                let reason = Unsupported::new("", "has a secret every variable name for is taken");
                return Err(Box::new(self.blocked(name_of, agent, vec![reason])));
            };
            rename_var(agent, &var, &free);
            taking.insert(free.clone(), value);
            let listed = to_set.iter().any(|s: &ImportedSecret| s.name == free);
            if !already
                && !listed
                && let Some(secret) = agent.secrets.iter().find(|s| s.name == free)
            {
                to_set.push(secret.clone());
            }
        }
        Ok((to_set, taking))
    }

    /// §7.4 to §7.6 for a candidate to import, or (`existing`) one to adopt, then its listing's
    /// warnings, at the place they were said before. An `import/literal-value` warning names the
    /// agent, and is dropped for a blocked candidate, since nothing of it is written (DECISIONS
    /// 91 (e)). `claude-managed-agents/own-skills` is dropped for an agent to adopt, since
    /// `escadre.yaml` already names it (DECISIONS 88 amendment).
    fn check(
        &mut self,
        provider: &dyn Provider,
        agent: ImportedAgent,
        existing: Option<&ResolvedAgent>,
    ) -> Candidate {
        let warnings = agent.warnings.clone();
        let at = self.diagnostics.len();
        let candidate = self.judge(provider, agent, existing);
        let blocked = candidate.action == Action::Blocked;
        let kept: Vec<Diagnostic> = warnings
            .into_iter()
            .filter_map(|w| match w.code.as_str() {
                "import/literal-value" if blocked => None,
                "import/literal-value" => Some(w.with_agent(candidate.name.as_str())),
                "claude-managed-agents/own-skills" if existing.is_some() => None,
                _ => Some(w),
            })
            .collect();
        self.diagnostics.splice(at..at, kept);
        candidate
    }

    /// `check` without the listing's warnings.
    fn judge(
        &mut self,
        provider: &dyn Provider,
        mut agent: ImportedAgent,
        existing: Option<&ResolvedAgent>,
    ) -> Candidate {
        let inputs = self.inputs;
        let name_of = provider.name().to_string();
        let config = inputs.config;
        let mut reasons: Vec<Unsupported> = agent.unsupported.clone();
        // A model import would write into `escadre.yaml` as it is, for every provider
        // (DECISIONS 91 (b)).
        if agent.model.as_deref().is_some_and(looks_secret) {
            reasons.push(
                Unsupported::new(
                    "",
                    "has a model that looks like it holds a secret, so it isn't shown",
                )
                .with_fix("set the model in the tool's settings to a model name, then rerun escadre import"),
            );
        }
        // What the provider can't import blocks it first, before any rule builds a fix from its
        // files (DECISIONS 87).
        if !reasons.is_empty() {
            return self.blocked(&name_of, &agent, reasons);
        }
        // §7.4: variable names.
        let (to_set, taking) = match existing {
            Some(_) => Default::default(),
            None => match self.variables(&name_of, &mut agent) {
                Ok(named) => named,
                Err(blocked) => return *blocked,
            },
        };
        // §7.5 rule 4: files, tools and channels; the entry.
        let (writes, files, entries, adopted) = match existing {
            Some(existing) => {
                let named = self.named_files(&existing.spec.name);
                (Vec::new(), Vec::new(), Vec::new(), named)
            }
            None => match self.entries(&name_of, &agent) {
                Ok(planned) => planned,
                Err(blocked) => return *blocked,
            },
        };
        let dir = config.dir.clone();
        // §7.6 steps 1 and 2: the spec, merged into the config, through every check.
        let text = match add_entries(Some(&self.text), &entries, &config.file_name()) {
            Ok(text) => text,
            Err(error) => {
                self.diagnostics.push(*error);
                let reason = Unsupported::new("", "can't be added to escadre.yaml");
                return self.blocked(&name_of, &agent, vec![reason]);
            }
        };
        let loaded = load_config_source(&text, &config.path, &config.display_path);
        let Some(mut merged) = loaded.config else {
            reasons.extend(
                loaded
                    .diagnostics
                    .iter()
                    .filter(|d| d.is_error())
                    .map(|d| Unsupported::new("", d.message.clone())),
            );
            return self.blocked(&name_of, &agent, reasons);
        };
        merged.overlay = self.overlay.clone();
        for (path, content) in &files {
            merged.overlay.insert(dir.join(path), content.clone());
        }
        let resolution = resolve_config(&merged, inputs.providers, inputs.host);
        let name = agent.name.clone();
        let errors: Vec<Diagnostic> = resolution
            .all_diagnostics()
            .into_iter()
            .filter(|d| d.is_error() && !self.before.contains(&d.message))
            .collect();
        if !errors.is_empty() {
            reasons.extend(errors.iter().map(|d| {
                let row = Unsupported::new("", d.message.clone());
                match &d.fix {
                    Some(fix) => row.with_fix(fix.clone()),
                    None => row,
                }
            }));
            return self.blocked(&name_of, &agent, reasons);
        }
        let Some(resolved) = resolution.agents.iter().find(|a| a.spec.name == name) else {
            reasons.push(Unsupported::new("", "doesn't pass validate"));
            return self.blocked(&name_of, &agent, reasons);
        };
        // §7.6 step 3: values. An imported agent's are the ones its listing found, under their
        // final names (free, so never another value the environment holds); an adopted one's
        // come from the environment and `.env` only.
        let mut env = inputs.env.clone();
        if existing.is_none() {
            for (var, value) in values_of(&agent.vars) {
                env.insert(var, value);
            }
        }
        let secrets = Secrets::new(env, &merged);
        let values = resolve_values(&resolution, &merged, &secrets, ValueMode::Plan);
        (inputs.found)(&pairs(&values.values));
        let mut vars: BTreeMap<String, String> = BTreeMap::new();
        // Its own problems: those naming a variable it materializes, and a `.env` it needs a
        // value from that can't be read.
        let needs_dotenv = resolved
            .materialized
            .iter()
            .any(|v| values.unusable.contains(v));
        let own = |d: &Diagnostic| {
            d.is_error()
                && ((needs_dotenv && d.code.starts_with("dotenv/"))
                    || resolved
                        .materialized
                        .iter()
                        .any(|v| d.message.contains(v.as_str())))
        };
        let mut problems: Vec<Diagnostic> = values
            .diagnostics
            .iter()
            .filter(|d| own(d))
            .cloned()
            .collect();
        for var in &resolved.materialized {
            match values.values.get(var) {
                Some(value) => {
                    vars.insert(var.clone(), value.clone());
                }
                None if values.unusable.contains(var) => {}
                None => {
                    // §7.6: the resource whose placeholder render holds `${var}`, labelled as
                    // `plan` shows it.
                    let placeholder = Secret::placeholder(var);
                    let host = match &self.placement {
                        Placement::Host(key) => Some(key.as_str()),
                        _ => None,
                    };
                    let file = resolved
                        .resources
                        .iter()
                        .find(|r| r.content.contains(placeholder.expose()))
                        .map(|r| display_label(host, &r.label))
                        .unwrap_or_default();
                    reasons.push(
                        Unsupported::new(
                            "",
                            format!("{var} isn't set, so import can't compare {file}"),
                        )
                        .with_fix("export it, or add it to .env next to escadre.yaml, then rerun escadre import"),
                    );
                }
            }
        }
        let texts = plan_texts(
            &merged,
            &resolution.agents,
            &Default::default(),
            inputs.state,
        );
        problems.extend(
            values
                .collisions(texts.iter().map(String::as_str), &merged)
                .into_iter()
                .filter(|d| own(d)),
        );
        reasons.extend(
            problems
                .iter()
                .map(|d| Unsupported::new("", d.message.clone())),
        );
        if !reasons.is_empty() {
            return self.blocked(&name_of, &agent, reasons);
        }
        // Steps 4 to 6 on each placement.
        let round = self.round_trip(provider, &agent, resolved, &merged, &vars, &mut reasons);
        if !reasons.is_empty() {
            return self.blocked(&name_of, &agent, reasons);
        }
        // Accepted: what `--yes` writes.
        let target = self.request.on.clone();
        let rights_state = RightsState::from_rights(&resolved.spec.rights);
        let mut resources = indexmap::IndexMap::new();
        for (id, r) in round.records.iter().filter(|(_, r)| r.channel.is_none()) {
            resources.insert(id.clone(), r.clone());
        }
        for (id, r) in round.records.iter().filter(|(_, r)| r.channel.is_some()) {
            resources.insert(id.clone(), r.clone());
        }
        let mut bots: Vec<String> = Vec::new();
        for bot in round.records.iter().filter_map(|(_, r)| r.bot.clone()) {
            if !bots.contains(&bot) {
                bots.push(bot);
            }
        }
        let listens: Vec<String> = resolved
            .spec
            .channels
            .iter()
            .map(|c| c.name().to_string())
            .collect();
        let record = AgentState {
            provider: name_of.clone(),
            target: target.clone(),
            // As apply records it, so the agent's files can be removed once it's dropped
            // (DECISIONS 182 (a)).
            workspace: match target {
                None => resolved
                    .spec
                    .workspace
                    .as_deref()
                    .map(crate::paths::recorded_workspace),
                Some(_) => None,
            },
            owner: resolved.owner.clone(),
            audience: resolved.audience,
            rights: rights_state.clone(),
            listens: listens.clone(),
            // What `plan --offline` compares with, once the config after the import uses team
            // features (§7.8).
            inputs: match team_features(&merged) {
                true => crate::inputs::inputs(resolved, &merged, inputs.providers),
                false => indexmap::IndexMap::new(),
            },
            resources,
            retiring: None,
        };
        self.writes.records.push((name.clone(), record));
        self.writes.bots.extend(bots);
        self.writes.files.extend(files.iter().cloned());
        self.writes.adopted.extend(adopted);
        self.writes.entries.extend(entries.iter().cloned());
        for tool in entries.iter().filter(|e| e.section == Section::Tools) {
            self.brought.insert(tool.name.clone(), name.clone());
        }
        self.writes.seen.extend(round.seen);
        self.writes
            .formatting
            .insert(name.clone(), round.formatting_ids);
        self.writes.plan_values.extend(vars.clone());
        self.writes.values.extend(vars);
        self.taken.extend(taking);
        for (path, content) in &files {
            self.overlay.insert(dir.join(path), content.clone());
        }
        if !entries.is_empty() {
            self.text = text;
            self.raw = merged.raw.clone();
            self.used = used_variables(&self.raw);
        }
        let named = self.named(&name);
        let (action, rights, listens, writes) = match existing {
            Some(_) => (Action::Adopt, Vec::new(), Vec::new(), Vec::new()),
            None => (
                Action::Import,
                diff_rights(&RightsState::default(), &rights_state),
                listens,
                writes,
            ),
        };
        Candidate {
            name,
            provider: name_of,
            target,
            native: agent.native.clone(),
            action,
            named,
            rights,
            listens,
            writes,
            formatting: round.formatting,
            reasons: Vec::new(),
            secrets: to_set,
        }
    }

    /// §7.5 rule 4: the role file, skill folders, tools and channels a new agent needs, and its
    /// entry: the `+ <path>` lines, the files to create and the entries to add. `Err` holds the
    /// blocked candidate.
    fn entries(&mut self, name_of: &str, agent: &ImportedAgent) -> Result<Planned, Box<Candidate>> {
        let config = self.inputs.config;
        let dir = config.dir.clone();
        let mut writes = Vec::new();
        let mut files: Vec<(String, String)> = Vec::new();
        let mut entries: Vec<NewEntry> = Vec::new();
        let mut adopted: Vec<AdoptedFile> = Vec::new();
        let taken = |engine: &mut Engine, path: String| {
            engine.diagnostics.push(
                d(
                    "import/file-taken",
                    format!("{path} already exists with other content"),
                )
                .with_fix("move it, or import under another name with --as"),
            );
            let reason = Unsupported::new(path, "already exists with other content");
            Box::new(engine.blocked(name_of, agent, vec![reason]))
        };
        // DECISIONS 89: never through a link that leads out of the project, or to nothing;
        // judged before what the file holds, since what's behind the link isn't the project's.
        let linked = |engine: &mut Engine, path: &str| {
            let (error, reason) = through_link(&dir, path)?;
            engine.diagnostics.push(error);
            Some(Box::new(engine.blocked(name_of, agent, vec![reason])))
        };
        let role_path = format!("roles/{}.md", agent.name);
        let role_text = role_file(&agent.role);
        if let Some(blocked) = linked(self, &role_path) {
            return Err(blocked);
        }
        match on_disk(&dir.join(&role_path)) {
            OnDisk::Missing => files.push((role_path.clone(), role_text.clone())),
            OnDisk::File(text) if text == role_text => {
                adopted.push((role_path.clone(), dir.join(&role_path), Adopted::File(text)));
            }
            _ => return Err(taken(self, role_path)),
        }
        writes.push(role_path.clone());
        let mut skill_paths = Vec::new();
        for skill in &agent.skills {
            let mut ours: Vec<(String, String)> = skill
                .files
                .iter()
                .map(|f| (f.path.clone(), f.content.clone()))
                .collect();
            ours.sort();
            let first = format!("skills/{}", skill.name);
            let second = format!("skills/{}/{}", agent.name, skill.name);
            // Each place is judged for links first, then for what it holds.
            let mut chosen = None;
            for base in [first, second] {
                if let Some(blocked) = linked(self, &format!("{base}/SKILL.md")) {
                    return Err(blocked);
                }
                if let Some(fresh) = self.skill_place(&base, &ours, &files) {
                    chosen = Some((base, fresh));
                    break;
                }
            }
            let Some((base, fresh)) = chosen else {
                return Err(taken(self, format!("skills/{}/", skill.name)));
            };
            if fresh {
                for file in &skill.files {
                    files.push((format!("{base}/{}", file.path), file.content.clone()));
                }
            } else if let Some(found) = skill_folder(&dir.join(&base)) {
                // On disk (not only planned by this run): yours, used as it is.
                adopted.push((format!("{base}/"), dir.join(&base), Adopted::Folder(found)));
            }
            writes.push(format!("{base}/"));
            skill_paths.push(format!("./{base}"));
        }
        // And never through a link deeper in a skill folder (DECISIONS 89).
        for (path, _) in &files {
            if let Some(blocked) = linked(self, path) {
                return Err(blocked);
            }
        }
        for tool in &agent.tools {
            let t = tool.name();
            match self.raw.tools.get(t) {
                Some(raw) if tool_matches(raw, tool) => {}
                Some(_) => {
                    let file = config.file_name();
                    let native = tool_file(agent, &self.home());
                    // Brought by an earlier candidate of this run, or in the file (DECISIONS 91 (c)).
                    let (message, row, fix) = match self.brought.get(t) {
                        Some(other) => (
                            format!(
                                "{}'s {t} server differs from the {t} tool {other} brings in this run",
                                agent.name
                            ),
                            format!("differs from the {t} tool {other} brings in this run"),
                            format!(
                                "make them match, rename the server in {native}, or name the agents you want to import"
                            ),
                        ),
                        None => (
                            format!(
                                "tools.{t} in {file} differs from {}'s {t} server",
                                agent.name
                            ),
                            format!("differs from the one in {file}"),
                            format!("make them match, or rename the server in {native}"),
                        ),
                    };
                    self.diagnostics.push(
                        d("import/tool-taken", message)
                            .with_fix(fix)
                            .with_path(vec!["tools".into(), t.into()]),
                    );
                    let reason = Unsupported::new(format!("tools.{t}"), row);
                    return Err(Box::new(self.blocked(name_of, agent, vec![reason])));
                }
                None => {
                    entries.push(tool_entry(tool));
                    writes.push(format!("tools.{t}"));
                }
            }
        }
        for channel in &agent.channels {
            let c = channel.name();
            let listened = self
                .raw
                .agents
                .values()
                .any(|a| a.listens.iter().any(|l| l == c));
            match self.raw.channels.get(c) {
                Some(_) if channel_matches(&self.raw, channel) && !listened => {}
                Some(_) => {
                    self.diagnostics.push(
                        d(
                            "import/channel-taken",
                            format!(
                                "channels.{c} in {} differs from the one {} uses, or another agent listens to it",
                                config.file_name(),
                                agent.name
                            ),
                        )
                        .with_fix(channel_fix(agent, c, &self.home()))
                        .with_path(vec!["channels".into(), c.into()]),
                    );
                    let reason = Unsupported::new(format!("channels.{c}"), "is taken");
                    return Err(Box::new(self.blocked(name_of, agent, vec![reason])));
                }
                None => {
                    entries.push(channel_entry(channel));
                    writes.push(format!("channels.{c}"));
                }
            }
        }
        let remote = matches!(self.placement, Placement::Host(_));
        let mut fields: Vec<(String, Field)> =
            vec![("provider".into(), Field::Scalar(name_of.to_string()))];
        if let Some(owner) = self.inputs.owner {
            fields.push(("owner".into(), Field::Scalar(owner.to_string())));
        }
        if let Some(on) = &self.request.on {
            fields.push(("on".into(), Field::Scalar(on.clone())));
        }
        if let Some(w) = &agent.workspace {
            let shown = shown_workspace(w, &dir, &self.home(), remote);
            fields.push(("workspace".into(), Field::Scalar(shown)));
        }
        if let Some(model) = &agent.model {
            fields.push(("model".into(), Field::Scalar(model.clone())));
        }
        fields.push(("role".into(), Field::Scalar(format!("./{role_path}"))));
        if !skill_paths.is_empty() {
            fields.push(("skills".into(), Field::List(skill_paths)));
        }
        if !agent.tools.is_empty() {
            let names = agent.tools.iter().map(|t| t.name().to_string()).collect();
            fields.push(("tools".into(), Field::List(names)));
        }
        let rights = &agent.rights;
        let levels: Vec<(String, Field)> = [
            ("allow", &rights.allow),
            ("ask", &rights.ask),
            ("deny", &rights.deny),
        ]
        .into_iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(level, list)| (level.to_string(), Field::List(list.clone())))
        .collect();
        if !levels.is_empty() {
            fields.push(("rights".into(), Field::Map(levels)));
        }
        if !agent.channels.is_empty() {
            let names = agent
                .channels
                .iter()
                .map(|c| c.name().to_string())
                .collect();
            fields.push(("listens".into(), Field::List(names)));
        }
        entries.push(NewEntry {
            section: Section::Agents,
            name: agent.name.clone(),
            fields,
        });
        Ok((writes, files, entries, adopted))
    }

    /// The role file and skill folders `escadre.yaml` names for the agent `name`, as they are now,
    /// named as written there (without a leading `./`).
    fn named_files(&self, name: &str) -> Vec<AdoptedFile> {
        let config = self.inputs.config;
        let home = &self.inputs.host.home;
        let Some(raw) = config.raw.agents.get(name) else {
            return Vec::new();
        };
        let shown = |written: &str| written.trim_start_matches("./").to_string();
        let mut found = Vec::new();
        let role = resolve_path(&raw.role, &config.dir, home);
        if let OnDisk::File(text) = on_disk(&role) {
            found.push((shown(&raw.role), role, Adopted::File(text)));
        }
        for skill in &raw.skills {
            let path = resolve_path(skill, &config.dir, home);
            if let Some(files) = skill_folder(&path) {
                let name = format!("{}/", shown(skill).trim_end_matches('/'));
                found.push((name, path, Adopted::Folder(files)));
            }
        }
        found
    }

    /// Whether the skill folder `base` (relative to the config's directory) can hold `ours`:
    /// `Some(true)` when it's free, so written; `Some(false)` when it already holds exactly
    /// `ours`, on disk or planned by this run, so used as it is; `None` when it's taken, or
    /// inside a skill folder. A folder is either planned whole or not at all, so the overlay
    /// always holds a planned folder's complete content (`resolve` reads a folder from the
    /// overlay only when its `SKILL.md` is there).
    fn skill_place(
        &self,
        base: &str,
        ours: &[(String, String)],
        files: &[(String, String)],
    ) -> Option<bool> {
        let dir = &self.inputs.config.dir;
        let root = dir.join(base);
        // The files this run plans under `base`, earlier candidates' and this one's.
        let planned_under = |prefix: &Path| -> Vec<(String, String)> {
            let planned = self.overlay.iter().map(|(p, c)| (p.clone(), c));
            let mine = files.iter().map(|(p, c)| (dir.join(p), c));
            planned
                .chain(mine)
                .filter_map(|(path, content)| {
                    let rest = path.strip_prefix(prefix).ok()?;
                    let parts: Vec<&str> = rest.iter().filter_map(|p| p.to_str()).collect();
                    (!parts.is_empty()).then(|| (parts.join("/"), content.clone()))
                })
                .collect()
        };
        // Never inside another skill folder, on disk or planned.
        let skills = dir.join("skills");
        let mut above = root.parent();
        while let Some(folder) = above.filter(|f| f.starts_with(&skills) && *f != skills) {
            let skill_md = folder.join("SKILL.md");
            if skill_md.symlink_metadata().is_ok()
                || planned_under(folder).iter().any(|(p, _)| p == "SKILL.md")
            {
                return None;
            }
            above = folder.parent();
        }
        let planned = planned_under(&root);
        let on_disk = root.symlink_metadata().is_ok();
        if !on_disk && planned.is_empty() {
            return Some(true);
        }
        let mut have = match on_disk {
            true => skill_folder(&root)?,
            false => Vec::new(),
        };
        for (path, content) in planned {
            if have.iter().any(|(p, _)| *p == path) {
                return None;
            }
            have.push((path, content));
        }
        have.sort();
        (have == ours).then_some(false)
    }

    /// §7.6 steps 4 to 6 on every placement of `resolved`: `inspect`, then each rendered
    /// resource read back and compared the way `plan` compares it (`seen`, against the
    /// placeholder render), then the listed files nothing renders, on the listed placement only
    /// (plan Decision 34). Every host is compared with the render, so a host that differs reads
    /// `<host>:<label> differs from what Escadre would write` (DECISIONS 73, R25).
    fn round_trip(
        &mut self,
        provider: &dyn Provider,
        agent: &ImportedAgent,
        resolved: &ResolvedAgent,
        merged: &LoadedConfig,
        vars: &BTreeMap<String, String>,
        reasons: &mut Vec<Unsupported>,
    ) -> RoundTrip {
        let mut round = RoundTrip::default();
        let inputs = self.inputs;
        let name_of = provider.name();
        let places: Vec<Placement> = match &self.placement {
            Placement::Host(_) => self.hosts.iter().cloned().map(Placement::Host).collect(),
            other => vec![other.clone()],
        };
        // Resources compared: an agent with none would pass unseen.
        let mut compared = 0;
        for (n, place) in agent_placements(resolved, inputs.providers)
            .iter()
            .filter(|p| places.contains(p))
            .enumerate()
        {
            let (key, account) = match place {
                Placement::Local => (None, None),
                Placement::Host(key) => (Some(key.as_str()), None),
                Placement::Account(var) => (None, Some(var.as_str())),
            };
            // Located in the config that holds the new entry, as `plan` will locate them.
            let state = inputs.state;
            for d in inspect_on(resolved, place, vars, inputs.hosts, state, Some(merged)) {
                if d.is_error() {
                    let row = Unsupported::new("", d.message.clone());
                    reasons.push(match &d.fix {
                        Some(fix) => row.with_fix(fix.clone()),
                        None => row,
                    });
                } else {
                    self.diagnostics.push(d);
                }
            }
            if !reasons.is_empty() {
                return round;
            }
            let ctx = match account {
                Some(var) => inputs.hosts.account(name_of, var),
                None => provider_context(inputs.hosts, key, provider, &resolved.materialized),
            };
            let ctx = match ctx {
                Ok(ctx) => ctx,
                Err(error) => {
                    reasons.push(Unsupported::new("", error.to_string()));
                    return round;
                }
            };
            // Reading never writes, a plugin's `fs/*` calls included (DECISIONS 78).
            let fs = ReadOnlyFs::new(ctx.fs, name_of, "importing");
            let ctx = ctx.with_fs(&fs);
            // The placeholder render, as `plan` makes it (DECISIONS 47: never the value render).
            let rendered: Vec<Resource> = match key {
                None => resolved.resources.clone(),
                Some(_) => {
                    let spec = placed(&resolved.spec, key, &ctx.home);
                    match provider.render(&spec, &ctx.host()) {
                        Ok(r) => r,
                        Err(error) => {
                            reasons.push(Unsupported::new("", error.to_string()));
                            return round;
                        }
                    }
                }
            };
            let reached = key.and_then(|k| inputs.hosts.host(k));
            for resource in &rendered {
                let label = display_label(key, &resource.label);
                compared += 1;
                let actual = match provider.read(&resource.id, &ctx) {
                    Ok(actual) => actual,
                    Err(error) => {
                        reasons.push(Unsupported::new(label, error.to_string()));
                        continue;
                    }
                };
                round.seen.push(Seen {
                    provider: name_of.to_string(),
                    placement: place.clone(),
                    id: resource.id.clone(),
                    label: label.clone(),
                    materialized: resolved.materialized.clone(),
                    content: actual.clone(),
                });
                let id = match account {
                    Some(var) => account_id(var, &resource.id),
                    None => located_id(key, &resource.id),
                };
                // R14: a file another state record holds would be recorded twice.
                if let Some(holder) = self.holder(&id) {
                    reasons.push(Unsupported::new(
                        label.clone(),
                        format!(
                            "is recorded for {} in {}",
                            shown::agent(holder),
                            self.inputs.location
                        ),
                    ));
                    continue;
                }
                // The materialized variables it holds, as `plan` finds them.
                let held: Vec<String> = resolved
                    .materialized
                    .iter()
                    .filter(|n| resource.content.contains(Secret::placeholder(n).expose()))
                    .cloned()
                    .collect();
                let Some(actual) = actual else {
                    reasons.push(Unsupported::new(
                        label,
                        "is missing, and Escadre would write it",
                    ));
                    continue;
                };
                let masked = seen(&actual, &held, vars).into_owned();
                if masked != resource.content {
                    let same = |text: &str| provider.normalize(&resource.id, text);
                    match (same(&masked), same(&resource.content)) {
                        (Ok(a), Ok(b)) if a == b => {
                            round.formatting.push(Formatting {
                                host: key.map(String::from),
                                label: resource.label.clone(),
                            });
                            round.formatting_ids.push(id.clone());
                        }
                        (Err(error), _) | (_, Err(error)) => {
                            reasons.push(Unsupported::new("", error.to_string()));
                            continue;
                        }
                        _ => {
                            reasons.push(Unsupported::new(
                                label,
                                "differs from what Escadre would write",
                            ));
                            continue;
                        }
                    }
                }
                let bot = resource.channel.as_ref().and_then(|c| {
                    resolved
                        .spec
                        .channels
                        .iter()
                        .find(|s| s.name() == c)
                        .map(|s| s.bot().to_string())
                });
                // R14: a bot another state record holds would have two holders.
                // Once per channel, though its account and bindings each carry it.
                if let (Some(bot), Some(channel)) = (&bot, &resource.channel)
                    && let Some(holder) = self.bot_holder(bot)
                {
                    let taken = Unsupported::new(format!("channels.{channel}"), "is taken");
                    if !reasons.contains(&taken) {
                        self.diagnostics.push(d(
                            "import/channel-taken",
                            format!(
                                "{bot} is recorded for {} in {}",
                                shown::agent(holder),
                                self.inputs.location
                            ),
                        ));
                        reasons.push(taken);
                    }
                    continue;
                }
                // Where the file is now, as apply records a file it writes (DECISIONS 184).
                let folder = (key.is_none() && account.is_none())
                    .then(|| crate::fs::written_folder(&id))
                    .flatten();
                round.records.push((
                    id,
                    ResourceState {
                        label: resource.label.clone(),
                        folder,
                        host: key.map(String::from),
                        user: reached.and_then(|h| h.user.clone()),
                        port: reached.and_then(|h| h.port),
                        account: account.map(String::from),
                        channel: resource.channel.clone(),
                        bot,
                        vars: held,
                        hash: hash_content(&masked),
                    },
                ));
            }
            // Step 6: nothing left over, judged where the listing looked.
            if n == 0 {
                let ids: Vec<&str> = rendered.iter().map(|r| r.id.as_str()).collect();
                for file in agent.files.iter().filter(|f| !ids.contains(&f.as_str())) {
                    let shown = tilde(file.trim_start_matches("file:"), &ctx.home);
                    reasons.push(
                        Unsupported::new(
                            display_label(key, &shown),
                            "isn't something Escadre writes for this agent, so it would stay as it is",
                        )
                        .with_fix("remove it, then rerun escadre import"),
                    );
                }
            }
        }
        if compared == 0 && reasons.is_empty() {
            reasons.push(Unsupported::new(
                "",
                "has nothing import can compare with what Escadre would write",
            ));
        }
        round
    }

    /// The agent another state record holding the located id `id` belongs to.
    fn holder(&self, id: &str) -> Option<&str> {
        every_record(self.inputs.state)
            .find(|(_, agent)| agent.records().any(|r| r.resources.contains_key(id)))
            .map(|(name, _)| name.as_str())
    }

    /// The agent another state record holding the bot `bot` belongs to.
    fn bot_holder(&self, bot: &str) -> Option<&str> {
        every_record(self.inputs.state)
            .find(|(_, agent)| {
                agent
                    .records()
                    .any(|r| r.resources.values().any(|s| s.bot.as_deref() == Some(bot)))
            })
            .map(|(name, _)| name.as_str())
    }
}

/// Whether `state` records `name`, applied or imported (M9 spec §7.7).
fn recorded(state: &State, name: &str) -> bool {
    state.agents.contains_key(name) || state.imported.contains_key(name)
}

/// Every record of `state`: `agents`, then `imported`.
fn every_record(state: &State) -> impl Iterator<Item = (&String, &AgentState)> {
    state.agents.iter().chain(&state.imported)
}

/// What the round trip of one candidate found.
#[derive(Default)]
struct RoundTrip {
    formatting: Vec<Formatting>,
    formatting_ids: Vec<String>,
    /// Each rendered resource's located id and record, in render order.
    records: Vec<(String, ResourceState)>,
    seen: Vec<Seen>,
}

/// DECISIONS 89: the error and the candidate's row for the first link on the way to `path`
/// (relative to `dir`) that import mustn't write through: one leading outside the project, or to
/// nothing.
pub(crate) fn through_link(dir: &Path, path: &str) -> Option<(Diagnostic, Unsupported)> {
    let (link, why) = link_on_the_way(dir, path)?;
    let (code, message, fix) = match why {
        Link::Outside => (
            "import/outside",
            format!("leads outside this project, so import won't use {path} through it"),
            "replace the link with a folder in this project, then rerun escadre import",
        ),
        Link::Dangling => (
            "import/dangling-link",
            format!("is a link to nothing, so import can't write {path} through it"),
            "remove the link, then rerun escadre import",
        ),
    };
    let error = d(code, format!("{link} {message}")).with_fix(fix);
    Some((error, Unsupported::new(link, message)))
}

/// The native file that defines `agent`'s tools, as messages name it: its `.mcp.json`,
/// `config.toml` or `config.yaml`, else where the tool shows the agent.
fn tool_file(agent: &ImportedAgent, home: &str) -> String {
    agent
        .files
        .iter()
        .map(|id| {
            id.trim_start_matches("file:")
                .split('#')
                .next()
                .unwrap_or_default()
        })
        .find(|path| {
            path.ends_with("/.mcp.json")
                || path.ends_with("/config.toml")
                || path.ends_with("/config.yaml")
        })
        .map(|path| tilde(path, home))
        .unwrap_or_else(|| agent.native.clone())
}

/// `import/channel-taken`'s fix for `agent`'s channel `c` (§7.5 rule 4): a Hermes profile renames
/// its block in the `.env` its listing names; an OpenClaw entry its account and bindings.
fn channel_fix(agent: &ImportedAgent, c: &str, home: &str) -> String {
    let block = format!("#escadre:channels.{c}");
    let env = agent.files.iter().find_map(|id| {
        id.strip_prefix("file:")?
            .strip_suffix(&block)
            .filter(|path| path.ends_with("/.env"))
    });
    match env {
        Some(path) => format!(
            "rename the block to channels.<other name> in {}",
            tilde(path, home)
        ),
        None => "rename the account and its bindings in openclaw.json".to_string(),
    }
}

/// What a path in your project holds.
enum OnDisk {
    Missing,
    File(String),
    /// A directory, a link, or a file that can't be read.
    Other,
}

fn on_disk(path: &Path) -> OnDisk {
    match path.symlink_metadata() {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => OnDisk::Missing,
        Ok(meta) if meta.is_file() => match std::fs::read_to_string(path) {
            Ok(text) => OnDisk::File(text),
            Err(_) => OnDisk::Other,
        },
        _ => OnDisk::Other,
    }
}

/// The files of the skill folder `root` as `resolve` reads them (hidden entries and symbolic
/// links skipped, R16), as sorted (posix path, content); `None` when it isn't a readable folder.
fn skill_folder(root: &Path) -> Option<Vec<(String, String)>> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<(String, String)>) -> Option<()> {
        for entry in std::fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name().to_str()?.to_string();
            if name.starts_with('.') {
                continue;
            }
            let relative = match prefix {
                "" => name,
                _ => format!("{prefix}/{name}"),
            };
            let kind = entry.file_type().ok()?;
            if kind.is_dir() {
                walk(&entry.path(), &relative, out)?;
            } else if kind.is_file() {
                out.push((relative, std::fs::read_to_string(entry.path()).ok()?));
            }
        }
        Some(())
    }
    if !root.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let mut out = Vec::new();
    walk(root, "", &mut out)?;
    out.sort();
    Some(out)
}

// Output (§7.8).

const REWRITE: &str = "(Escadre will rewrite its formatting on the next apply)";

fn label_of(f: &Formatting) -> String {
    display_label(f.host.as_deref(), &f.label)
}

/// The preview: one line per candidate and what follows it, the variables, the summary.
pub fn render_preview(preview: &Preview, color: bool) -> String {
    let candidates = &preview.candidates;
    if candidates.is_empty() {
        return format!("\n  No agents to import {}.\n", preview.place);
    }
    let width = |f: fn(&Candidate) -> &str| {
        candidates
            .iter()
            .map(|c| f(c).chars().count())
            .max()
            .unwrap_or(0)
    };
    let (aw, pw) = (width(|c| &c.name), width(|c| &c.provider));
    let mut out = String::from("\n");
    for c in candidates {
        let symbol = match c.action {
            Action::Import => green(color, "+"),
            Action::Adopt => yellow(color, "~"),
            Action::Managed => dim(color, "="),
            Action::Blocked => red(color, "✕"),
        };
        let on = c
            .target
            .as_ref()
            .map(|t| format!("  on {t}"))
            .unwrap_or_default();
        let note = match c.action {
            Action::Adopt => format!("  {}", dim(color, "(in escadre.yaml, not in state yet)")),
            Action::Managed => format!("  {}", dim(color, "(already managed)")),
            _ => String::new(),
        };
        out.push_str(&format!(
            "  {symbol} {:<aw$}  {:<pw$}  {}{on}{note}\n",
            c.name, c.provider, c.native
        ));
        for right in &c.rights {
            let sign = match right.sign {
                Sign::Plus => green(color, "+"),
                _ => red(color, "-"),
            };
            out.push_str(&format!(
                "      {sign} {:<5}  {}\n",
                right.level.as_str(),
                right.right
            ));
        }
        for channel in &c.listens {
            out.push_str(&format!("      {} listens  {channel}\n", green(color, "+")));
        }
        for write in &c.writes {
            out.push_str(&format!("      {} {write}\n", green(color, "+")));
        }
        for f in &c.formatting {
            out.push_str(&format!(
                "      {} {}  {}\n",
                yellow(color, "~"),
                label_of(f),
                dim(color, REWRITE)
            ));
        }
        let shown = if c.named {
            c.reasons.len()
        } else {
            c.reasons.len().min(1)
        };
        for reason in &c.reasons[..shown] {
            let text = match reason.label.is_empty() {
                true => reason.message.clone(),
                false => format!("{} {}", reason.label, reason.message),
            };
            out.push_str(&format!("      {text}\n"));
            if let Some(fix) = &reason.fix {
                out.push_str(&format!("        {}\n", cyan(color, &format!("→ {fix}"))));
            }
        }
        if c.reasons.len() > shown {
            out.push_str(&format!(
                "      and {} more: run escadre import {} to see them\n",
                c.reasons.len() - shown,
                c.name
            ));
        }
    }
    if !preview.variables.is_empty() {
        let w = preview
            .variables
            .iter()
            .map(|v| v.name.chars().count())
            .max()
            .unwrap_or(0);
        out.push_str("\n  Variables to set before escadre apply:\n");
        for v in &preview.variables {
            out.push_str(&format!("    {:<w$}  {}\n", v.name, v.from));
        }
    }
    let count = |a: Action| candidates.iter().filter(|c| c.action == a).count();
    let parts: Vec<String> = [
        (Action::Import, "to import"),
        (Action::Adopt, "to adopt"),
        (Action::Managed, "already managed"),
        (Action::Blocked, "can't be imported"),
    ]
    .into_iter()
    .filter(|(a, _)| count(*a) > 0)
    .map(|(a, words)| format!("{} {words}", count(a)))
    .collect();
    out.push_str(&format!("\n  {}\n", parts.join(", ")));
    out
}

/// The hint after a preview without `--yes`, when something can be imported or adopted.
pub fn render_hint(preview: &Preview) -> String {
    let n = preview
        .candidates
        .iter()
        .filter(|c| matches!(c.action, Action::Import | Action::Adopt))
        .count();
    match n {
        0 => String::new(),
        1 => "  Run escadre import --yes to bring it under management.\n".to_string(),
        _ => "  Run escadre import --yes to bring them under management.\n".to_string(),
    }
}

/// What `--yes` prints after the preview (§7.8).
pub fn render_applied(preview: &Preview, color: bool) -> String {
    let done: Vec<&Candidate> = preview
        .candidates
        .iter()
        .filter(|c| matches!(c.action, Action::Import | Action::Adopt))
        .collect();
    let width =
        |f: fn(&Candidate) -> &str| done.iter().map(|c| f(c).chars().count()).max().unwrap_or(0);
    let (aw, pw) = (width(|c| &c.name), width(|c| &c.provider));
    let mut out = String::from("\n");
    for c in &done {
        let word = match c.action {
            Action::Import => "imported",
            _ => "adopted",
        };
        out.push_str(&format!(
            "  {} {:<aw$}  {:<pw$}  {word}\n",
            green(color, "✓"),
            c.name,
            c.provider
        ));
    }
    let updates: Vec<(&str, String)> = done
        .iter()
        .flat_map(|c| c.formatting.iter().map(|f| (c.name.as_str(), label_of(f))))
        .collect();
    if !updates.is_empty() {
        let nw = updates
            .iter()
            .map(|(n, _)| n.chars().count())
            .max()
            .unwrap_or(0);
        out.push('\n');
        for (name, label) in &updates {
            out.push_str(&format!(
                "  {} {name:<nw$}  {label}  {}\n",
                yellow(color, "~"),
                dim(color, REWRITE)
            ));
        }
    }
    let count = |a: Action| done.iter().filter(|c| c.action == a).count();
    let parts: Vec<String> = [(Action::Import, "imported"), (Action::Adopt, "adopted")]
        .into_iter()
        .filter(|(a, _)| count(*a) > 0)
        .map(|(a, word)| format!("{} {word}", count(a)))
        .collect();
    let set = match preview.variables.is_empty() {
        true => "",
        false => " Set the variables above before you run escadre apply.",
    };
    out.push_str(&format!("\n  Done. {}.{set}\n", parts.join(", ")));
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use escadre_provider::testing::MemoryFs;
    use escadre_provider::{AgentSpec, ProviderContext, Result};

    use super::*;

    const CANARY: &str = "xoxb-test-canary-7c1e";

    /// What `Fake` saw while the preview ran.
    #[derive(Default)]
    struct Seen {
        /// The values `found` got so far.
        found: Mutex<Vec<(String, String)>>,
        /// Whether `found` held the canary when `inspect` ran, once per call.
        inspected: Mutex<Vec<bool>>,
        /// Whether each write `read` tried was refused.
        refused: Mutex<Vec<bool>>,
    }

    /// A provider that lists `agents`, renders one file (`renders`), reads it back as rendered,
    /// and tries to write while it reads.
    struct Fake {
        agents: Vec<ImportedAgent>,
        renders: bool,
        seen: Arc<Seen>,
    }

    impl Provider for Fake {
        fn name(&self) -> &str {
            "fake"
        }
        fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
            Vec::new()
        }
        fn render(
            &self,
            agent: &AgentSpec,
            _host: &HostInfo,
        ) -> escadre_provider::Result<Vec<Resource>> {
            let file = Resource {
                id: format!("file:/agents/{}/AGENT.md", agent.name),
                label: "AGENT.md".into(),
                content: "agent\n".into(),
                channel: None,
                uploads: Vec::new(),
            };
            Ok(if self.renders { vec![file] } else { Vec::new() })
        }
        fn inspect(&self, _agent: &AgentSpec, _ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
            let found = self.seen.found.lock().unwrap();
            let has = found.iter().any(|(_, v)| v == CANARY);
            self.seen.inspected.lock().unwrap().push(has);
            Ok(Vec::new())
        }
        fn read(&self, _id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
            let refused = ctx.fs.write("/agents/written", "x").is_err();
            self.seen.refused.lock().unwrap().push(refused);
            Ok(Some("agent\n".into()))
        }
        fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
            unreachable!("the preview never writes")
        }
        fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
            unreachable!("the preview never removes")
        }
        fn list(&self, _ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
            Ok(self.agents.clone())
        }
    }

    struct Resolver(Arc<Fake>);

    impl ProviderResolver for Resolver {
        fn builtins(&self) -> Vec<String> {
            vec!["fake".into()]
        }
        fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
            let fake: Arc<dyn Provider> = self.0.clone();
            Ok((name == "fake").then_some(fake))
        }
    }

    /// An agent `fake` lists, whose tool `t` reads `K`, found set to `value`.
    fn listed(name: &str, value: &str) -> ImportedAgent {
        ImportedAgent {
            name: name.into(),
            identity: name.into(),
            native: format!("fake {name}"),
            role: "Help.".into(),
            tools: vec![ToolSpec::Stdio {
                name: "t".into(),
                command: "npx".into(),
                args: Vec::new(),
                env: [("K".to_string(), "${K}".to_string())]
                    .into_iter()
                    .collect(),
            }],
            secrets: vec![ImportedSecret {
                name: "K".into(),
                from: format!("fake {name} (K)"),
            }],
            vars: [("K".to_string(), Secret::new(value.into()))]
                .into_iter()
                .collect(),
            ..ImportedAgent::default()
        }
    }

    /// The preview of `fake`'s `agents`, in an empty project, and what `Fake` saw.
    fn preview(agents: Vec<ImportedAgent>, renders: bool) -> (Preview, Arc<Seen>) {
        let request = ImportRequest {
            provider: Some("fake".into()),
            ..ImportRequest::default()
        };
        preview_of(agents, renders, &request)
    }

    /// `preview` for `request`.
    fn preview_of(
        agents: Vec<ImportedAgent>,
        renders: bool,
        request: &ImportRequest,
    ) -> (Preview, Arc<Seen>) {
        preview_in("agents: {}\n", &BTreeMap::new(), agents, renders, request)
    }

    /// `preview_of` with `text` as `escadre.yaml` and `env` as this process's environment.
    fn preview_in(
        text: &str,
        env: &BTreeMap<String, String>,
        agents: Vec<ImportedAgent>,
        renders: bool,
        request: &ImportRequest,
    ) -> (Preview, Arc<Seen>) {
        let dir = tempfile::TempDir::new().unwrap();
        let path = dir.path().join("escadre.yaml");
        std::fs::create_dir_all(dir.path().join("roles")).unwrap();
        std::fs::write(dir.path().join("roles/reviewer.md"), "Help.\n").unwrap();
        let config = load_config_source(text, &path, "escadre.yaml")
            .config
            .unwrap();
        let seen = Arc::new(Seen::default());
        let fake = Arc::new(Fake {
            agents,
            renders,
            seen: seen.clone(),
        });
        let providers = Resolver(fake);
        let fs = MemoryFs::new();
        let hosts = ProviderContext {
            fs: &fs,
            home: "/home/test".into(),
            env: BTreeMap::new(),
            env_present: Default::default(),
            http: None,
            account: None,
            system_root: "/".into(),
            state: None,
        };
        let found = |values: &[(String, String)]| {
            seen.found.lock().unwrap().extend_from_slice(values);
        };
        let inputs = ImportInputs {
            config: &config,
            text: Some(text.to_string()),
            state: &State::empty(),
            state_text: None,
            providers: &providers,
            hosts: &hosts,
            env,
            host: &HostInfo::default(),
            found: &found,
            owner: None,
            shared: false,
            location: ".escadre/state.json".into(),
        };
        let preview = preview_import(&inputs, request);
        (preview, seen)
    }

    /// DECISIONS 91 (d): a variable `escadre.yaml` already reads is free for a found value it's
    /// set to, since the next `apply` writes that same value; set to another, or not at all, the
    /// secret moves to its next name.
    #[test]
    fn shares_a_variable_escadre_yaml_reads_when_it_holds_the_value_found() {
        let text = "tools:\n  other:\n    command: npx\n    env:\n      K: ${K}\nagents: {}\n";
        let value = "test-value-shared-0005";
        let request = ImportRequest {
            provider: Some("fake".into()),
            ..ImportRequest::default()
        };
        let named = |env: &[(&str, &str)]| {
            let env = env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect();
            let (preview, _) =
                preview_in(text, &env, vec![listed("helper", value)], true, &request);
            assert_eq!(preview.candidates[0].action, Action::Import);
            let tools: Vec<&NewEntry> = preview
                .writes
                .entries
                .iter()
                .filter(|e| e.section == Section::Tools)
                .collect();
            let read = match &tools[0].fields[1] {
                (_, Field::Map(env)) => env[0].1.clone(),
                other => panic!("{other:?}"),
            };
            let set: Vec<String> = preview.variables.iter().map(|v| v.name.clone()).collect();
            (read, set)
        };
        assert_eq!(
            named(&[("K", value)]),
            (Field::Scalar("${K}".into()), Vec::new())
        );
        let moved = (Field::Scalar("${T_K}".into()), vec!["T_K".to_string()]);
        assert_eq!(named(&[("K", "test-value-other-0006")]), moved);
        assert_eq!(named(&[]), moved);
    }

    /// R26 (§7.5 rule 1): an agent whose name comes from its own file is the configured agent of
    /// its workspace only under that agent's name, since one workspace can hold several such
    /// files (kimi's agent files); a name import picks itself still matches by workspace alone.
    #[test]
    fn matches_an_agent_with_a_native_name_in_a_workspace_by_its_name_too() {
        let text = "agents:\n  reviewer:\n    provider: fake\n    workspace: /agents/reviewer\n    role: ./roles/reviewer.md\n";
        let request = ImportRequest {
            provider: Some("fake".into()),
            ..ImportRequest::default()
        };
        let in_workspace = |name: &str, native: bool| {
            let mut agent = listed(name, CANARY);
            agent.identity = "/agents/reviewer".into();
            agent.workspace = Some("/agents/reviewer".into());
            agent.name_is_native = native;
            let (preview, _) = preview_in(text, &BTreeMap::new(), vec![agent], true, &request);
            preview.candidates[0].name.clone()
        };
        assert_eq!(in_workspace("helper", true), "helper");
        assert_eq!(in_workspace("reviewer", true), "reviewer");
        assert_eq!(in_workspace("helper", false), "reviewer");
    }

    /// DECISIONS 83 (e), (g): `--as` on an agent whose name is native, and names that all miss,
    /// stop the preview before any candidate is judged, so stdout says nothing.
    #[test]
    fn stops_when_as_cant_rename_or_every_name_misses() {
        let mut native = listed("helper", CANARY);
        native.name_is_native = true;
        let request = ImportRequest {
            provider: Some("fake".into()),
            names: vec!["helper".into()],
            rename: Some("helper-2".into()),
            ..ImportRequest::default()
        };
        let (stopped, _) = preview_of(vec![native], true, &request);
        assert!(stopped.stopped && stopped.candidates.is_empty());
        let codes: Vec<&str> = stopped
            .diagnostics
            .iter()
            .map(|d| d.code.as_str())
            .collect();
        assert_eq!(codes, ["import/as-native"]);
        let request = ImportRequest {
            provider: Some("fake".into()),
            names: vec!["nope".into(), "other".into()],
            ..ImportRequest::default()
        };
        let (missed, _) = preview_of(vec![listed("helper", CANARY)], true, &request);
        assert!(missed.stopped && missed.candidates.is_empty());
        let codes: Vec<&str> = missed.diagnostics.iter().map(|d| d.code.as_str()).collect();
        assert_eq!(codes, ["import/not-found", "import/not-found"]);
    }

    /// DECISIONS 46, 73: a value a listing finds masks everything printed from the moment
    /// `list` returns, so before any `inspect` or `read` can print over `ssh` or a plugin pipe.
    #[test]
    fn gives_found_values_to_the_masker_before_anything_inspects() {
        let (preview, seen) = preview(vec![listed("helper", CANARY)], true);
        assert_eq!(preview.candidates[0].action, Action::Import);
        assert_eq!(*seen.inspected.lock().unwrap(), [true]);
    }

    /// DECISIONS 78: what the preview reads goes through a file system that refuses writes.
    #[test]
    fn reads_through_a_file_system_that_refuses_writes() {
        let (preview, seen) = preview(vec![listed("helper", CANARY)], true);
        assert_eq!(preview.candidates[0].action, Action::Import);
        assert_eq!(*seen.refused.lock().unwrap(), [true]);
    }

    /// An agent whose round trip compared nothing is never taken as identical.
    #[test]
    fn blocks_an_agent_it_could_compare_nothing_of() {
        let (preview, _) = preview(vec![listed("helper", CANARY)], false);
        let c = &preview.candidates[0];
        assert_eq!(c.action, Action::Blocked);
        assert_eq!(
            c.reasons,
            [Unsupported::new(
                "",
                "has nothing import can compare with what Escadre would write"
            )]
        );
        assert!(preview.writes.records.is_empty());
    }

    /// DECISIONS 84, §7.7 step 1: a skill folder of yours holds as the preview read it only while
    /// every file in it reads the same, so an edit there is a change, never `import/internal`.
    #[test]
    fn holds_a_skill_folder_only_while_its_files_read_the_same() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = dir.path().join("code-review");
        std::fs::create_dir_all(folder.join("docs")).unwrap();
        std::fs::write(folder.join("SKILL.md"), "---\nname: code-review\n---\n").unwrap();
        std::fs::write(folder.join("docs/notes.md"), "Notes.\n").unwrap();
        let read = Adopted::Folder(skill_folder(&folder).unwrap());
        assert!(read.holds(&folder));
        std::fs::write(folder.join("docs/notes.md"), "Edited.\n").unwrap();
        assert!(!read.holds(&folder));
        std::fs::write(folder.join("docs/notes.md"), "Notes.\n").unwrap();
        std::fs::write(folder.join("extra.md"), "More.\n").unwrap();
        assert!(!read.holds(&folder));
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(!read.holds(&folder));
    }

    /// DECISIONS 91 (e): `import/literal-value` warnings name their agent, and a blocked
    /// candidate's are dropped, since nothing of it is written.
    #[test]
    fn names_the_agent_of_each_literal_kept_and_drops_a_blocked_ones() {
        let literal = escadre_provider::kit::import::literal_value("tools.t.args");
        let mut kept = listed("alpha", "test-value-alpha-0001");
        kept.warnings = vec![literal.clone()];
        let mut blocked = listed("beta", "test-value-beta-0002");
        blocked.warnings = vec![literal.clone()];
        blocked.unsupported = vec![Unsupported::new("", "has an argument that holds a secret")];
        let (preview, _) = preview(vec![kept, blocked], true);
        let actions: Vec<Action> = preview.candidates.iter().map(|c| c.action).collect();
        assert_eq!(actions, [Action::Import, Action::Blocked]);
        assert_eq!(preview.diagnostics, [literal.with_agent("alpha")]);
    }

    /// DECISIONS 91 (b): the core blocks a model that looks like a secret, whatever provider
    /// lists it, and writes nothing of it; a model name still imports.
    #[test]
    fn blocks_a_model_that_looks_like_it_holds_a_secret() {
        let mut secret = listed("helper", CANARY);
        secret.model = Some("sk-ant-api03-test-0000".into());
        let (blocked, _) = preview(vec![secret], true);
        let c = &blocked.candidates[0];
        assert_eq!(c.action, Action::Blocked);
        assert_eq!(
            c.reasons,
            [Unsupported::new(
                "",
                "has a model that looks like it holds a secret, so it isn't shown"
            )
            .with_fix(
                "set the model in the tool's settings to a model name, then rerun escadre import"
            )]
        );
        assert!(blocked.writes.entries.is_empty() && blocked.writes.config_after.is_none());
        let mut named = listed("helper", CANARY);
        named.model = Some("claude-sonnet-4-5".into());
        assert_eq!(
            preview(vec![named], true).0.candidates[0].action,
            Action::Import
        );
    }

    /// `agent` with its tool `tool` reading `${var}` under `key` too, `var` found set to `value`
    /// unless the agent already holds it.
    fn with_env(
        mut agent: ImportedAgent,
        tool: &str,
        key: &str,
        var: &str,
        value: &str,
    ) -> ImportedAgent {
        let reference = format!("${{{var}}}");
        match agent.tools.iter_mut().find(|t| t.name() == tool) {
            Some(ToolSpec::Stdio { env, .. }) => {
                env.insert(key.into(), reference);
            }
            _ => agent.tools.push(ToolSpec::Stdio {
                name: tool.into(),
                command: "npx".into(),
                args: Vec::new(),
                env: [(key.to_string(), reference)].into_iter().collect(),
            }),
        }
        if !agent.vars.contains_key(var) {
            agent.vars.insert(var.into(), Secret::new(value.into()));
            agent.secrets.push(ImportedSecret {
                name: var.into(),
                from: format!("fake ({tool}.{key})"),
            });
        }
        agent
    }

    /// §7.4: one value two tools read under one name is one variable to set, listed once.
    #[test]
    fn names_a_variable_two_tools_read_once() {
        let helper = with_env(
            listed("helper", "test-value-shared-0001"),
            "u",
            "K",
            "K",
            "",
        );
        let (preview, _) = preview(vec![helper], true);
        assert_eq!(preview.candidates[0].action, Action::Import);
        let names: Vec<&str> = preview.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["K"]);
    }

    /// §7.4: a secret moving to its next name never takes the name another of the agent's
    /// secrets holds, which would give one of the two values to both.
    #[test]
    fn never_renames_a_secret_onto_another_of_the_same_agent() {
        // `alpha` takes `K`, so `beta`'s `K` moves on; `U_K` is its other secret's name.
        let alpha = listed("alpha", "test-value-alpha-0001");
        let mut beta = listed("beta", "test-value-beta-0002");
        if let ToolSpec::Stdio { name, .. } = &mut beta.tools[0] {
            *name = "u".into();
        }
        let beta = with_env(beta, "u", "U_K", "U_K", "test-value-beta-0003");
        let (preview, _) = preview(vec![alpha, beta], true);
        let actions: Vec<Action> = preview.candidates.iter().map(|c| c.action).collect();
        assert_eq!(actions, [Action::Import, Action::Import]);
        let names: Vec<&str> = preview.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["K", "BETA_U_K", "U_K"]);
    }

    /// §7.4: two of an agent's secrets holding one value end under one name, set once.
    #[test]
    fn names_two_secrets_holding_one_value_once() {
        let value = "test-value-shared-0004";
        let helper = with_env(listed("helper", value), "u", "K", "K2", value);
        let (preview, _) = preview(vec![helper], true);
        assert_eq!(preview.candidates[0].action, Action::Import);
        let names: Vec<&str> = preview.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["K"]);
    }

    /// §7.4: a variable name only a blocked candidate wanted stays free for the next one.
    #[test]
    fn keeps_a_blocked_candidates_variable_names_free() {
        let mut alpha = listed("alpha", "test-value-alpha-0001");
        alpha.unsupported = vec![Unsupported::new("AGENT.md", "holds something else")];
        let beta = listed("beta", "test-value-beta-0002");
        let (preview, _) = preview(vec![alpha, beta], true);
        let actions: Vec<Action> = preview.candidates.iter().map(|c| c.action).collect();
        assert_eq!(actions, [Action::Blocked, Action::Import]);
        let names: Vec<&str> = preview.variables.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["K"]);
    }
}
