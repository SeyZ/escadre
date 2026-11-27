//! Secret values (M4 spec §2): read from this process's environment, then `<config dir>/.env`,
//! checked, and never stored or printed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use escadre_provider::{ChannelKind, ChannelSpec, Diagnostic, Location, PathSegment};
use indexmap::IndexMap;

use crate::api::agent_account;
use crate::channels::secret_key;
use crate::grammar::is_variable_name;
use crate::grammar::{VariableForm, variable_form, variables_in};
use crate::load::{LoadedConfig, RawTarget, RawTool};
use crate::plan::Plan;
use crate::resolve::{ProviderResolver, Resolution, ResolvedAgent, official_name};
use crate::shown::{self, Kind};
use crate::state::State;

/// What a plan prints or writes besides values (M4 spec §2.1): the config's path, every name in
/// the config, the placeholder render of each of `agents` with its ids, labels and the files it
/// uploads to an account (none for `destroy`), each planned resource's id, label, host and
/// placeholder render, and state's names, providers, targets, ids, labels and hosts, tombstones
/// included. `secret/collides` looks for values here.
pub fn plan_texts(
    config: &LoadedConfig,
    agents: &[ResolvedAgent],
    plan: &Plan,
    state: &State,
) -> Vec<String> {
    let mut texts = vec![config.display_path.clone()];
    let raw = &config.raw;
    texts.extend(raw.agents.keys().cloned());
    texts.extend(raw.agents.values().map(|a| a.provider.clone()));
    texts.extend(raw.channels.keys().cloned());
    texts.extend(raw.tools.keys().cloned());
    for (name, target) in &raw.targets {
        texts.push(name.clone());
        texts.extend(target.hosts.iter().flatten().cloned());
    }
    for resource in agents.iter().flat_map(|a| &a.resources) {
        texts.extend([
            resource.id.clone(),
            resource.label.clone(),
            resource.content.clone(),
        ]);
        // The files an API provider uploads count as written too (DECISIONS 62).
        for upload in &resource.uploads {
            texts.extend([upload.path.clone(), upload.content.clone()]);
        }
    }
    for change in &plan.changes {
        texts.extend([change.agent.clone(), change.provider.clone()]);
        for resource in &change.resources {
            texts.extend([resource.id.clone(), resource.label.clone()]);
            texts.extend(resource.host.iter().cloned());
            texts.extend(resource.content.iter().cloned());
        }
    }
    for (name, agent) in &state.agents {
        texts.push(name.clone());
        for record in agent.records() {
            texts.push(record.provider.to_string());
            texts.extend(record.target.map(str::to_string));
            for (id, resource) in record.resources {
                texts.extend([id.clone(), resource.label.clone()]);
                texts.extend(resource.host.iter().cloned());
            }
        }
    }
    for released in &state.released {
        texts.extend([released.agent.clone(), released.provider.clone()]);
        texts.extend(released.target.iter().cloned());
        texts.extend(released.host.iter().cloned());
    }
    texts
}

/// Every variable `config` references, sorted, each once: its channels' secrets, the `${NAME}`s of
/// its tools and its targets' `api_key`s. What `known_values` starts from, and what no `git`
/// Escadre runs for the shared state may see (M9 spec §7.4).
pub fn referenced_names(config: &LoadedConfig) -> Vec<String> {
    let tools = config.raw.tools.values().flat_map(tool_texts);
    let mut names: Vec<String> = channel_texts(config)
        .chain(tools)
        .flat_map(variables_in)
        .chain(config.raw.targets.values().filter_map(api_key_name))
        .map(str::to_string)
        .collect();
    names.sort_unstable();
    names.dedup();
    names
}

/// What plugins' output is masked with, from the moment the first one starts, so whatever one
/// prints is masked even before values are resolved, and in commands that resolve none
/// (`validate`) or only keys (`destroy`): each value of every variable `config` references (its
/// channels' secrets, the `${NAME}`s of its tools, its targets' `api_key`s) and every name
/// `state` records (resources' `vars`, `bot` and `account`, tombstones' bots), from the
/// environment, else from each line of `.env` that parses, that follows the rules. Nothing here is
/// reported: resolution reports what it needs. The default key variables of API services are the
/// caller's to add (DECISIONS 60).
pub fn known_values(
    config: &LoadedConfig,
    state: Option<&State>,
    secrets: &Secrets,
) -> Vec<(String, String)> {
    let mut names = referenced_names(config);
    if let Some(state) = state {
        names.extend(recorded_names(state));
        names.extend(recorded_accounts(state));
    }
    names.sort_unstable();
    names.dedup();
    values_of_names(&names, secrets)
}

