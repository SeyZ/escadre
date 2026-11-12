use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use escadre_provider::{AgentSpec, Diagnostic, Error, Provider, Resource, Rights};
use serde::Serialize;

use crate::hosts::{
    Hosts, Place, dedupe_unreachable, display_label, key_machine, located_id, machine, provider_id,
    reached_place,
};
use crate::paths::resolve_path;
use crate::resolve::{ProviderResolver, ResolvedAgent};
use crate::rights::format_right;
use crate::state::{AgentState, Record, ResourceState, RightsState, State, hash_content};
use crate::targets::Host;

// The plan types serialize to the `changes` of `--json` (M2 spec §6).

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentAction {
    Create,
    Update,
    Destroy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceAction {
    Create,
    Update,
    Delete,
}

/// What happened to a managed resource since the last apply.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Outside {
    Changed,
    Deleted,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Sign {
    #[serde(rename = "+")]
    Plus,
    #[serde(rename = "-")]
    Minus,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Allow,
    Ask,
    Deny,
}

impl Level {
    pub const ALL: [Level; 3] = [Level::Allow, Level::Ask, Level::Deny];

    pub fn as_str(self) -> &'static str {
        match self {
            Level::Allow => "allow",
            Level::Ask => "ask",
            Level::Deny => "deny",
        }
    }
}

impl RightsState {
    pub fn level(&self, level: Level) -> &[String] {
        match level {
            Level::Allow => &self.allow,
            Level::Ask => &self.ask,
            Level::Deny => &self.deny,
        }
    }

