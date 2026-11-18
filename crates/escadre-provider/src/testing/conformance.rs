//! The checks every provider passes (M3 spec §2, M4 spec §9, M6 spec §4.3, M7 spec §3.5). Call
//! [`conformance`], or [`conformance_api`] for a provider that reaches an account, from a
//! `#[test]`.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::Mutex;

use super::{MemoryFs, NoFiles};
use crate::http::{HttpRequest, HttpResponse, HttpTransport, Method, is_forwardable};
use crate::kit::import::follows_value_rules;
use crate::{
    Account, AgentSpec, HostInfo, ImportedAgent, ListContext, Provider, ProviderContext, Resource,
    Secret, mask, values_of,
};

/// One agent to run the suite on, rendered for `host`. The suite gives it its own `vars`: a fake
/// value for each name `materializes` returns.
#[derive(Clone, Debug)]
pub struct Case {
    pub name: String,
    pub agent: AgentSpec,
    /// Defaults to home `/home/test` and an empty environment.
    pub host: Option<HostInfo>,
    /// Native texts, each with its resource id, that must normalize to the placeholder render of
    /// that resource (rule 12).
    pub variants: Vec<(String, String)>,
    /// Whether rule 13 lists the case back: `false` for an agent whose files can't give it back
    /// by design (cursor writes a denied `<tool>.*` and leaves the tool out, DECISIONS 103).
    pub listed: bool,
}

impl Case {
    pub fn new(name: impl Into<String>, agent: AgentSpec) -> Case {
        Case {
            name: name.into(),
            agent,
            host: None,
            variants: Vec::new(),
            listed: true,
        }
    }

    /// Skips rule 13 for this case; say why where you call it.
    pub fn unlisted(mut self) -> Case {
        self.listed = false;
        self
    }

    /// Adds `text`, a native text of resource `id` that must normalize to its rendered content.
    pub fn with_variant(mut self, id: impl Into<String>, text: impl Into<String>) -> Case {
        self.variants.push((id.into(), text.into()));
        self
    }

    /// Renders and runs the case on `host`.
    pub fn on(mut self, host: HostInfo) -> Case {
        self.host = Some(host);
        self
    }
}

/// Runs every rule on every case, each on a fresh [`MemoryFs`]. Panics with
/// `<provider> conformance, <case>: rule <n>, <what failed>` at the first failure.
pub fn conformance(provider: &dyn Provider, cases: &[Case]) {
    if let Err(message) = check_all(provider, cases) {
        panic!("{message}");
    }
}

pub(crate) fn check_all(provider: &dyn Provider, cases: &[Case]) -> Result<(), String> {
    for case in cases {
        check_case(provider, case)
            .map_err(|what| format!("{} conformance, {}: {what}", provider.name(), case.name))?;
    }
    Ok(())
}