/// Every variable whose value Escadre may have written on a host, sorted: each channel's secrets,
/// what each agent's provider materializes, and every name `state` records. Not the `${NAME}`s of
/// tools a provider writes as they are: what a host prints of those is no secret Escadre holds.
pub fn written_names(config: &LoadedConfig, resolution: &Resolution, state: &State) -> Vec<String> {
    let mut names: Vec<String> = channel_texts(config)
        .flat_map(variables_in)
        .map(str::to_string)
        .collect();
    names.extend(
        resolution
            .agents
            .iter()
            .flat_map(|agent| agent.materialized.iter().cloned()),
    );
    names.extend(recorded_names(state));
    names.sort_unstable();
    names.dedup();
    names
}

/// Each value `names` may have, for masking only: the environment's, else each one a line of
/// `.env` that parses gives it, if it follows the rules, each pair once.
pub fn values_of_names(names: &[String], secrets: &Secrets) -> Vec<(String, String)> {
    let mut known = Vec::new();
    for name in names {
        for value in secrets.every_value(name) {
            let pair = (name.clone(), value);
            if rule_errors(name, &pair.1).is_empty() && !known.contains(&pair) {
                known.push(pair);
            }
        }
    }
    known
}

/// An account key a command needs (M6 spec §3.2): its variable, where `escadre.yaml` names it
/// (the target's `api_key`, or the `provider` of the first agent on a default account; empty when
/// only state names it) and the first agent using it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeyUse {
    pub var: String,
    pub path: Vec<PathSegment>,
    pub agent: Option<String>,
}

/// The keys of the accounts `resolution`'s API agents use, in config order, each once.
pub fn config_keys(resolution: &Resolution, providers: &dyn ProviderResolver) -> Vec<KeyUse> {
    let mut uses: Vec<KeyUse> = Vec::new();
    for agent in &resolution.agents {
        let Some(service) = providers.api_service(&agent.spec.provider) else {
            continue;
        };
        let name = agent.spec.name.as_str();
        let (var, target) = agent_account(&service, agent.target.as_ref());
        let path = match target {
            Some(target) => target_key_path(target),
            None => provider_path(name),
        };
        if !uses.iter().any(|u| u.var == var) {
            uses.push(KeyUse {
                var,
                path,
                agent: Some(name.to_string()),
            });
        }
    }
    uses
}

/// The keys of the accounts `state` records, in state order, each once, for the first agent
/// recorded in it: located at the target that names the variable, else at the `provider` of the
/// first agent whose default account it is, else nowhere (plan Decision 14).
pub fn state_keys(
    state: &State,
    config: &LoadedConfig,
    providers: &dyn ProviderResolver,
) -> Vec<KeyUse> {
    let raw = &config.raw;
    let mut uses: Vec<KeyUse> = Vec::new();
    for (provider, var, _) in state.accounts() {
        if uses.iter().any(|u| u.var == var) {
            continue;
        }
        let named = raw
            .targets
            .iter()
            .find(|(_, t)| api_key_name(t) == Some(var.as_str()))
            .map(|(target, _)| target_key_path(target));
        let default = || {
            raw.agents
                .iter()
                .find(|(_, a)| {
                    a.on.is_none()
                        && providers
                            .api_service(official_name(&a.provider, providers))
                            .is_some_and(|s| s.key_env == var)
                })
                .map(|(agent, _)| provider_path(agent))
        };
        let agent = state.agents.iter().find_map(|(name, a)| {
            a.records()
                .filter(|r| r.provider == provider)
                .flat_map(|r| r.resources.values())
                .any(|r| r.account.as_ref() == Some(&var))
                .then(|| shown::name_json(name))
                .flatten()
        });
        uses.push(KeyUse {
            path: named.or_else(default).unwrap_or_default(),
            var,
            agent,
        });
    }
    uses
}