    pub fn from_rights(rights: &Rights) -> RightsState {
        let strings = |list: &[escadre_provider::Right]| list.iter().map(format_right).collect();
        RightsState {
            allow: strings(&rights.allow),
            ask: strings(&rights.ask),
            deny: strings(&rights.deny),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ResourceChange {
    /// The located id, the resource's key in state.
    pub id: String,
    /// The host key of a remote resource; `None` on this machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The provider's label; output shows `<host>:<label>` for a remote resource.
    pub label: String,
    pub action: ResourceAction,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub outside: Option<Outside>,
    /// The content to write, for `Create` and `Update`. Never serialized.
    #[serde(skip)]
    pub content: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RightsChange {
    pub sign: Sign,
    pub level: Level,
    pub right: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentChange {
    pub agent: String,
    pub provider: String,
    /// The target the agent is on after the change (before it, for a destroy); `None` on this machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    pub action: AgentAction,
    /// A destroy of the previous provider's resources, run after the new provider's create.
    pub after_create: bool,
    pub rights: Vec<RightsChange>,
    pub resources: Vec<ResourceChange>,
    /// The rights to record, for `Create` and `Update`. Never serialized.
    #[serde(skip)]
    pub next_rights: Option<RightsState>,
    /// State records of files this change writes under another key for the same machine (the
    /// host entry changed, `ci-1.internal` to `deploy@ci-1.internal`). Apply drops them in the
    /// same save that records the change, instead of removing the file. Never serialized.
    #[serde(skip)]
    pub replaces: Vec<String>,
}

/// A resource that already holds the desired content but was recorded with another hash (edited
/// by hand, then the same edit made in the config).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StaleHash {
    pub agent: String,
    pub id: String,
    /// The hash of the content on disk, which is also the desired content.
    pub hash: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Plan {
    /// Unchanged agents are left out.
    pub changes: Vec<AgentChange>,
    /// Hashes apply records without writing anything. They aren't changes, so the plan doesn't show them.
    pub stale_hashes: Vec<StaleHash>,
}

/// How many agent lines a plan has, by action.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    pub create: usize,
    pub update: usize,
    pub destroy: usize,
}

impl Plan {
    pub fn summary(&self) -> Summary {
        let count = |action| self.changes.iter().filter(|c| c.action == action).count();
        Summary {
            create: count(AgentAction::Create),
            update: count(AgentAction::Update),
            destroy: count(AgentAction::Destroy),
        }
    }
}

pub struct PlanOutput {
    pub plan: Plan,
    /// `inspect` warnings and any errors; an error means the plan must not be applied.
    pub diagnostics: Vec<Diagnostic>,
}

/// `-` for strings that left a level (previous order), then `+` for strings that joined it (next order),
/// level by level: allow, ask, deny.
pub fn diff_rights(previous: &RightsState, next: &RightsState) -> Vec<RightsChange> {
    let mut changes = Vec::new();
    for level in Level::ALL {
        let (before, after) = (previous.level(level), next.level(level));
        for right in before.iter().filter(|r| !after.contains(r)) {
            changes.push(RightsChange {
                sign: Sign::Minus,
                level,
                right: right.clone(),
            });
        }
        for right in after.iter().filter(|r| !before.contains(r)) {
            changes.push(RightsChange {
                sign: Sign::Plus,
                level,
                right: right.clone(),
            });
        }
    }
    changes
}

/// The resources an agent renders on one placement.
struct Placement<'a> {
    host: Option<&'a Host>,
    rendered: Vec<Resource>,
}

/// The place of `resource`, rendered on `host`.
fn rendered_place(host: Option<&Host>, resource: &Resource) -> Place {
    (host.map(machine), resource.id.clone())
}

/// Where a recorded resource sits: its key's host, on the port it was reached on, else its
/// key's own, else 22. Never the current config's targets, which may have changed since.
fn recorded_place(located: &str, recorded: &ResourceState) -> Place {
    let key = recorded.host.as_deref();
    let on = key.map(|key| key_machine(key, recorded.port));
    (on, provider_id(key, located).to_string())
}

/// What the configured agents render, by located id and by `Place`, since two host keys can
/// reach one machine.
struct Desired<'h> {
    ids: HashSet<String>,
    places: HashSet<Place>,
    hosts: &'h dyn Hosts,
}

impl<'h> Desired<'h> {
    fn new(hosts: &'h dyn Hosts) -> Desired<'h> {
        Desired {
            ids: HashSet::new(),
            places: HashSet::new(),
            hosts,
        }
    }

    /// Records `resource`, rendered on `host`, and returns its located id.
    fn insert(&mut self, host: Option<&Host>, resource: &Resource) -> String {
        let id = located_id(host.map(|h| h.key.as_str()), &resource.id);
        self.places.insert(rendered_place(host, resource));
        self.ids.insert(id.clone());
        id
    }

    /// The rendered places a record's file may sit at: where it was recorded, and where its key
    /// is reached now (a port can change while the files stay).
    fn rendered_places_of(&self, located: &str, recorded: &ResourceState) -> Vec<Place> {
        let mut found = Vec::new();
        for place in [
            recorded_place(located, recorded),
            reached_place(self.hosts, recorded.host.as_deref(), located),
        ] {
            if self.places.contains(&place) && !found.contains(&place) {
                found.push(place);
            }
        }
        found
    }

    /// Whether a configured agent renders the file a record names, under its key or another one
    /// for the same machine. Such a file is never removed.
    fn keeps(&self, located: &str, recorded: &ResourceState) -> bool {
        self.ids.contains(located) || !self.rendered_places_of(located, recorded).is_empty()
    }
}

/// Diffs the configured agents against state and what providers read back (M1 spec §8), on every
/// placement: one agent on one host (M2 spec §5). A switch that stopped halfway resumes: its
/// `retiring` record becomes the `destroy (after create)`. Destroying everything is
/// `compute_plan(&[], ..)`.
pub fn compute_plan(
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
) -> PlanOutput {
    let mut changes = Vec::new();
    let mut after_create = Vec::new();
    let mut stale_hashes = Vec::new();
    // No delete or destroy removes a file a configured agent renders, so a file another agent takes
    // over (after a rename, a workspace handed on, or a new key for the same machine) is never
    // removed once it's written.
    let mut desired = Desired::new(hosts);
    // What each agent renders (located ids), keyed by (name, provider) so `released` knows what a
    // kept agent (same name and provider) still writes.
    let mut rendered_by: HashMap<(&str, &str), Vec<String>> = HashMap::new();
    // The first agent to render each remote id, in config order, and the ids a later agent also
    // renders. Ids depend on each host's home, so remote duplicates show up only here.
    let mut owners: HashMap<String, &str> = HashMap::new();
    let mut shared: HashSet<String> = HashSet::new();
    // Diagnostics buffered per agent, so M1 order is kept (agent A's inspect, then A's resources, then B's).
    let mut agent_diagnostics: HashMap<&str, Vec<Diagnostic>> = HashMap::new();
    // The rendered resources for each agent and placement, so the main loop doesn't render again.
    let mut placements_map: HashMap<&str, Vec<Placement>> = HashMap::new();

    // One pass: inspect and render each placement, record what it renders, buffer diagnostics.
    for agent in agents {
        let name = agent.spec.name.as_str();
        let provider = agent.spec.provider.as_str();
        let mut agent_diags = Vec::new();
        let mut placements_list = Vec::new();
        let mut agent_renders = Vec::new();
        let mut blocked = false;

        for host in placements(agent) {
            let key = host.map(|h| h.key.as_str());
            let ctx =
                match hosts.context(key, &agent.provider.env(), &agent.provider.env_presence()) {
                    Ok(ctx) => ctx,
                    Err(error) => {
                        agent_diags.push(failed(error, name, key));
                        blocked = true;
                        continue;
                    }
                };
            let spec = match key {
                None => Cow::Borrowed(&agent.spec),
                Some(_) => Cow::Owned(on_host(&agent.spec, &ctx.home)),
            };
            match agent.provider.inspect(&spec, &ctx) {
                Ok(found) => agent_diags.extend(found.into_iter().map(|mut d| {
                    d.agent.get_or_insert_with(|| name.to_string());
                    if let Some(key) = key {
                        d.host.get_or_insert_with(|| key.to_string());
                    }
                    d
                })),
                Err(error) => agent_diags.push(failed(error, name, key)),
            }
            let rendered: Vec<Resource> = match key {
                None => agent.resources.clone(),
                Some(_) => match agent.provider.render(&spec, &ctx.host()) {
                    Ok(r) => r,
                    Err(error) => {
                        agent_diags.push(failed(error, name, key));
                        blocked = true;
                        continue;
                    }
                },
            };
            for resource in &rendered {
                let id = desired.insert(host, resource);
                if key.is_some() {
                    let owner = owners.entry(id.clone()).or_insert(name);
                    if *owner != name {
                        shared.insert(id.clone());
                    }
                }
                agent_renders.push(id);
            }
            placements_list.push(Placement { host, rendered });
        }

        if blocked {
            // If any placement failed, skip the agent entirely; diagnostics were buffered.
            if !agent_diags.is_empty() {
                agent_diagnostics.insert(name, agent_diags);
            }
            continue;
        }
        if !placements_list.is_empty() {
            placements_map.insert(name, placements_list);
        }
        if !agent_renders.is_empty() {
            rendered_by.insert((name, provider), agent_renders);
        }
        if !agent_diags.is_empty() {
            agent_diagnostics.insert(name, agent_diags);
        }
    }

    let released = released(&rendered_by, state);
    // Records no configured agent renders under their own key, though one renders their file under
    // another key for the same machine: kept, and replaced by the change that writes that file.
    let mut superseded: HashMap<Place, Vec<&str>> = HashMap::new();
    for record in state.agents.values().flat_map(AgentState::records) {
        for (id, recorded) in record.resources {
            if desired.ids.contains(id) {
                continue;
            }
            for place in desired.rendered_places_of(id, recorded) {
                superseded.entry(place).or_default().push(id);
            }
        }
    }
    let mut diagnostics = Vec::new();

    for agent in agents {
        let name = &agent.spec.name;
        if let Some(diags) = agent_diagnostics.remove(name.as_str()) {
            diagnostics.extend(diags);
        }
        let provider = agent.spec.provider.as_str();
        let target = agent.target.as_ref().map(|t| t.name.clone());
        let previous = state.agents.get(name);
        if let Some(d) = previous.and_then(|p| switch_in_progress(name, p, provider)) {
            diagnostics.push(d);
            continue;
        }
        let records: Vec<Record> = previous.map(|p| p.records().collect()).unwrap_or_default();
        // The record of the configured provider: the agent's own, or the retiring one when you
        // switch back halfway through a switch.
        let same_provider = records.iter().find(|r| r.provider == provider).copied();
        let swapped = same_provider.is_some() && previous.is_some_and(|p| p.provider != provider);
        let next_rights = RightsState::from_rights(&agent.spec.rights);
        let mut resources = Vec::new();
        let mut replaces = Vec::new();
        let mut blocked = false;

        let Some(placements_list) = placements_map.get(name.as_str()) else {
            continue;
        };

        for placement in placements_list {
            let key = placement.host.map(|h| h.key.as_str());
            let ctx =
                match hosts.context(key, &agent.provider.env(), &agent.provider.env_presence()) {
                    Ok(ctx) => ctx,
                    Err(error) => {
                        diagnostics.push(failed(error, name, key));
                        blocked = true;
                        continue;
                    }
                };

            for resource in &placement.rendered {
                let id = located_id(key, &resource.id);
                let label = display_label(key, &resource.label);
                // An earlier agent in the file renders this id on this host: a duplicate,
                // whether or not either side changed.
                if let Some(owner) = owners.get(&id).filter(|owner| **owner != name) {
                    diagnostics.push(
                        Diagnostic::error(
                            "resource/duplicate",
                            format!("{owner} and {name} both write {label}"),
                        )
                        .with_fix("give each agent its own workspace"),
                    );
                    blocked = true;
                    continue;
                }
                let actual = match agent.provider.read(&resource.id, &ctx) {
                    Ok(actual) => actual,
                    Err(error) => {
                        diagnostics.push(failed(error, name, key));
                        blocked = true;
                        continue;
                    }
                };
                let replaced = superseded.get(&rendered_place(placement.host, resource));
                let recorded = same_provider.and_then(|r| r.resources.get(&id));
                let (action, outside) = match (recorded, actual) {
                    (Some(recorded), Some(actual)) if actual == resource.content => {
                        let hash = hash_content(&actual);
                        if hash != recorded.hash {
                            stale_hashes.push(StaleHash {
                                agent: name.clone(),
                                id: id.clone(),
                                hash,
                            });
                        }
                        continue;
                    }
                    (Some(_), None) => (ResourceAction::Update, Some(Outside::Deleted)),
                    (Some(recorded), Some(actual)) if hash_content(&actual) != recorded.hash => {
                        (ResourceAction::Update, Some(Outside::Changed))
                    }
                    (Some(_), Some(_)) => (ResourceAction::Update, None),
                    (None, None) => (ResourceAction::Create, None),
                    (None, Some(_)) if released.contains(id.as_str()) || replaced.is_some() => {
                        (ResourceAction::Create, None)
                    }
                    // A later agent renders this id too; its duplicate says why.
                    (None, Some(_)) if shared.contains(&id) => {
                        blocked = true;
                        continue;
                    }
                    (None, Some(_)) => {
                        diagnostics.push(
                            Diagnostic::error(
                                "resource/unmanaged",
                                format!("{label} already exists and isn't managed by Escadre"),
                            )
                            .with_fix(format!("remove it, or point {name} at an empty workspace"))
                            .with_agent(name)
                            .with_path(vec!["agents".into(), name.as_str().into()]),
                        );
                        blocked = true;
                        continue;
                    }
                };
                if let Some(ids) = replaced {
                    for id in ids {
                        if !replaces.iter().any(|r| r == id) {
                            replaces.push(id.to_string());
                        }
                    }
                }
                resources.push(ResourceChange {
                    id,
                    host: key.map(str::to_string),
                    label: resource.label.clone(),
                    action,
                    outside,
                    content: Some(resource.content.clone()),
                });
            }
        }
        if let Some(record) = same_provider {
            for (id, recorded) in record.resources {
                if !desired.keeps(id, recorded) {
                    resources.push(deleted(id, recorded));
                }
            }
        }
        if blocked {
            continue;
        }
        if let Err(d) = refuse_foreign(agent.provider.as_ref(), name, &resources) {
            diagnostics.push(*d);
            continue;
        }

        // The other record (the one being switched from, or still retiring) goes once this
        // agent's files are written.
        if let Some(old) = records.iter().find(|r| r.provider != provider) {
            match destroy(name, *old, true, &desired, providers) {
                Ok(change) => after_create.push(change),
                Err(d) => {
                    diagnostics.push(*d);
                    continue;
                }
            }
        }
        let action = match same_provider {
            Some(_) => AgentAction::Update,
            None => AgentAction::Create,
        };
        // A retiring record has no rights: they always diff against the agent's own.
        let no_rights = RightsState::default();
        let rights = diff_rights(previous.map_or(&no_rights, |p| &p.rights), &next_rights);
        let moved = previous.is_some_and(|p| p.target != target);
        // Switching back always shows, so apply swaps the records.
        if action == AgentAction::Update
            && resources.is_empty()
            && rights.is_empty()
            && !moved
            && !swapped
        {
            continue;
        }
        changes.push(AgentChange {
            agent: name.clone(),
            provider: agent.spec.provider.clone(),
            target,
            action,
            after_create: false,
            rights,
            resources,
            next_rights: Some(next_rights),
            replaces,
        });
    }

    changes.append(&mut after_create);
    for (name, previous) in &state.agents {
        if agents.iter().any(|a| &a.spec.name == name) {
            continue;
        }
        // A pending switch's old record goes first, so the agent's own record outlives it.
        for record in previous.records().rev() {
            match destroy(name, record, false, &desired, providers) {
                Ok(change) => changes.push(change),
                Err(d) => diagnostics.push(*d),
            }
        }
    }
    dedupe_unreachable(&mut diagnostics);
    PlanOutput {
        plan: Plan {
            changes,
            stale_hashes,
        },
        diagnostics,
    }
}

/// `provider/failed` for `agent`, on `host` unless the error names its own.
fn failed(error: Error, agent: &str, host: Option<&str>) -> Diagnostic {
    let mut d = error.into_diagnostic("provider/failed").with_agent(agent);
    if d.host.is_none() {
        d.host = host.map(str::to_string);
    }
    d
}

/// Refuses, before anything is removed, a deleted id its provider doesn't manage (a hand-edited
/// state file). No I/O, so a file that can't be read, or a host that's gone, is still removable.
fn refuse_foreign(
    provider: &dyn Provider,
    agent: &str,
    resources: &[ResourceChange],
) -> Result<(), Box<Diagnostic>> {
    for resource in resources
        .iter()
        .filter(|r| r.action == ResourceAction::Delete)
    {
        let host = resource.host.as_deref();
        let id = provider_id(host, &resource.id);
        if !provider.owns(id) {
            let message = format!("{} doesn't manage {id}", provider.name());
            return Err(Box::new(failed(Error::Message(message), agent, host)));
        }
    }
    Ok(())
}

/// The hosts an agent is placed on: this machine (`None`), or every host of its target, in order.
fn placements(agent: &ResolvedAgent) -> Vec<Option<&Host>> {
    match &agent.target {
        None => vec![None],
        Some(target) => target.hosts.iter().map(Some).collect(),
    }
}

/// `spec` for one remote host: its workspace's `~/` expanded against that host's `home`.
fn on_host(spec: &AgentSpec, home: &str) -> AgentSpec {
    let mut spec = spec.clone();
    spec.workspace = spec.workspace.map(|w| {
        resolve_path(&w, Path::new("/"), home)
            .to_string_lossy()
            .into_owned()
    });
    spec
}

fn deleted(id: &str, recorded: &ResourceState) -> ResourceChange {
    ResourceChange {
        id: id.to_string(),
        host: recorded.host.clone(),
        label: recorded.label.clone(),
        action: ResourceAction::Delete,
        outside: None,
        content: None,
    }
}

/// Deletes every resource `record` holds except the files `keep` still renders, through its
/// provider, which must still be available.
fn destroy(
    name: &str,
    record: Record,
    after_create: bool,
    keep: &Desired<'_>,
    providers: &dyn ProviderResolver,
) -> Result<AgentChange, Box<Diagnostic>> {
    let provider = match providers.resolve(record.provider) {
        Ok(Some(p)) => p,
        Ok(None) if record.retiring => {
            return Err(Box::new(retiring_unavailable(name, record.provider)));
        }
        Ok(None) => return Err(Box::new(unavailable(name, record.provider))),
        Err(error) => {
            return Err(Box::new(
                error.into_diagnostic("provider/failed").with_agent(name),
            ));
        }
    };
    let resources: Vec<ResourceChange> = record
        .resources
        .iter()
        .filter(|(id, r)| !keep.keeps(id, r))
        .map(|(id, r)| deleted(id, r))
        .collect();
    refuse_foreign(provider.as_ref(), name, &resources)?;
    Ok(AgentChange {
        agent: name.to_string(),
        provider: record.provider.to_string(),
        target: record.target.map(str::to_string),
        action: AgentAction::Destroy,
        after_create,
        rights: Vec::new(),
        resources,
        next_rights: None,
        replaces: Vec::new(),
    })
}

/// `state/switch-in-progress` when `provider` is neither side of a switch `previous` hasn't finished.
fn switch_in_progress(name: &str, previous: &AgentState, provider: &str) -> Option<Diagnostic> {
    let retiring = previous.retiring.as_ref()?;
    if provider == previous.provider || provider == retiring.provider {
        return None;
    }
    let d = Diagnostic::error(
        "state/switch-in-progress",
        format!(
            "{name} is still switching from {} to {}",
            retiring.provider, previous.provider
        ),
    )
    .with_fix(format!(
        "set provider: {} (or {}) and apply to finish that switch first",
        previous.provider, retiring.provider
    ))
    .with_agent(name)
    .with_path(vec!["agents".into(), name.into(), "provider".into()]);
    Some(d)
}

/// Ids the plan takes from the state record that holds them: every id of a record it destroys (an
/// agent no longer configured, the previous provider of a switch, or a switch's retiring record),
/// and the ids a kept record's agent no longer renders. An agent that renders one of them creates
/// it, rather than finding it unmanaged.
fn released<'a>(
    rendered_by: &HashMap<(&str, &str), Vec<String>>,
    state: &'a State,
) -> HashSet<&'a str> {
    let mut ids = HashSet::new();
    for (name, previous) in &state.agents {
        for record in previous.records() {
            let still_renders = rendered_by.get(&(name.as_str(), record.provider));
            let renders =
                |id: &str| still_renders.is_some_and(|located| located.iter().any(|loc| loc == id));
            ids.extend(
                record
                    .resources
                    .keys()
                    .map(String::as_str)
                    .filter(|id| !renders(id)),
            );
        }
    }
    ids
}

/// `provider/unavailable` for a managed agent whose provider can't be found.
pub(crate) fn unavailable(agent: &str, provider: &str) -> Diagnostic {
    Diagnostic::error(
        "provider/unavailable",
        format!("provider \"{provider}\" isn't available for {agent}"),
    )
    .with_fix(format!(
        "install escadre-provider-{provider}, or remove {agent} from .escadre/state.json"
    ))
    .with_agent(agent)
}

/// `provider/unavailable` for the provider a pending switch is retiring. Dropping that record
/// alone lets the switch finish; dropping the whole agent would leave its new files unmanaged.
fn retiring_unavailable(agent: &str, provider: &str) -> Diagnostic {
    unavailable(agent, provider).with_fix(format!(
        "install escadre-provider-{provider}, or remove the retiring entry of {agent} from .escadre/state.json"
    ))
}