fn check_case(provider: &dyn Provider, case: &Case) -> Result<(), String> {
    let host = case.host.clone().unwrap_or_else(|| HostInfo {
        home: "/home/test".into(),
        env: BTreeMap::new(),
    });
    let fs = MemoryFs::new();
    let ctx = ProviderContext {
        fs: &fs,
        home: host.home.clone(),
        env: host.env.clone(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    let mut bare = case.agent.clone();
    bare.vars.clear();

    // 8. `materializes` names only variables the agent references.
    let names = provider.materializes(&bare);
    let referenced = bare.referenced_variables();
    if let Some(name) = names.iter().find(|n| !referenced.contains(n)) {
        return Err(format!(
            "rule 8, materializes {name}, which the agent doesn't reference"
        ));
    }
    let placeholders = with_vars(&bare, &names, &|_, name| Secret::placeholder(name));
    let agent = &with_vars(&bare, &names, &|i, _| {
        Secret::new(format!("conformance-value-{i}"))
    });

    // 1. `render` is pure.
    let render = |agent: &AgentSpec| {
        provider
            .render(agent, &host)
            .map_err(|e| format!("rule 1, render failed: {e}"))
    };
    let resources = render(agent)?;
    if render(agent)? != resources || !fs.ops().is_empty() {
        return Err("rule 1, render must be pure".into());
    }

    check_ids(provider, &resources)?;

    // 3 and 4. Every write reads back exactly, and a second identical write changes nothing.
    for (rule, what) in [
        (3, "doesn't read back what was written"),
        (4, "changed after a second identical write"),
    ] {
        for resource in &resources {
            provider
                .write(resource, &ctx)
                .map_err(|e| format!("rule {rule}, writing {} failed: {e}", resource.id))?;
        }
        for resource in &resources {
            let read = provider
                .read(&resource.id, &ctx)
                .map_err(|e| format!("rule {rule}, reading {} failed: {e}", resource.id))?;
            if read.as_deref() != Some(resource.content.as_str()) {
                return Err(format!("rule {rule}, {} {what}", resource.id));
            }
        }
    }

    check_removes(provider, &resources, &ctx)?;
    check_codes(provider, &bare)?;
    check_channels(agent, &resources)?;
    let placeholder = render(&placeholders)?;
    check_normal_forms(provider, &placeholder, &case.variants)?;
    if case.listed {
        check_listing(provider, agent, &resources, &host)?;
    }
    check_values(agent, &resources, &placeholder)
}

/// A right string back into a right: a built-in's name, or `<tool>.<name>`.
fn right_of(text: &str) -> Option<crate::Right> {
    if let Some(builtin) = crate::BuiltinRight::from_name(text) {
        return Some(crate::Right::Builtin(builtin));
    }
    let (tool, name) = text.split_once('.')?;
    Some(crate::Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    })
}

/// Rule 13 (M7 spec §3.5, rule 12 there; DECISIONS 73 R1): with exactly the value render written
/// to a fresh file system, `list` (given the case's workspace as `--path`) returns one agent,
/// besides carriers of warnings, with nothing it can't import, whose spec renders the same ids
/// and bytes. A provider that writes values finds them in its files, so the listed agent renders
/// with the values it found, under the names it proposes, and a placeholder for any other name
/// (plan Decision 31); for one that writes none, the value render is the placeholder render.
/// Every variable the listed agent reads is one the case reads, or one the listing names in
/// `secrets` with a found value that passes M4's value rules, and every found value is read
/// (DECISIONS 87 (b), 93 R11): a short literal never becomes a variable `apply` can't fill.
/// Providers whose `list` is `import/unsupported` are skipped.
fn check_listing(
    provider: &dyn Provider,
    agent: &AgentSpec,
    rendered: &[Resource],
    host: &HostInfo,
) -> Result<(), String> {
    let fs = MemoryFs::new();
    let ctx = ProviderContext {
        fs: &fs,
        home: host.home.clone(),
        env: host.env.clone(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    for resource in rendered {
        provider
            .write(resource, &ctx)
            .map_err(|e| format!("rule 13, writing {} failed: {e}", resource.id))?;
    }
    let read_only = crate::ReadOnlyFs::new(&fs, provider.name(), "listing");
    let listed = provider.list(&ListContext {
        host: ctx.with_fs(&read_only),
        paths: agent.workspace.iter().cloned().collect(),
    });
    let agents = match listed {
        Err(crate::Error::Diagnostic(d)) if d.code == "import/unsupported" => return Ok(()),
        Err(e) => return Err(format!("rule 13, list failed: {e}")),
        Ok(agents) => agents,
    };
    let agents: Vec<ImportedAgent> = agents.into_iter().filter(|a| !a.name.is_empty()).collect();
    let [found] = agents.as_slice() else {
        return Err(format!(
            "rule 13, list found {} agents, not 1",
            agents.len()
        ));
    };
    if let Some(row) = found.unsupported.first() {
        return Err(format!("rule 13, {} {}", row.label, row.message));
    }
    // Every file the listing names is one the render writes, or the adoption check blocks it.
    if let Some(id) = found
        .files
        .iter()
        .find(|id| !rendered.iter().any(|r| &&r.id == id))
    {
        return Err(format!(
            "rule 13, list gave {id}, which the render doesn't write"
        ));
    }
    let parse = |list: &[String]| -> Result<Vec<crate::Right>, String> {
        list.iter()
            .map(|r| right_of(r).ok_or_else(|| format!("rule 13, list gave the right {r}")))
            .collect()
    };
    // The spec import builds (M7 spec §7.6 step 1): the provider and what the listing gives,
    // nothing taken from the case.
    let mut spec = AgentSpec {
        name: found.name.clone(),
        provider: provider.name().to_string(),
        model: found.model.clone(),
        workspace: found.workspace.clone(),
        role: found.role.clone(),
        skills: found.skills.clone(),
        tools: found.tools.clone(),
        rights: crate::Rights {
            allow: parse(&found.rights.allow)?,
            ask: parse(&found.rights.ask)?,
            deny: parse(&found.rights.deny)?,
        },
        channels: found.channels.clone(),
        ..AgentSpec::default()
    };
    let names = provider.materializes(&spec);
    spec = with_vars(&spec, &names, &|_, name| {
        found
            .vars
            .get(name)
            .cloned()
            .unwrap_or_else(|| Secret::placeholder(name))
    });
    let again = provider
        .render(&spec, host)
        .map_err(|e| format!("rule 13, rendering the listed agent failed: {e}"))?;
    for (expected, got) in rendered.iter().zip(&again) {
        if expected.id != got.id || expected.content != got.content {
            return Err(format!(
                "rule 13, the listed agent renders {} differently",
                expected.id
            ));
        }
    }
    if again.len() != rendered.len() {
        return Err("rule 13, the listed agent renders other resources".into());
    }
    let case_reads = agent.referenced_variables();
    let listed_reads = spec.referenced_variables();
    for name in &listed_reads {
        let named = found.secrets.iter().any(|s| &s.name == name);
        let applicable = found
            .vars
            .get(name)
            .is_some_and(|value| follows_value_rules(value.expose()));
        let backed = named && applicable;
        if !case_reads.contains(name) && !backed {
            return Err(format!(
                "rule 13, the listed agent reads ${{{name}}}, which the case doesn't, and the listing names no value for it that passes M4's value rules"
            ));
        }
    }
    if let Some(name) = found.vars.keys().find(|name| !listed_reads.contains(name)) {
        return Err(format!(
            "rule 13, list found a value for {name}, which the listed agent doesn't read"
        ));
    }
    Ok(())
}

/// Runs rules 1 to 6 and 9 to 12 on every case (rule 13, the listing, is for file providers and
/// runs in [`conformance`] only), plus (M6 spec §4.3): (A1) no request carries a
/// header the core's transport refuses; (A2) every path is one it forwards; (A3) `read` and
/// `inspect` send only `GET`s; (A4) a second identical `write` sends only `GET`s. Each case gets
/// a fresh account from `new_account` (`CONFORMANCE_API_KEY` at
/// `https://conformance.invalid/<case index>`) and a file system that fails every call, since an
/// account has none. Panics with `<provider> conformance, <case>: rule <n>, <what failed>` at the
/// first failure.
pub fn conformance_api(
    provider: &dyn Provider,
    cases: &[Case],
    new_account: &dyn Fn() -> Box<dyn HttpTransport>,
) {
    if let Err(message) = check_all_api(provider, cases, new_account) {
        panic!("{message}");
    }
}

pub(crate) fn check_all_api(
    provider: &dyn Provider,
    cases: &[Case],
    new_account: &dyn Fn() -> Box<dyn HttpTransport>,
) -> Result<(), String> {
    for (i, case) in cases.iter().enumerate() {
        check_api_case(provider, case, i, new_account())
            .map_err(|what| format!("{} conformance, {}: {what}", provider.name(), case.name))?;
    }
    Ok(())
}

/// A transport that records every request before passing it on.
struct Recorder {
    inner: Box<dyn HttpTransport>,
    seen: Mutex<Vec<HttpRequest>>,
}

impl Recorder {
    fn seen(&self) -> Vec<HttpRequest> {
        self.seen.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

impl HttpTransport for Recorder {
    fn send(&self, request: &HttpRequest) -> crate::Result<HttpResponse> {
        self.seen
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(request.clone());
        self.inner.send(request)
    }
}

fn line(request: &HttpRequest) -> String {
    format!("{} {}", request.method.as_str(), request.path)
}

/// A3 and A4: everything sent since `from` is a `GET`.
fn only_gets(recorder: &Recorder, from: usize, rule: &str, what: &str) -> Result<(), String> {
    match recorder.seen()[from..]
        .iter()
        .find(|r| r.method != Method::Get)
    {
        Some(request) => Err(format!("rule {rule}, {what} sent {}", line(request))),
        None => Ok(()),
    }
}

fn check_api_case(
    provider: &dyn Provider,
    case: &Case,
    index: usize,
    account: Box<dyn HttpTransport>,
) -> Result<(), String> {
    let recorder = Recorder {
        inner: account,
        seen: Mutex::new(Vec::new()),
    };
    let ctx = ProviderContext {
        fs: &NoFiles,
        home: String::new(),
        env: BTreeMap::new(),
        env_present: BTreeSet::from(["CONFORMANCE_API_KEY".to_string()]),
        http: Some(&recorder),
        account: Some(Account {
            target: None,
            key_var: "CONFORMANCE_API_KEY".into(),
            base_url: format!("https://conformance.invalid/{index}"),
        }),
        system_root: "/".into(),
        state: None,
    };
    let mut bare = case.agent.clone();
    bare.vars.clear();
    let names = provider.materializes(&bare);
    let placeholders = with_vars(&bare, &names, &|_, name| Secret::placeholder(name));
    let agent = &with_vars(&bare, &names, &|i, _| {
        Secret::new(format!("conformance-value-{i}"))
    });
    let host = HostInfo::default();

    // 1. `render` is pure: the same twice, and no request.
    let render = |agent: &AgentSpec| {
        provider
            .render(agent, &host)
            .map_err(|e| format!("rule 1, render failed: {e}"))
    };
    let resources = render(agent)?;
    if render(agent)? != resources || !recorder.seen().is_empty() {
        return Err("rule 1, render must be pure".into());
    }

    check_ids(provider, &resources)?;

    // A3. `inspect` reads only.
    let from = recorder.seen().len();
    provider
        .inspect(agent, &ctx)
        .map_err(|e| format!("rule A3, inspect failed: {e}"))?;
    only_gets(&recorder, from, "A3", "inspect")?;

    // 3 and 4. Every write reads back exactly; a second identical write sends only GETs.
    for (rule, what) in [
        (3, "doesn't read back what was written"),
        (4, "changed after a second identical write"),
    ] {
        let from = recorder.seen().len();
        for resource in &resources {
            provider
                .write(resource, &ctx)
                .map_err(|e| format!("rule {rule}, writing {} failed: {e}", resource.id))?;
        }
        if rule == 4 {
            only_gets(&recorder, from, "A4", "a second identical write")?;
        }
        for resource in &resources {
            let from = recorder.seen().len();
            let read = provider
                .read(&resource.id, &ctx)
                .map_err(|e| format!("rule {rule}, reading {} failed: {e}", resource.id))?;
            only_gets(&recorder, from, "A3", "read")?;
            if read.as_deref() != Some(resource.content.as_str()) {
                return Err(format!("rule {rule}, {} {what}", resource.id));
            }
        }
    }

    check_removes(provider, &resources, &ctx)?;
    check_codes(provider, &bare)?;
    let placeholder = render(&placeholders)?;
    check_normal_forms(provider, &placeholder, &case.variants)?;
    check_values(agent, &resources, &placeholder)?;

    // A1 and A2: every request is one the core's transport forwards (M6 spec §3.4 step 1), its
    // headers and its path checked apart so the rule names which one it refuses.
    for request in recorder.seen() {
        let headers_only = HttpRequest {
            path: "/".into(),
            ..request.clone()
        };
        if !is_forwardable(&headers_only) {
            return Err(format!(
                "rule A1, {} carries a header the transport refuses",
                line(&request)
            ));
        }
        let path_only = HttpRequest {
            headers: Vec::new(),
            ..request.clone()
        };
        if !is_forwardable(&path_only) {
            return Err(format!(
                "rule A2, {} isn't a path the transport forwards",
                line(&request)
            ));
        }
    }
    Ok(())
}

/// `agent` with `vars` holding `value(i, name)` for each of `names`.
fn with_vars(
    agent: &AgentSpec,
    names: &[String],
    value: &dyn Fn(usize, &str) -> Secret,
) -> AgentSpec {
    let mut agent = agent.clone();
    agent.vars = names
        .iter()
        .enumerate()
        .map(|(i, name)| (name.clone(), value(i, name)))
        .collect();
    agent
}

/// 2. Unique ids, non-empty labels, and the provider owns every id.
fn check_ids(provider: &dyn Provider, resources: &[Resource]) -> Result<(), String> {
    let mut ids = HashSet::new();
    for resource in resources {
        if !ids.insert(resource.id.as_str()) {
            return Err(format!("rule 2, {} is rendered twice", resource.id));
        }
        if resource.label.is_empty() {
            return Err(format!("rule 2, {} has no label", resource.id));
        }
        if !provider.owns(&resource.id) {
            return Err(format!(
                "rule 2, {} is not owned by {}",
                resource.id,
                provider.name()
            ));
        }
    }
    Ok(())
}

/// 5. Removing twice never fails, and leaves nothing to read.
fn check_removes(
    provider: &dyn Provider,
    resources: &[Resource],
    ctx: &ProviderContext,
) -> Result<(), String> {
    for resource in resources {
        for _ in 0..2 {
            provider
                .remove(&resource.id, ctx)
                .map_err(|e| format!("rule 5, removing {} failed: {e}", resource.id))?;
        }
    }
    for resource in resources {
        let read = provider
            .read(&resource.id, ctx)
            .map_err(|e| format!("rule 5, reading {} failed: {e}", resource.id))?;
        if read.is_some() {
            return Err(format!(
                "rule 5, {} still reads back after remove",
                resource.id
            ));
        }
    }
    Ok(())
}

/// 6. `check` codes carry the provider's name.
fn check_codes(provider: &dyn Provider, bare: &AgentSpec) -> Result<(), String> {
    let prefix = format!("{}/", provider.name());
    match provider
        .check(bare)
        .into_iter()
        .find(|d| !d.code.starts_with(&prefix))
    {
        Some(d) => Err(format!(
            "rule 6, check code {} doesn't start with {prefix}",
            d.code
        )),
        None => Ok(()),
    }
}

/// 7. Every `channel` mark names a channel of the agent, and every channel has a marked resource.
fn check_channels(agent: &AgentSpec, resources: &[Resource]) -> Result<(), String> {
    for resource in resources {
        if let Some(channel) = &resource.channel
            && !agent.channels.iter().any(|c| c.name() == channel)
        {
            return Err(format!(
                "rule 7, {} is marked with channel {channel}, which the agent doesn't listen to",
                resource.id
            ));
        }
    }
    for channel in &agent.channels {
        if !resources
            .iter()
            .any(|r| r.channel.as_deref() == Some(channel.name()))
        {
            return Err(format!(
                "rule 7, no resource is marked with channel {}",
                channel.name()
            ));
        }
    }
    Ok(())
}

/// Rule 12 (M7 spec §3.5): `normalize` returns each rendered content unchanged, every variant
/// normalizes to the rendered content of its id, and normalizing that again changes nothing. A
/// `normalize` that fails breaks the rule: import blocks a file it can't normalize.
fn check_normal_forms(
    provider: &dyn Provider,
    rendered: &[Resource],
    variants: &[(String, String)],
) -> Result<(), String> {
    let normalize = |id: &str, text: &str, what: &str| {
        provider
            .normalize(id, text)
            .map_err(|_| format!("rule 12, normalize fails on {what}"))
    };
    for resource in rendered {
        let what = format!("the rendered content of {}", resource.id);
        if normalize(&resource.id, &resource.content, &what)? != resource.content {
            return Err(format!("rule 12, normalize changes {what}"));
        }
    }
    for (i, (id, text)) in variants.iter().enumerate() {
        let Some(resource) = rendered.iter().find(|r| &r.id == id) else {
            return Err(format!(
                "rule 12, variant {i} is for {id}, which isn't rendered"
            ));
        };
        let what = format!("variant {i} of {id}");
        // Idempotence first: once a variant matches, the first loop already shows it.
        let once = normalize(id, text, &what)?;
        if normalize(id, &once, &what)? != once {
            return Err(format!("rule 12, normalize isn't idempotent on {what}"));
        }
        if once != resource.content {
            return Err(format!(
                "rule 12, {what} doesn't normalize to its rendered content"
            ));
        }
    }
    Ok(())
}

/// Rule 9: no value shows up in an id or a label. Rule 10: masking the value render gives the
/// placeholder render, with the same resources, labels and channel marks. Rule 11: the value
/// render never holds `${NAME}` for a name it materializes, nor do the files it uploads.
fn check_values(
    agent: &AgentSpec,
    resources: &[Resource],
    placeholders: &[Resource],
) -> Result<(), String> {
    let values = values_of(&agent.vars);
    for resource in resources {
        if values
            .values()
            .any(|v| resource.id.contains(v.as_str()) || resource.label.contains(v.as_str()))
        {
            return Err(format!(
                "rule 9, {} has a secret value in its id or label",
                resource.id
            ));
        }
    }
    let ids = |list: &[Resource]| list.iter().map(|r| r.id.clone()).collect::<Vec<_>>();
    if ids(resources) != ids(placeholders) {
        return Err("rule 10, the value render has other ids than the placeholder render".into());
    }
    for (resource, placeholder) in resources.iter().zip(placeholders) {
        if resource.label != placeholder.label || resource.channel != placeholder.channel {
            return Err(format!(
                "rule 10, {} has another label or channel mark in the placeholder render",
                resource.id
            ));
        }
        if mask(&resource.content, &values) != placeholder.content {
            return Err(format!(
                "rule 10, mask of {} isn't its placeholder render",
                resource.id
            ));
        }
        // 11. The value render holds each value, never the placeholder of a name it
        // materializes, in its content or in a file it uploads: the core would read that
        // `${NAME}` back as written by hand.
        let written: Vec<&str> = std::iter::once(resource.content.as_str())
            .chain(
                resource
                    .uploads
                    .iter()
                    .flat_map(|u| [u.path.as_str(), u.content.as_str()]),
            )
            .collect();
        for name in values.keys() {
            let placeholder = Secret::placeholder(name);
            if written.iter().any(|w| w.contains(placeholder.expose())) {
                return Err(format!(
                    "rule 11, {} writes {} instead of its value",
                    resource.id,
                    placeholder.expose()
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::{ChannelSpec, Diagnostic, Error, Result, Rights, Upload};

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Flaw {
        None,
        Impure,
        SameId,
        NoLabel,
        NotOwned,
        Lossy,
        Appends,
        FailsSecondRemove,
        Lingers,
        ForeignCode,
        ForeignChannel,
        UnmarkedChannel,
        ExtraVariable,
        ValueInId,
        Transforms,
        OtherIds,
        OtherLabel,
        OtherMark,
        WritesPlaceholder,
        UploadsPlaceholder,
        Reformats,
        FailsToNormalize,
        TrimsOneNewline,
        Lists,
        ListsWrong,
        ListsTwo,
        ListsBlocked,
        ListsBadRight,
        ListsExtraFile,
        ListsChannel,
        ListFails,
        RendersBudget,
        ListsValues,
        ListsNoValues,
        ListsShortValue,
        ListsUnnamedValue,
        ListsUnreadValue,
    }

    /// Renders `/w/A.md` (the role), `/w/B.md` (the host's home) and `/w/<channel>.txt` (its bot
    /// token) per channel, with one flaw.
    struct Sample {
        flaw: Flaw,
        renders: AtomicUsize,
    }

    fn sample(flaw: Flaw) -> Sample {
        Sample {
            flaw,
            renders: AtomicUsize::new(0),
        }
    }

    impl Provider for Sample {
        fn name(&self) -> &str {
            "sample"
        }
        fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
            let code = match self.flaw {
                Flaw::ForeignCode => "other/careful",
                _ => "sample/careful",
            };
            vec![Diagnostic::warning(code, "careful")]
        }
        fn owns(&self, _id: &str) -> bool {
            self.flaw != Flaw::NotOwned
        }
        fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
            let n = self.renders.fetch_add(1, Ordering::SeqCst);
            let file = |id: &str, label: &str, content: String| Resource {
                channel: None,
                id: id.into(),
                label: label.into(),
                content,
                uploads: Vec::new(),
            };
            let mut role = agent.role.clone();
            let mut channels = Vec::new();
            for channel in &agent.channels {
                let secret = agent.vars.get(channel.bot());
                let token = secret.map(|s| s.expose().to_string()).unwrap_or_default();
                // The placeholder render, for the flaws that make it differ.
                let placeholders = secret.is_some_and(Secret::is_placeholder);
                let (id, content, mark) = match self.flaw {
                    Flaw::OtherIds if placeholders => (
                        format!("/w/{}.tmpl", channel.name()),
                        token,
                        Some(channel.name()),
                    ),
                    Flaw::OtherMark if placeholders => {
                        (format!("/w/{}.txt", channel.name()), token, None)
                    }
                    Flaw::ValueInId => (format!("/w/{token}.txt"), token, Some(channel.name())),
                    Flaw::Transforms => (
                        format!("/w/{}.txt", channel.name()),
                        token.to_uppercase(),
                        Some(channel.name()),
                    ),
                    Flaw::ForeignChannel => (
                        format!("/w/{}.txt", channel.name()),
                        token,
                        Some("elsewhere"),
                    ),
                    Flaw::UnmarkedChannel => (format!("/w/{}.txt", channel.name()), token, None),
                    Flaw::WritesPlaceholder => (
                        format!("/w/{}.txt", channel.name()),
                        Secret::placeholder(channel.bot()).expose().to_string(),
                        Some(channel.name()),
                    ),
                    _ => (
                        format!("/w/{}.txt", channel.name()),
                        token,
                        Some(channel.name()),
                    ),
                };
                let label = match self.flaw {
                    Flaw::OtherLabel if placeholders => format!("{} (pending)", channel.name()),
                    _ => id.trim_start_matches("/w/").to_string(),
                };
                let uploads = match self.flaw {
                    Flaw::UploadsPlaceholder => vec![Upload {
                        path: format!("{}/token", channel.name()),
                        content: Secret::placeholder(channel.bot()).expose().to_string(),
                    }],
                    _ => Vec::new(),
                };
                channels.push(Resource {
                    id: id.clone(),
                    label,
                    content,
                    channel: mark.map(str::to_string),
                    uploads,
                });
            }
            if self.flaw == Flaw::Impure {
                role.push_str(&n.to_string());
            }
            if self.flaw == Flaw::RendersBudget && agent.budget.is_some() {
                role.push_str("budget\n");
            }
            let (second, label) = match self.flaw {
                Flaw::SameId => ("/w/A.md", "B.md"),
                Flaw::NoLabel => ("/w/B.md", ""),
                _ => ("/w/B.md", "B.md"),
            };
            let mut resources = vec![
                file("/w/A.md", "A.md", role),
                file(second, label, host.home.clone()),
            ];
            resources.extend(channels);
            Ok(resources)
        }
        fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
            let mut names: Vec<String> = agent
                .channels
                .iter()
                .flat_map(|c| c.secret_vars())
                .map(str::to_string)
                .collect();
            if self.flaw == Flaw::ExtraVariable {
                names.push("OTHER_TOKEN".into());
            }
            names
        }
        fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
            let content = ctx.fs.read(id)?;
            Ok(match self.flaw {
                Flaw::Lossy => content.map(|c| c.trim().to_string()),
                _ => content,
            })
        }
        fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
            let content = match (self.flaw, ctx.fs.read(&resource.id)?) {
                (Flaw::Appends, Some(old)) => old + &resource.content,
                _ => resource.content.clone(),
            };
            ctx.fs.write(&resource.id, &content)
        }
        /// `Lists` lists the role it finds in `/w/A.md`; `ListsWrong` loses its last line;
        /// `ListsTwo` finds it twice; `ListsBlocked` says it can't be imported; `ListsBadRight`
        /// gives a right that doesn't parse; `ListsExtraFile` names a file the render doesn't
        /// write; `ListsChannel` finds a channel the render didn't have; `ListFails` fails;
        /// `RendersBudget` renders a budget line the listing can't give back. Every listing starts with a carrier of warnings,
        /// which isn't a candidate. Other flaws can't list.
        fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
            let role = ctx.host.fs.read("/w/A.md")?.unwrap_or_default();
            let found = ImportedAgent {
                name: "reviewer".into(),
                identity: "/w".into(),
                native: "/w".into(),
                workspace: Some("/w".into()),
                role: role.clone(),
                ..Default::default()
            };
            let carrier = ImportedAgent {
                warnings: vec![Diagnostic::warning("sample/listing", "careful")],
                ..Default::default()
            };
            let found = match self.flaw {
                Flaw::Lists => vec![found],
                Flaw::ListsWrong => vec![ImportedAgent {
                    role: role.lines().next().unwrap_or_default().to_string(),
                    ..found
                }],
                Flaw::ListsTwo => vec![found.clone(), found],
                Flaw::ListsBlocked => vec![ImportedAgent {
                    unsupported: vec![crate::Unsupported::new("A.md", "is odd")],
                    ..found
                }],
                Flaw::ListsBadRight => vec![ImportedAgent {
                    rights: crate::ImportedRights {
                        ask: vec!["everything".into()],
                        ..Default::default()
                    },
                    ..found
                }],
                Flaw::ListsExtraFile => vec![ImportedAgent {
                    files: vec!["/w/A.md".into(), "/w/C.md".into()],
                    ..found
                }],
                Flaw::ListsChannel => vec![ImportedAgent {
                    channels: listening().channels,
                    ..found
                }],
                // Reads the budget line as a setting, which the listing has no field for.
                Flaw::RendersBudget => vec![ImportedAgent {
                    role: role.replace("budget\n", ""),
                    ..found
                }],
                // The token it finds in `/w/alerts.txt`, under the name it proposes for it.
                Flaw::ListsValues | Flaw::ListsNoValues => {
                    let token = ctx.host.fs.read("/w/alerts.txt")?.unwrap_or_default();
                    let mut vars = BTreeMap::new();
                    let mut secrets = Vec::new();
                    if self.flaw == Flaw::ListsValues {
                        vars.insert("ALERTS_TELEGRAM_BOT_TOKEN".to_string(), Secret::new(token));
                        secrets.push(crate::ImportedSecret {
                            name: "ALERTS_TELEGRAM_BOT_TOKEN".into(),
                            from: "/w/alerts.txt".into(),
                        });
                    }
                    vec![ImportedAgent {
                        channels: vec![ChannelSpec::Telegram {
                            name: "alerts".into(),
                            token: "ALERTS_TELEGRAM_BOT_TOKEN".into(),
                            chats: vec![],
                            users: vec![],
                            dm_only: false,
                        }],
                        vars,
                        secrets,
                        ..found
                    }]
                }
                // A tool reading a variable with the value it found: `info` is too short to be
                // applied, `DOCS_TOKEN` isn't named in `secrets`, or no tool reads it.
                Flaw::ListsShortValue | Flaw::ListsUnnamedValue | Flaw::ListsUnreadValue => {
                    let (name, value) = match self.flaw {
                        Flaw::ListsShortValue => ("LOG_LEVEL", "info"),
                        _ => ("DOCS_TOKEN", "conformance-value-9"),
                    };
                    let tools = match self.flaw {
                        Flaw::ListsUnreadValue => vec![],
                        _ => vec![crate::ToolSpec::Stdio {
                            name: "docs".into(),
                            command: "docs-server".into(),
                            args: vec![],
                            env: [(name.to_string(), format!("${{{name}}}"))]
                                .into_iter()
                                .collect(),
                        }],
                    };
                    let secrets = match self.flaw {
                        Flaw::ListsUnnamedValue => vec![],
                        _ => vec![crate::ImportedSecret {
                            name: name.into(),
                            from: "/w/A.md".into(),
                        }],
                    };
                    vec![ImportedAgent {
                        tools,
                        vars: BTreeMap::from([(name.to_string(), Secret::new(value.to_string()))]),
                        secrets,
                        ..found
                    }]
                }
                Flaw::ListFails => return Err(Error::Message("can't read /w".into())),
                _ => return Err(crate::provider::no_listing(self.name())),
            };
            Ok(std::iter::once(carrier).chain(found).collect())
        }
        /// Trailing newlines of the role don't count; `Reformats` also uppercases it.
        fn normalize(&self, id: &str, text: &str) -> Result<String> {
            if id != "/w/A.md" {
                return Ok(text.to_string());
            }
            if self.flaw == Flaw::TrimsOneNewline && text.ends_with("\n\n") {
                return Ok(text[..text.len() - 1].to_string());
            }
            let text = format!("{}\n", text.trim_end_matches('\n'));
            match self.flaw {
                Flaw::Reformats => Ok(text.to_uppercase()),
                Flaw::FailsToNormalize => Err(Error::Message("can't read it".into())),
                _ => Ok(text),
            }
        }
        fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
            match self.flaw {
                Flaw::Lingers => Ok(()),
                Flaw::FailsSecondRemove if ctx.fs.read(id)?.is_none() => {
                    Err(Error::Message("already gone".into()))
                }
                _ => ctx.fs.remove(id, None),
            }
        }
    }

    fn agent() -> AgentSpec {
        AgentSpec {
            name: "reviewer".into(),
            provider: "sample".into(),
            model: None,
            workspace: Some("/w".into()),
            role: "Review.\n".into(),
            skills: vec![],
            tools: vec![],
            rights: Rights::default(),
            budget: None,
            ..Default::default()
        }
    }

    fn listening() -> AgentSpec {
        let mut agent = agent();
        agent.channels = vec![ChannelSpec::Telegram {
            name: "alerts".into(),
            token: "ALERTS_BOT_TOKEN".into(),
            chats: vec![],
            users: vec![],
            dm_only: false,
        }];
        agent
    }

    /// Two cases also show each gets a fresh file system: rule 1 finds no operations in the second.
    #[test]
    fn passes_a_provider_that_follows_every_rule() {
        let elsewhere = HostInfo {
            home: "/Users/me".into(),
            env: BTreeMap::from([("SAMPLE_DIR".to_string(), "/opt".to_string())]),
        };
        let cases = [
            Case::new("bare agent", agent()),
            Case::new("on another host", agent()).on(elsewhere),
            Case::new("listening to a channel", listening()),
        ];
        assert_eq!(check_all(&sample(Flaw::None), &cases), Ok(()));
        conformance(&sample(Flaw::None), &cases);
    }

    #[test]
    fn names_the_rule_a_provider_breaks() {
        let failures = [
            (Flaw::Impure, "rule 1, render must be pure"),
            (Flaw::SameId, "rule 2, /w/A.md is rendered twice"),
            (Flaw::NoLabel, "rule 2, /w/B.md has no label"),
            (Flaw::NotOwned, "rule 2, /w/A.md is not owned by sample"),
            (
                Flaw::Lossy,
                "rule 3, /w/A.md doesn't read back what was written",
            ),
            (
                Flaw::Appends,
                "rule 4, /w/A.md changed after a second identical write",
            ),
            (
                Flaw::FailsSecondRemove,
                "rule 5, removing /w/A.md failed: already gone",
            ),
            (
                Flaw::Lingers,
                "rule 5, /w/A.md still reads back after remove",
            ),
            (
                Flaw::ForeignCode,
                "rule 6, check code other/careful doesn't start with sample/",
            ),
        ];
        for (flaw, what) in failures {
            assert_eq!(
                check_all(&sample(flaw), &[Case::new("bare agent", agent())]),
                Err(format!("sample conformance, bare agent: {what}")),
                "{flaw:?}"
            );
        }
        let channel_failures = [
            (
                Flaw::ForeignChannel,
                "rule 7, /w/alerts.txt is marked with channel elsewhere, which the agent doesn't listen to",
            ),
            (
                Flaw::UnmarkedChannel,
                "rule 7, no resource is marked with channel alerts",
            ),
            (
                Flaw::ExtraVariable,
                "rule 8, materializes OTHER_TOKEN, which the agent doesn't reference",
            ),
            (
                Flaw::ValueInId,
                "rule 9, /w/conformance-value-0.txt has a secret value in its id or label",
            ),
            (
                Flaw::Transforms,
                "rule 10, mask of /w/alerts.txt isn't its placeholder render",
            ),
            (
                Flaw::OtherIds,
                "rule 10, the value render has other ids than the placeholder render",
            ),
            (
                Flaw::OtherLabel,
                "rule 10, /w/alerts.txt has another label or channel mark in the placeholder render",
            ),
            (
                Flaw::OtherMark,
                "rule 10, /w/alerts.txt has another label or channel mark in the placeholder render",
            ),
            (
                Flaw::WritesPlaceholder,
                "rule 11, /w/alerts.txt writes ${ALERTS_BOT_TOKEN} instead of its value",
            ),
            (
                Flaw::UploadsPlaceholder,
                "rule 11, /w/alerts.txt writes ${ALERTS_BOT_TOKEN} instead of its value",
            ),
        ];
        for (flaw, what) in channel_failures {
            assert_eq!(
                check_all(&sample(flaw), &[Case::new("listening", listening())]),
                Err(format!("sample conformance, listening: {what}")),
                "{flaw:?}"
            );
        }
    }

    #[test]
    fn checks_normal_forms_against_the_placeholder_render() {
        let ok = Case::new("bare agent", agent())
            .with_variant("/w/A.md", "Review.")
            .with_variant("/w/A.md", "Review.\n\n\n");
        assert_eq!(check_all(&sample(Flaw::None), &[ok]), Ok(()));
        let failures = [
            (
                Flaw::Reformats,
                Case::new("bare agent", agent()),
                "rule 12, normalize changes the rendered content of /w/A.md",
            ),
            (
                Flaw::FailsToNormalize,
                Case::new("bare agent", agent()),
                "rule 12, normalize fails on the rendered content of /w/A.md",
            ),
            (
                Flaw::None,
                Case::new("bare agent", agent()).with_variant("/w/A.md", "Review it."),
                "rule 12, variant 0 of /w/A.md doesn't normalize to its rendered content",
            ),
            (
                Flaw::None,
                Case::new("bare agent", agent()).with_variant("/w/C.md", "Review."),
                "rule 12, variant 0 is for /w/C.md, which isn't rendered",
            ),
            (
                Flaw::TrimsOneNewline,
                Case::new("bare agent", agent()).with_variant("/w/A.md", "Review.\n\n\n"),
                "rule 12, normalize isn't idempotent on variant 0 of /w/A.md",
            ),
        ];
        for (flaw, case, what) in failures {
            assert_eq!(
                check_all(&sample(flaw), &[case]),
                Err(format!("sample conformance, bare agent: {what}")),
                "{flaw:?}"
            );
        }
    }

    #[test]
    fn lists_what_it_rendered_back_into_the_same_render() {
        let mut two_lines = agent();
        two_lines.role = "Review.\nThen merge.\n".into();
        assert_eq!(
            check_all(
                &sample(Flaw::Lists),
                &[Case::new("bare agent", two_lines.clone())]
            ),
            Ok(())
        );
        let failures = [
            (
                Flaw::ListsWrong,
                "rule 13, the listed agent renders /w/A.md differently",
            ),
            (Flaw::ListsTwo, "rule 13, list found 2 agents, not 1"),
            (Flaw::ListsBlocked, "rule 13, A.md is odd"),
            (
                Flaw::ListsBadRight,
                "rule 13, list gave the right everything",
            ),
            (
                Flaw::ListsExtraFile,
                "rule 13, list gave /w/C.md, which the render doesn't write",
            ),
            (
                Flaw::ListsChannel,
                "rule 13, the listed agent renders other resources",
            ),
            (Flaw::ListFails, "rule 13, list failed: can't read /w"),
            (
                Flaw::ListsShortValue,
                "rule 13, the listed agent reads ${LOG_LEVEL}, which the case doesn't, and the listing names no value for it that passes M4's value rules",
            ),
            (
                Flaw::ListsUnnamedValue,
                "rule 13, the listed agent reads ${DOCS_TOKEN}, which the case doesn't, and the listing names no value for it that passes M4's value rules",
            ),
            (
                Flaw::ListsUnreadValue,
                "rule 13, list found a value for DOCS_TOKEN, which the listed agent doesn't read",
            ),
        ];
        // Only what a listing gives makes the spec: a budget import never reads isn't kept.
        let mut budgeted = agent();
        budgeted.budget = Some(crate::Budget {
            amount: 5.0,
            currency: "usd".into(),
            period: "month".into(),
        });
        assert_eq!(
            check_all(
                &sample(Flaw::RendersBudget),
                &[Case::new("budget", budgeted)]
            ),
            Err(
                "sample conformance, budget: rule 13, the listed agent renders /w/A.md differently"
                    .into()
            )
        );
        for (flaw, what) in failures {
            assert_eq!(
                check_all(&sample(flaw), &[Case::new("two lines", two_lines.clone())]),
                Err(format!("sample conformance, two lines: {what}")),
                "{flaw:?}"
            );
        }
        // A case that can't round-trip by design skips rule 13 only.
        let unlisted = Case::new("unlisted", two_lines.clone()).unlisted();
        assert_eq!(check_all(&sample(Flaw::ListsBlocked), &[unlisted]), Ok(()));
        assert!(
            check_all(
                &sample(Flaw::ListsBlocked),
                &[Case::new("unlisted", two_lines.clone())]
            )
            .is_err()
        );
        // Every other rule still runs on it: rules 1 to 12, and rules 9 to 11's value checks
        // after the listing.
        for (flaw, case, what) in [
            (
                Flaw::Lossy,
                Case::new("unlisted", two_lines).unlisted(),
                "rule 3, /w/A.md doesn't read back what was written",
            ),
            (
                Flaw::ValueInId,
                Case::new("unlisted", listening()).unlisted(),
                "rule 9, /w/conformance-value-0.txt has a secret value in its id or label",
            ),
        ] {
            assert_eq!(
                check_all(&sample(flaw), &[case]),
                Err(format!("sample conformance, unlisted: {what}")),
                "{flaw:?}"
            );
        }
    }

    /// Plan Decision 31: a provider that writes values finds them in its files, so rule 13 writes
    /// the value render and renders the listed agent with the values it found, under the names it
    /// proposes. A listing that leaves the value out renders the placeholder instead.
    #[test]
    fn lists_a_provider_that_writes_values_with_the_values_it_found() {
        let case = || [Case::new("listening to a channel", listening())];
        assert_eq!(check_all(&sample(Flaw::ListsValues), &case()), Ok(()));
        assert_eq!(
            check_all(&sample(Flaw::ListsNoValues), &case()),
            Err(
                "sample conformance, listening to a channel: rule 13, the listed agent renders /w/alerts.txt differently"
                    .into()
            )
        );
    }

    #[test]
    #[should_panic(expected = "sample conformance, bare agent: rule 1, render must be pure")]
    fn panics_so_the_calling_test_fails() {
        conformance(&sample(Flaw::Impure), &[Case::new("bare agent", agent())]);
    }

    #[derive(Clone, Copy, Debug, PartialEq)]
    enum ApiFlaw {
        None,
        NotOwned,
        PostsOnRead,
        PostsOnInspect,
        RewritesEveryTime,
        SendsAuthorization,
        BadPath,
        UsesFiles,
    }

    /// An API provider keeping each role at `/v1/docs/<agent>` of its account, with one flaw.
    struct ApiSample(ApiFlaw);

    fn call(
        ctx: &ProviderContext,
        method: Method,
        path: &str,
        body: &str,
        auth: bool,
    ) -> Result<HttpResponse> {
        let mut headers = vec![("accept".to_string(), "text/plain".to_string())];
        if auth {
            headers.push(("Authorization".into(), "Bearer mine".into()));
        }
        ctx.http.unwrap().send(&HttpRequest {
            method,
            path: path.into(),
            query: vec![],
            headers,
            body: body.as_bytes().to_vec(),
        })
    }

    impl Provider for ApiSample {
        fn name(&self) -> &str {
            "api"
        }
        fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
            vec![Diagnostic::warning("api/careful", "careful")]
        }
        fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
            Ok(vec![Resource {
                id: format!("api://docs/{}", agent.name),
                label: format!("docs/{}", agent.name),
                content: agent.role.clone(),
                channel: None,
                uploads: Vec::new(),
            }])
        }
        fn owns(&self, id: &str) -> bool {
            self.0 != ApiFlaw::NotOwned && id.starts_with("api://docs/")
        }
        fn inspect(&self, _agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
            let method = match self.0 {
                ApiFlaw::PostsOnInspect => Method::Post,
                _ => Method::Get,
            };
            call(ctx, method, "/v1/docs", "", false)?;
            Ok(vec![])
        }
        fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
            if self.0 == ApiFlaw::PostsOnRead {
                call(ctx, Method::Post, "/v1/touch", "", false)?;
            }
            if self.0 == ApiFlaw::UsesFiles {
                return ctx.fs.read(id);
            }
            let path = format!("/v1/docs/{}", id.trim_start_matches("api://docs/"));
            let response = call(ctx, Method::Get, &path, "", false)?;
            Ok((response.status == 200).then(|| String::from_utf8(response.body).unwrap()))
        }
        fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
            let name = resource.id.trim_start_matches("api://docs/");
            let path = match self.0 {
                ApiFlaw::BadPath => format!("/v1//docs/{name}"),
                _ => format!("/v1/docs/{name}"),
            };
            if self.0 != ApiFlaw::RewritesEveryTime
                && self.read(&resource.id, ctx)?.as_deref() == Some(resource.content.as_str())
            {
                return Ok(());
            }
            let auth = self.0 == ApiFlaw::SendsAuthorization;
            call(ctx, Method::Post, &path, &resource.content, auth).map(drop)
        }
        fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
            let path = format!("/v1/docs/{}", id.trim_start_matches("api://docs/"));
            call(ctx, Method::Delete, &path, "", false).map(drop)
        }
    }

    /// Documents by path; `//` collapses, as a lenient server would.
    #[derive(Default)]
    struct Docs(Mutex<BTreeMap<String, String>>);

    impl HttpTransport for Docs {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse> {
            let path = request.path.replace("//", "/");
            let mut docs = self.0.lock().unwrap();
            let reply = |status: u16, body: String| HttpResponse {
                status,
                headers: vec![],
                body: body.into_bytes(),
            };
            Ok(match request.method {
                Method::Get => match docs.get(&path) {
                    Some(body) => reply(200, body.clone()),
                    None => reply(404, String::new()),
                },
                Method::Post => {
                    docs.insert(path, String::from_utf8(request.body.clone()).unwrap());
                    reply(200, String::new())
                }
                Method::Delete => {
                    docs.remove(&path);
                    reply(200, String::new())
                }
            })
        }
    }

    fn fresh() -> Box<dyn HttpTransport> {
        Box::new(Docs::default())
    }

    #[test]
    fn passes_an_api_provider_that_follows_every_rule() {
        let cases = [
            Case::new("bare agent", agent()),
            Case::new("another", agent()),
        ];
        assert_eq!(
            check_all_api(&ApiSample(ApiFlaw::None), &cases, &fresh),
            Ok(())
        );
        conformance_api(&ApiSample(ApiFlaw::None), &cases, &fresh);
    }

    #[test]
    fn names_the_api_rule_a_provider_breaks() {
        for (flaw, what) in [
            (
                ApiFlaw::NotOwned,
                "rule 2, api://docs/reviewer is not owned by api",
            ),
            (ApiFlaw::PostsOnRead, "rule A3, read sent POST /v1/touch"),
            (
                ApiFlaw::PostsOnInspect,
                "rule A3, inspect sent POST /v1/docs",
            ),
            (
                ApiFlaw::RewritesEveryTime,
                "rule A4, a second identical write sent POST /v1/docs/reviewer",
            ),
            (
                ApiFlaw::SendsAuthorization,
                "rule A1, POST /v1/docs/reviewer carries a header the transport refuses",
            ),
            (
                ApiFlaw::BadPath,
                "rule A2, POST /v1//docs/reviewer isn't a path the transport forwards",
            ),
            (
                ApiFlaw::UsesFiles,
                "rule 3, writing api://docs/reviewer failed: no file system: read api://docs/reviewer",
            ),
        ] {
            assert_eq!(
                check_all_api(
                    &ApiSample(flaw),
                    &[Case::new("bare agent", agent())],
                    &fresh
                ),
                Err(format!("api conformance, bare agent: {what}")),
                "{flaw:?}"
            );
        }
    }
}