/// Every variable that may hold an account key, each once: each target's `api_key`, the default
/// key variable of each built-in API provider, and each account `state` records. Child processes
/// never get them (M6 spec §3.6).
pub fn key_variables(
    config: &LoadedConfig,
    state: &State,
    providers: &dyn ProviderResolver,
) -> Vec<String> {
    let written = config.raw.targets.values().filter_map(api_key_name);
    let defaults = providers
        .builtins()
        .into_iter()
        .filter_map(|b| providers.api_service(&b))
        .map(|s| s.key_env);
    let mut names: Vec<String> = Vec::new();
    for name in written
        .chain(defaults)
        .map(str::to_string)
        .chain(recorded_accounts(state))
    {
        if !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// The variable `target`'s `api_key` names, when it's exactly one well-formed `${NAME}`.
fn api_key_name(target: &RawTarget) -> Option<&str> {
    match variable_form(target.api_key.as_deref()?) {
        VariableForm::Exact(name) => Some(name),
        _ => None,
    }
}

/// `targets.<target>.api_key`.
fn target_key_path(target: &str) -> Vec<PathSegment> {
    vec!["targets".into(), target.into(), "api_key".into()]
}

/// `agents.<agent>.provider`: where a default account is named.
fn provider_path(agent: &str) -> Vec<PathSegment> {
    vec!["agents".into(), agent.into(), "provider".into()]
}

/// The key variable of every account `state` records, in state order.
fn recorded_accounts(state: &State) -> impl Iterator<Item = String> {
    state.accounts().into_iter().map(|(_, var, _)| var)
}

/// The texts of the config's channels a `${NAME}` can sit in: each one's token and app token.
fn channel_texts(config: &LoadedConfig) -> impl Iterator<Item = &str> {
    config.raw.channels.values().flat_map(|channel| {
        std::iter::once(channel.token.as_str()).chain(channel.app_token.as_deref())
    })
}

/// Every name `state` records: resources' `vars` and `bot` in every record, tombstones' bots.
fn recorded_names(state: &State) -> impl Iterator<Item = String> + '_ {
    let resources = state
        .agents
        .values()
        .flat_map(|agent| agent.records())
        .flat_map(|record| record.resources.values());
    resources
        .flat_map(|resource| resource.vars.iter().chain(resource.bot.as_ref()))
        .chain(state.released.iter().map(|r| &r.bot))
        .cloned()
}

/// Every text of `tool` a `${NAME}` can sit in: its command, args, env values, url and headers.
fn tool_texts(tool: &RawTool) -> impl Iterator<Item = &str> {
    let env = tool.env.iter().flat_map(|env| env.values());
    let headers = tool.headers.iter().flat_map(|headers| headers.values());
    tool.command
        .iter()
        .chain(tool.args.iter().flatten())
        .chain(env)
        .chain(&tool.url)
        .chain(headers)
        .map(String::as_str)
}

/// What `.env` gave: its variables, or why it can't be read.
type Dotenv = Result<IndexMap<String, String>, Vec<Diagnostic>>;

/// Where values come from. `.env` is read at most once, and only when a variable a command needs
/// isn't set in the environment.
pub struct Secrets {
    env: BTreeMap<String, String>,
    dotenv: PathBuf,
    /// How locations name the `.env` file, the way they name `escadre.yaml`.
    display: String,
    /// `.env`'s bytes: `None` when there's no such file, `Err` with why it can't be read.
    file: OnceLock<Result<Option<Vec<u8>>, String>>,
    read: OnceLock<Dotenv>,
}

impl Secrets {
    /// `env` is this process's environment; `.env` sits next to the config.
    pub fn new(env: BTreeMap<String, String>, config: &LoadedConfig) -> Secrets {
        let display = match Path::new(&config.display_path).parent() {
            Some(dir) if !dir.as_os_str().is_empty() => {
                dir.join(".env").to_string_lossy().into_owned()
            }
            _ => ".env".to_string(),
        };
        Secrets::at(env, config.dir.join(".env"), display)
    }

    /// `env` alone: `.env` is never opened (M9 `plan --offline`, DECISIONS 129 R1).
    pub fn env_only(env: BTreeMap<String, String>) -> Secrets {
        let secrets = Secrets::at(env, PathBuf::new(), String::new());
        let _ = secrets.file.set(Ok(None));
        secrets
    }

    /// Reads `dotenv` (named `display` in locations) after `env`.
    pub fn at(env: BTreeMap<String, String>, dotenv: PathBuf, display: String) -> Secrets {
        Secrets {
            env,
            dotenv,
            display,
            file: OnceLock::new(),
            read: OnceLock::new(),
        }
    }

    fn file(&self) -> &Result<Option<Vec<u8>>, String> {
        self.file.get_or_init(|| match std::fs::read(&self.dotenv) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.to_string()),
        })
    }

    /// The value of `name`: the environment first, then `.env`. An empty value counts as unset.
    /// `Err` holds the `.env` diagnostics when it had to be read and is broken.
    pub fn get(&self, name: &str) -> Result<Option<String>, Vec<Diagnostic>> {
        if let Some(value) = self.env.get(name).filter(|v| !v.is_empty()) {
            return Ok(Some(value.clone()));
        }
        let dotenv = self.read.get_or_init(|| match self.file() {
            Ok(Some(bytes)) => parse_dotenv(bytes, &self.display),
            Ok(None) => Ok(IndexMap::new()),
            Err(reason) => Err(vec![
                Diagnostic::error(
                    "dotenv/unreadable",
                    format!("can't read {}: {reason}", self.display),
                )
                .with_fix(format!(
                    "make {} a readable file, or remove it",
                    self.display
                ))
                .with_location(Location {
                    file: self.display.clone(),
                    line: 1,
                    col: 1,
                }),
            ]),
        });
        match dotenv {
            Ok(values) => Ok(values.get(name).filter(|v| !v.is_empty()).cloned()),
            Err(diagnostics) => Err(diagnostics.clone()),
        }
    }

    /// Every value `name` may have, for masking only: the environment's, else each one a line of
    /// `.env` that parses gives it, whatever the other lines hold. Nothing is reported.
    pub fn every_value(&self, name: &str) -> Vec<String> {
        if let Some(value) = self.env.get(name).filter(|v| !v.is_empty()) {
            return vec![value.clone()];
        }
        let Ok(Some(bytes)) = self.file() else {
            return Vec::new();
        };
        parsed_lines(bytes)
            .into_iter()
            .filter(|(n, value)| n == name && !value.is_empty())
            .map(|(_, value)| value)
            .collect()
    }
}

/// Each `NAME=value` line of `.env` that parses, in order, names set twice included: what's left
/// to mask with when a line elsewhere breaks the file.
fn parsed_lines(bytes: &[u8]) -> Vec<(String, String)> {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    bytes
        .split(|b| *b == b'\n')
        .map(|raw| raw.strip_suffix(b"\r").unwrap_or(raw))
        .filter(|raw| !raw.contains(&0))
        .filter_map(|raw| std::str::from_utf8(raw).ok())
        .filter_map(|line| parse_line(line).ok().flatten())
        .collect()
}

fn blank(c: char) -> bool {
    c == ' ' || c == '\t'
}

/// A `.env` line's problem, at a 1-based column. Never holds any part of the line.
struct LineError {
    message: &'static str,
    col: usize,
}

/// `.env` (M4 spec §2.2): every variable, or every error. Errors never quote the line.
pub fn parse_dotenv(bytes: &[u8], display: &str) -> Dotenv {
    let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let mut values = IndexMap::new();
    let mut errors = Vec::new();
    let at = |line: usize, col: usize| Location {
        file: display.to_string(),
        line,
        col,
    };
    for (index, raw) in bytes.split(|b| *b == b'\n').enumerate() {
        let number = index + 1;
        let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
        let encoding = |what: &str| {
            Diagnostic::error("dotenv/encoding", format!(".env line {number} {what}"))
                .with_fix("save .env as UTF-8 text")
                .with_location(at(number, 1))
        };
        if raw.contains(&0) {
            errors.push(encoding("holds a NUL byte"));
            continue;
        }
        let Ok(line) = std::str::from_utf8(raw) else {
            errors.push(encoding("isn't valid UTF-8"));
            continue;
        };
        match parse_line(line) {
            Ok(None) => {}
            Ok(Some((name, value))) => {
                if values.contains_key(&name) {
                    errors.push(
                        Diagnostic::error(
                            "dotenv/duplicate",
                            format!("{name} is set twice in .env"),
                        )
                        .with_fix("keep one line")
                        .with_location(at(number, 1)),
                    );
                } else {
                    values.insert(name, value);
                }
            }
            Err(e) => errors.push(
                Diagnostic::error(
                    "dotenv/syntax",
                    format!(".env line {number}: {}", e.message),
                )
                .with_location(at(number, e.col)),
            ),
        }
    }
    if errors.is_empty() {
        Ok(values)
    } else {
        Err(errors)
    }
}

/// One line: `None` when it's blank or a comment.
fn parse_line(line: &str) -> Result<Option<(String, String)>, LineError> {
    let chars: Vec<char> = line.chars().collect();
    let len = chars.len();
    let skip = |mut i: usize| {
        while i < len && blank(chars[i]) {
            i += 1;
        }
        i
    };
    let expected = |i: usize| LineError {
        message: "expected NAME=value",
        col: i + 1,
    };
    let mut i = skip(0);
    if i == len || chars[i] == '#' {
        return Ok(None);
    }
    let word = |from: usize| chars[from..].iter().take(6).collect::<String>();
    if word(i) == "export" && i + 6 < len && blank(chars[i + 6]) {
        i = skip(i + 6);
    }
    let start = i;
    while i < len && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
        i += 1;
    }
    if i == start || chars[start].is_ascii_digit() {
        return Err(expected(start));
    }
    let name: String = chars[start..i].iter().collect();
    i = skip(i);
    if i == len || chars[i] != '=' {
        return Err(expected(i));
    }
    i = skip(i + 1);
    if i == len || (chars[i] == '#' && blank(chars[i - 1])) {
        return Ok(Some((name, String::new())));
    }
    let after_quote = |end: usize| {
        let rest = skip(end);
        if rest < len && chars[rest] != '#' {
            return Err(LineError {
                message: "unexpected text after the closing quote",
                col: rest + 1,
            });
        }
        Ok(())
    };
    let unclosed = |open: usize| LineError {
        message: "unclosed quote",
        col: open + 1,
    };
    match chars[i] {
        '\'' => {
            let close = (i + 1..len)
                .find(|&j| chars[j] == '\'')
                .ok_or(unclosed(i))?;
            after_quote(close + 1)?;
            Ok(Some((name, chars[i + 1..close].iter().collect())))
        }
        '"' => {
            let mut value = String::new();
            let mut j = i + 1;
            loop {
                match chars.get(j) {
                    None => return Err(unclosed(i)),
                    Some('"') => break,
                    Some('\\') => {
                        let escaped = match chars.get(j + 1) {
                            Some('\\') => '\\',
                            Some('"') => '"',
                            Some('n') => '\n',
                            Some('t') => '\t',
                            Some('r') => '\r',
                            _ => {
                                return Err(LineError {
                                    message: "unknown escape",
                                    col: j + 1,
                                });
                            }
                        };
                        value.push(escaped);
                        j += 2;
                    }
                    Some(c) => {
                        value.push(*c);
                        j += 1;
                    }
                }
            }
            after_quote(j + 1)?;
            Ok(Some((name, value)))
        }
        _ => {
            let mut end = i;
            while end < len && !(chars[end] == '#' && blank(chars[end - 1])) {
                end += 1;
            }
            let value: String = chars[i..end].iter().collect();
            Ok(Some((name, value.trim_end_matches(blank).to_string())))
        }
    }
}

/// What a command does with the values it needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValueMode {
    /// Runs without the missing ones: `secret/unresolved` warnings.
    Plan,
    /// Needs every one: `secret/missing` errors.
    Apply,
}

/// The values a command resolved, by name, and the names it couldn't.
#[derive(Clone, Default, PartialEq)]
pub struct Values {
    pub values: BTreeMap<String, String>,
    /// In first-use order.
    pub unset: Vec<String>,
    /// The names in `unset` that may be set but can't be used: their value breaks a rule, or
    /// they'd come from a `.env` that can't be read. In first-use order.
    pub unusable: Vec<String>,
    /// `secret/*`, `dotenv/*` and `channel/shared-token`, located.
    pub diagnostics: Vec<Diagnostic>,
    /// Where each name is first referenced, and the first agent that materializes it.
    references: BTreeMap<String, (Vec<PathSegment>, Option<String>)>,
    /// Whether `diagnostics` already holds why `.env` can't be used, reported once per command.
    dotenv_reported: bool,
}

impl std::fmt::Debug for Values {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.values.keys().map(|k| k.as_str()).collect();
        f.debug_struct("Values")
            .field("values", &names)
            .field("unset", &self.unset)
            .field("unusable", &self.unusable)
            .field("diagnostics", &self.diagnostics)
            .finish()
    }
}

/// Characters a value may hold (M4 spec §2.1).
pub(crate) fn value_char(c: char) -> bool {
    escadre_provider::kit::import::is_value_char(c)
}

impl Values {
    /// The value of `name`, keeping `.env`'s diagnostics the first time it turns out broken. A
    /// broken `.env` holds no value.
    fn lookup(&mut self, name: &str, secrets: &Secrets) -> Option<String> {
        match secrets.get(name) {
            Ok(value) => value,
            Err(found) => {
                if !self.dotenv_reported {
                    self.diagnostics.extend(found);
                    self.dotenv_reported = true;
                }
                self.unusable.push(name.to_string());
                None
            }
        }
    }

    /// `d` for variable `name`: at its first reference, for its first materializing agent. A
    /// name only state records has no reference in the config, only the agent recording it.
    fn about(&self, name: &str, d: Diagnostic, config: &LoadedConfig) -> Diagnostic {
        let (path, agent) = self.references.get(name).cloned().unwrap_or_default();
        let mut d = if path.is_empty() {
            d
        } else {
            d.with_location(config.locate(&path)).with_path(path)
        };
        d.agent = agent;
        d
    }

    /// Also resolves the variables state records on resources and the keys of the accounts it
    /// records, quietly: masking a host's copy then uses the values it was written with, and
    /// `drift` reads the accounts it has keys for. Only a broken `.env` is reported, unless it
    /// already was. A value that breaks a rule isn't used; the errors saying why are returned,
    /// each for the first agent (state order) recording the variable, for `drift` to show.
    pub fn add_recorded(&mut self, state: &State, secrets: &Secrets) -> Vec<Diagnostic> {
        let mut broken = Vec::new();
        for (agent, recorded) in &state.agents {
            let names = recorded
                .records()
                .flat_map(|record| record.resources.values())
                .flat_map(|resource| resource.vars.iter().chain(&resource.account));
            for name in names {
                if self.values.contains_key(name) || self.unset.contains(name) {
                    continue;
                }
                self.references
                    .entry(name.clone())
                    .or_insert_with(|| (Vec::new(), Some(agent.clone())));
                let Some(value) = self.lookup(name, secrets) else {
                    self.unset.push(name.clone());
                    continue;
                };
                let errors = rule_errors(name, &value);
                if errors.is_empty() {
                    self.values.insert(name.clone(), value);
                } else {
                    broken.extend(errors.into_iter().map(|d| shown::for_agent(d, agent)));
                    self.unset.push(name.clone());
                    self.unusable.push(name.clone());
                }
            }
        }
        broken
    }

    /// Resolves the account keys of `uses` it doesn't know yet (M6 spec §2.1, §3.2), each read
    /// and checked like a materialized value, at the key's place in `escadre.yaml`:
    /// `secret/unresolved` warnings with `ValueMode::Plan`, `secret/missing` errors with
    /// `ValueMode::Apply`, `secret/too-short` and `secret/charset` with either. `collisions` then
    /// checks them with the other values.
    pub fn resolve_keys(
        &mut self,
        uses: &[KeyUse],
        secrets: &Secrets,
        mode: ValueMode,
        config: &LoadedConfig,
    ) {
        for key in uses {
            if self.values.contains_key(&key.var) || self.unset.contains(&key.var) {
                continue;
            }
            self.references
                .insert(key.var.clone(), (key.path.clone(), key.agent.clone()));
            self.resolve(&key.var, secrets, mode, config);
        }
    }

    /// Reads `name` and checks its value (M4 spec §2.1): resolved, or in `unset` with the
    /// diagnostics saying why, at its first reference.
    fn resolve(&mut self, name: &str, secrets: &Secrets, mode: ValueMode, config: &LoadedConfig) {
        let Some(value) = self.lookup(name, secrets) else {
            let d = match mode {
                ValueMode::Plan => Diagnostic::warning(
                    "secret/unresolved",
                    format!(
                        "{} isn't set, so plan skips the checks that need its value",
                        named(name)
                    ),
                )
                .with_fix("export it or add it to .env for a full plan; apply needs it"),
                ValueMode::Apply => {
                    Diagnostic::error("secret/missing", format!("{} isn't set", named(name)))
                        .with_fix("export it, or add it to .env next to escadre.yaml")
                }
            };
            self.diagnostics.push(self.about(name, d, config));
            self.unset.push(name.to_string());
            return;
        };
        let errors = rule_errors(name, &value);
        if errors.is_empty() {
            self.values.insert(name.to_string(), value);
        } else {
            for d in errors {
                self.diagnostics.push(self.about(name, d, config));
            }
            self.unset.push(name.to_string());
            self.unusable.push(name.to_string());
        }
    }

    /// `secret/collides` for every value found in `texts`: the placeholder renders, names, ids,
    /// labels and paths a plan prints.
    pub fn collisions<'t>(
        &self,
        texts: impl IntoIterator<Item = &'t str>,
        config: &LoadedConfig,
    ) -> Vec<Diagnostic> {
        self.collisions_of(|_| true, texts, config)
    }

    /// `secret/collides` for the keys of the accounts `state` records, found in what `drift`
    /// prints: the config's names and state's names, providers, targets, ids, labels and hosts. A
    /// key is checked wherever it's resolved (M6 spec §2.1); recorded values aren't, as M4's
    /// `drift` never checked them.
    pub fn key_collisions(&self, state: &State, config: &LoadedConfig) -> Vec<Diagnostic> {
        let keys: Vec<String> = recorded_accounts(state).collect();
        let texts = plan_texts(config, &[], &Plan::default(), state);
        self.collisions_of(
            |name| keys.iter().any(|k| k == name),
            texts.iter().map(String::as_str),
            config,
        )
    }

    /// `collisions` for the values whose name `checked` accepts.
    fn collisions_of<'t>(
        &self,
        checked: impl Fn(&str) -> bool,
        texts: impl IntoIterator<Item = &'t str>,
        config: &LoadedConfig,
    ) -> Vec<Diagnostic> {
        let texts: Vec<&str> = texts.into_iter().collect();
        self.values
            .iter()
            .filter(|(name, value)| {
                checked(name) && texts.iter().any(|t| t.contains(value.as_str()))
            })
            .map(|(name, _)| {
                let d = Diagnostic::error(
                    "secret/collides",
                    format!(
                        "the value of {} also appears in escadre.yaml or in what Escadre writes",
                        named(name)
                    ),
                )
                .with_fix("use the token your service issued");
                self.about(name, d, config)
            })
            .collect()
    }
}

/// Where `name` is first referenced: the first channel (config order) whose secrets name it,
/// else the first tool that does.
fn first_reference(name: &str, resolution: &Resolution, config: &LoadedConfig) -> Vec<PathSegment> {
    if let Some(channel) = resolution
        .channels
        .iter()
        .find(|c| c.secret_vars().contains(&name))
    {
        return vec![
            "channels".into(),
            channel.name().into(),
            secret_key(channel, name).into(),
        ];
    }
    let placeholder = format!("${{{name}}}");
    let uses = |t: &RawTool| tool_texts(t).any(|v| v.contains(&placeholder));
    match config.raw.tools.iter().find(|(_, t)| uses(t)) {
        Some((tool, _)) => vec!["tools".into(), tool.as_str().into()],
        None => Vec::new(),
    }
}

/// Resolves every variable the configured agents materialize (M4 spec §2.1), checks each value,
/// then the channels' token shapes and values.
pub fn resolve_values(
    resolution: &Resolution,
    config: &LoadedConfig,
    secrets: &Secrets,
    mode: ValueMode,
) -> Values {
    let mut out = Values::default();
    let mut names: Vec<&str> = Vec::new();
    for agent in &resolution.agents {
        for name in &agent.materialized {
            if !names.contains(&name.as_str()) {
                names.push(name);
                out.references.insert(
                    name.clone(),
                    (
                        first_reference(name, resolution, config),
                        Some(agent.spec.name.clone()),
                    ),
                );
            }
        }
    }
    for name in names {
        out.resolve(name, secrets, mode, config);
    }
    let formats = token_formats(&resolution.channels, &out, config);
    out.diagnostics.extend(formats);
    let shared = shared_values(&resolution.channels, &out.values, config);
    out.diagnostics.extend(shared);
    out
}

/// A variable name as messages show it: one only the state names may be anything, so it's shown
/// only when it's a variable name (DECISIONS 154).
fn named(name: &str) -> String {
    shown::grammar(Kind::Variable, name, is_variable_name)
}

/// The rules `value` breaks (M4 spec §2.1), each its own unlocated error: `secret/too-short`,
/// then `secret/charset`. Neither says anything of the value but that.
fn rule_errors(name: &str, value: &str) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    if value.chars().count() < 8 {
        found.push(
            Diagnostic::error(
                "secret/too-short",
                format!("{} is shorter than 8 characters", named(name)),
            )
            .with_fix("use the token your service issued"),
        );
    }
    if !value.chars().all(value_char) {
        found.push(
            Diagnostic::error(
                "secret/charset",
                format!(
                    "{} has characters other than letters, digits and _ . : , @ / + = -",
                    named(name)
                ),
            )
            .with_fix("use the token your service issued"),
        );
    }
    found
}

/// `secret/format` for a resolved token that doesn't look like its kind.
fn token_formats(
    channels: &[ChannelSpec],
    values: &Values,
    config: &LoadedConfig,
) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for channel in channels {
        for name in channel.secret_vars() {
            let Some(value) = values.values.get(name) else {
                continue;
            };
            let key = secret_key(channel, name);
            let (fits, looks, fix) = match (channel.kind(), key) {
                (ChannelKind::Slack, "app_token") => (
                    value.starts_with("xapp-"),
                    "a Slack app-level token (xapp-…)",
                    "check that token and app_token aren't swapped",
                ),
                (ChannelKind::Slack, _) => (
                    value.starts_with("xoxb-"),
                    "a Slack bot token (xoxb-…)",
                    "check that token and app_token aren't swapped",
                ),
                (ChannelKind::Telegram, _) => (
                    telegram_token(value),
                    "a Telegram bot token (digits:letters)",
                    "copy the token again from the bot's settings",
                ),
            };
            if !fits {
                let path: Vec<PathSegment> =
                    vec!["channels".into(), channel.name().into(), key.into()];
                let d = Diagnostic::warning(
                    "secret/format",
                    format!("{name} doesn't look like {looks}"),
                )
                .with_fix(fix);
                let mut d = values.about(name, d, config);
                d.location = Some(config.locate(&path));
                d.path = path;
                found.push(d);
            }
        }
    }
    found
}

/// `/^[0-9]+:[A-Za-z0-9_-]+$/`.
fn telegram_token(value: &str) -> bool {
    let Some((id, secret)) = value.split_once(':') else {
        return false;
    };
    !id.is_empty()
        && id.bytes().all(|b| b.is_ascii_digit())
        && !secret.is_empty()
        && secret
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `channel/shared-token` when two of the channels' secrets hold the same value under different
/// names: in two channels, or as one Slack channel's token and app token. Masking can't tell such
/// names apart, so the host's copy would never match its placeholder render (DECISIONS 55).
fn shared_values(
    channels: &[ChannelSpec],
    values: &BTreeMap<String, String>,
    config: &LoadedConfig,
) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for (i, later) in channels.iter().enumerate() {
        let names = later.secret_vars();
        for (j, name) in names.iter().enumerate() {
            let Some(value) = values.get(*name) else {
                continue;
            };
            let same = |n: &&str| values.get(*n) == Some(value);
            let d = if let Some(other) = names[..j].iter().copied().find(same) {
                Diagnostic::error(
                    "channel/shared-token",
                    format!(
                        "channels.{} uses one token twice ({other} and {name} have the same value)",
                        later.name()
                    ),
                )
                .with_fix(
                    "set token to the bot token (xoxb-…) and app_token to the app-level token (xapp-…)",
                )
            } else if let Some((first, other)) = channels[..i]
                .iter()
                .find_map(|c| c.secret_vars().into_iter().find(same).map(|n| (c, n)))
            {
                Diagnostic::error(
                    "channel/shared-token",
                    format!(
                        "channels {} and {} use the same bot ({other} and {name} have the same value)",
                        first.name(),
                        later.name()
                    ),
                )
                .with_fix("give each channel its own bot")
            } else {
                continue;
            };
            let path: Vec<PathSegment> = vec![
                "channels".into(),
                later.name().into(),
                secret_key(later, name).into(),
            ];
            found.push(d.with_location(config.locate(&path)).with_path(path));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn reads_env_at_most_once() {
        let dir = TempDir::new().unwrap();
        let env_path = dir.path().join(".env");
        std::fs::write(&env_path, "X=first\n").unwrap();

        let secrets = Secrets::at(BTreeMap::new(), env_path.clone(), ".env".to_string());
        // First read
        assert_eq!(secrets.get("X").unwrap(), Some("first".to_string()));

        // Replace the file with broken content
        std::fs::write(&env_path, "BROKEN\n").unwrap();

        // Second read should still get the first result
        assert_eq!(secrets.get("X").unwrap(), Some("first".to_string()));
        assert_eq!(secrets.get("Y").unwrap(), None);
    }
}
