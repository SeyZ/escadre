use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::path::Path;

use escadre_provider::{
    AgentSpec, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource, Rights, Secret,
    mask,
};
use serde::Serialize;

use crate::hosts::{
    Hosts, Place, dedupe_unreachable, display_label, key_machine, located_id, machine, provider_id,
    reached_place,
};
use crate::paths::resolve_path;
use crate::resolve::{ProviderResolver, ResolvedAgent, channel_marks};
use crate::rights::format_right;
use crate::secrets::value_char;
use crate::state::{AgentState, Record, ResourceState, RightsState, State, hash_content};
use crate::targets::Host;

// The plan types serialize to the `changes` of `--json` (M2 spec §6).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentAction {
    #[default]
    Create,
    Update,
    Destroy,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ResourceAction {
    #[default]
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
    /// Only secret values differ: a rotated token, or one changed by hand.
    Secret,
    /// A value it holds isn't set, and its hash differs from state's.
    Unchecked,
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

/// `Debug` shows `values` by length only: it holds secret values.
#[derive(Clone, Default, PartialEq, Eq, Serialize)]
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
    /// For `Outside::Unchecked`: the variables it holds that aren't set, in `vars` order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unset: Vec<String>,
    /// The channel a channel resource binds its agent to.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channel: Option<String>,
    /// For `Create` and `Update`: the placeholder render, what state hashes. Never serialized.
    #[serde(skip)]
    pub content: Option<String>,
    /// The value render, what `apply` writes, when the resource holds variables and every one is
    /// resolved. Never serialized.
    #[serde(skip)]
    pub values: Option<String>,
    /// That channel's bot (its token's variable name). Never serialized.
    #[serde(skip)]
    pub bot: Option<String>,
    /// The materialized variables it holds. Never serialized.
    #[serde(skip)]
    pub vars: Vec<String>,
}

impl fmt::Debug for ResourceChange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        struct Bytes(usize);
        impl fmt::Debug for Bytes {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "<{} bytes>", self.0)
            }
        }
        f.debug_struct("ResourceChange")
            .field("id", &self.id)
            .field("host", &self.host)
            .field("label", &self.label)
            .field("action", &self.action)
            .field("outside", &self.outside)
            .field("unset", &self.unset)
            .field("channel", &self.channel)
            .field("content", &self.content)
            .field("values", &self.values.as_ref().map(|v| Bytes(v.len())))
            .field("bot", &self.bot)
            .field("vars", &self.vars)
            .finish()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RightsChange {
    pub sign: Sign,
    pub level: Level,
    pub right: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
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
    /// The channels to record as listened to, for `Create` and `Update`. Never serialized.
    #[serde(skip)]
    pub next_listens: Vec<String>,
    /// State records of files this change writes under another key for the same machine (the
    /// host entry changed, `ci-1.internal` to `deploy@ci-1.internal`). Apply drops them in the
    /// same save that records the change, instead of removing the file. Never serialized.
    #[serde(skip)]
    pub replaces: Vec<String>,
}

/// A resource that already holds the desired content but was recorded otherwise: with another
/// hash (edited by hand, then the same edit made in the config), or other variable names (a
/// variable renamed, its value kept). Apply refreshes the record silently.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StaleHash {
    pub agent: String,
    pub id: String,
    /// The hash of the content on disk (its values masked back to placeholders), which is also
    /// the desired content.
    pub hash: String,
    /// What the render says of it, names only: its channel, that channel's bot, the
    /// materialized variables it holds.
    pub channel: Option<String>,
    pub bot: Option<String>,
    pub vars: Vec<String>,
}

impl StaleHash {
    /// Whether `recorded` already says all of this.
    fn is_recorded(&self, recorded: &ResourceState) -> bool {
        self.hash == recorded.hash
            && self.channel == recorded.channel
            && self.bot == recorded.bot
            && self.vars == recorded.vars
    }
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

/// What a plan knows beyond agents and state. `Debug` shows names only.
#[derive(Clone, Default)]
pub struct PlanInputs {
    /// Resolved secret values, by name. A materialized name missing here is unset.
    pub values: BTreeMap<String, String>,
}

impl fmt::Debug for PlanInputs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&String> = self.values.keys().collect();
        f.debug_struct("PlanInputs")
            .field("values", &names)
            .finish()
    }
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
    /// The placeholder render.
    rendered: Vec<Resource>,
    /// The value render's contents, by provider id, when the agent materializes variables and
    /// every one is resolved: what `apply` writes.
    values: HashMap<String, String>,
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
/// `compute_plan(&[], ..)`. Without secret values: `compute_plan_with` and default inputs.
pub fn compute_plan(
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
) -> PlanOutput {
    compute_plan_with(agents, state, providers, hosts, &PlanInputs::default())
}

/// `compute_plan` with secret values (M4 spec §6.3): resources holding materialized variables are
/// compared through their placeholder render, and get their value render to write when every
/// value they need is resolved.
pub fn compute_plan_with(
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    inputs: &PlanInputs,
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
        // What inspect sees: the values that are resolved, placeholders elsewhere. The value
        // render, which `apply` writes, needs every one (M4 spec §2.3).
        let with_values = (!agent.materialized.is_empty()).then(|| agent.spec_with(&inputs.values));
        let resolved = with_values.is_some()
            && agent
                .materialized
                .iter()
                .all(|n| inputs.values.contains_key(n));

        for host in placements(agent) {
            let key = host.map(|h| h.key.as_str());
            let ctx = match context(hosts, agent, key) {
                Ok(ctx) => ctx,
                Err(error) => {
                    agent_diags.push(failed(error, name, key));
                    blocked = true;
                    continue;
                }
            };
            let spec = placed(&agent.spec, key, &ctx.home);
            let valued = match &with_values {
                Some(with) => placed(with, key, &ctx.home),
                None => Cow::Borrowed(spec.as_ref()),
            };
            match agent.provider.inspect(&valued, &ctx) {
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
                    Ok(r) => match channel_marks(agent.provider.name(), &spec, &r) {
                        Some(d) => {
                            agent_diags.push(failed(Error::from(*d), name, key));
                            blocked = true;
                            continue;
                        }
                        None => r,
                    },
                    Err(error) => {
                        agent_diags.push(failed(error, name, key));
                        blocked = true;
                        continue;
                    }
                },
            };
            let values = if resolved {
                match value_render(agent.provider.as_ref(), &valued, &ctx.host(), &rendered) {
                    Ok(values) => values,
                    Err(error) => {
                        agent_diags.push(failed(error, name, key));
                        blocked = true;
                        continue;
                    }
                }
            } else {
                HashMap::new()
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
            placements_list.push(Placement {
                host,
                rendered,
                values,
            });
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
            let ctx = match context(hosts, agent, key) {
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
                // The materialized variables it holds, and those of them that aren't set.
                let vars: Vec<String> = agent
                    .materialized
                    .iter()
                    .filter(|n| resource.content.contains(Secret::placeholder(n).expose()))
                    .cloned()
                    .collect();
                let unset: Vec<String> = vars
                    .iter()
                    .filter(|n| !inputs.values.contains_key(*n))
                    .cloned()
                    .collect();
                let bot = resource.channel.as_ref().and_then(|c| {
                    agent
                        .spec
                        .channels
                        .iter()
                        .find(|spec| spec.name() == c)
                        .map(|spec| spec.bot().to_string())
                });
                // The record of a resource that holds `hash`, as this render describes it.
                let refreshed = |hash: String| StaleHash {
                    agent: name.clone(),
                    id: id.clone(),
                    hash,
                    channel: resource.channel.clone(),
                    bot: bot.clone(),
                    vars: vars.clone(),
                };
                let mut not_checked = Vec::new();
                let (action, outside) = match (recorded, actual) {
                    // Without one of its values, only the placeholder render's hash is known.
                    (Some(recorded), Some(_)) if !unset.is_empty() => {
                        if hash_content(&resource.content) == recorded.hash {
                            let stale = refreshed(recorded.hash.clone());
                            if !stale.is_recorded(recorded) {
                                stale_hashes.push(stale);
                            }
                            continue;
                        }
                        not_checked = unset;
                        (ResourceAction::Update, Some(Outside::Unchecked))
                    }
                    (Some(recorded), Some(actual)) => {
                        // A resource holding values compares masked back to its placeholders
                        // (M4 spec §6.3).
                        let seen: Cow<str> = if vars.is_empty() {
                            Cow::Borrowed(&actual)
                        } else {
                            Cow::Owned(mask(&actual, &inputs.values))
                        };
                        if seen == resource.content.as_str() {
                            let stale = refreshed(hash_content(&seen));
                            if !stale.is_recorded(recorded) {
                                stale_hashes.push(stale);
                            }
                            continue;
                        }
                        let outside = if !vars.is_empty()
                            && matches_pattern(&actual, &resource.content, &vars)
                        {
                            Some(Outside::Secret)
                        } else if hash_content(&seen) != recorded.hash {
                            Some(Outside::Changed)
                        } else {
                            None
                        };
                        (ResourceAction::Update, outside)
                    }
                    (Some(_), None) => (ResourceAction::Update, Some(Outside::Deleted)),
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
                        // The provider's fix sees the placeholder render, never a value.
                        let spec = placed(&agent.spec, key, &ctx.home);
                        let fix = match agent.provider.unmanaged_fix(&spec, resource) {
                            Ok(fix) => fix.unwrap_or_else(|| {
                                format!("remove it, or point {name} at an empty workspace")
                            }),
                            Err(error) => {
                                diagnostics.push(failed(error, name, key));
                                blocked = true;
                                continue;
                            }
                        };
                        diagnostics.push(
                            Diagnostic::error(
                                "resource/unmanaged",
                                format!("{label} already exists and isn't managed by Escadre"),
                            )
                            .with_fix(fix)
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
                    unset: not_checked,
                    channel: resource.channel.clone(),
                    content: Some(resource.content.clone()),
                    values: placement
                        .values
                        .get(&resource.id)
                        .filter(|_| !vars.is_empty())
                        .cloned(),
                    bot,
                    vars,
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
            next_listens: agent
                .spec
                .channels
                .iter()
                .map(|c| c.name().to_string())
                .collect(),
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

/// The context of `agent` on `key`. Locally, the names it materializes are Escadre's own inputs,
/// not this machine's settings, so `env_present` leaves them out (M4 spec §4.5).
fn context<'h>(
    hosts: &'h dyn Hosts,
    agent: &ResolvedAgent,
    key: Option<&str>,
) -> escadre_provider::Result<ProviderContext<'h>> {
    let mut ctx = hosts.context(key, &agent.provider.env(), &agent.provider.env_presence())?;
    if key.is_none() {
        ctx.env_present
            .retain(|name| !agent.materialized.contains(name));
    }
    Ok(ctx)
}

/// `spec` on `key`: as resolved on this machine, `on_host` on a remote host whose home is `home`.
fn placed<'s>(spec: &'s AgentSpec, key: Option<&str>, home: &str) -> Cow<'s, AgentSpec> {
    match key {
        None => Cow::Borrowed(spec),
        Some(_) => Cow::Owned(on_host(spec, home)),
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
        channel: recorded.channel.clone(),
        bot: recorded.bot.clone(),
        vars: recorded.vars.clone(),
        ..ResourceChange::default()
    }
}

/// What `apply` writes, by provider id: `spec` rendered with its values, which must give the
/// resources of the placeholder render `rendered`.
fn value_render(
    provider: &dyn Provider,
    spec: &AgentSpec,
    host: &HostInfo,
    rendered: &[Resource],
) -> escadre_provider::Result<HashMap<String, String>> {
    let with = provider.render(spec, host)?;
    let same_ids =
        with.len() == rendered.len() && with.iter().zip(rendered).all(|(a, b)| a.id == b.id);
    if !same_ids {
        return Err(Error::Message(format!(
            "{} renders different resources once secret values are set",
            provider.name()
        )));
    }
    Ok(with.into_iter().map(|r| (r.id, r.content)).collect())
}

/// Whether `actual` is `desired` with its placeholders (for `vars`) replaced by values: the
/// literal pieces around them unchanged, each value a non-empty run of value characters
/// (M4 spec §6.3), as one anchored match.
fn matches_pattern(actual: &str, desired: &str, vars: &[String]) -> bool {
    let placeholders: Vec<Secret> = vars.iter().map(|n| Secret::placeholder(n)).collect();
    let mut pieces: Vec<&str> = Vec::new();
    let mut rest = desired;
    loop {
        let next = placeholders
            .iter()
            .filter_map(|p| rest.find(p.expose()).map(|at| (at, p.expose().len())))
            .min();
        let Some((at, len)) = next else {
            pieces.push(rest);
            break;
        };
        pieces.push(&rest[..at]);
        rest = &rest[at + len..];
    }
    matches_pieces(actual.as_bytes(), &pieces)
}

/// `pieces` with a value between each two, as one anchored match. Tracks every offset where the
/// next value may start instead of backtracking: a value never crosses a byte that isn't a value
/// character, so each offset is tried once per piece, and the work is bounded by the text's
/// length times the number of pieces.
fn matches_pieces(actual: &[u8], pieces: &[&str]) -> bool {
    let Some((first, rest)) = pieces.split_first() else {
        return actual.is_empty();
    };
    if !actual.starts_with(first.as_bytes()) {
        return false;
    }
    // Ascending, without repeats.
    let mut starts = vec![first.len()];
    for piece in rest {
        let mut next = Vec::new();
        // Offsets below `tried` already ended a value that an earlier start began.
        let mut tried = 0;
        for &start in &starts {
            let mut end = start.max(tried);
            // Value characters are ASCII, so every `end` falls between two characters.
            while end < actual.len() && value_char(char::from(actual[end])) {
                end += 1;
                if actual[end..].starts_with(piece.as_bytes()) {
                    next.push(end + piece.len());
                }
            }
            tried = end;
        }
        if next.is_empty() {
            return false;
        }
        starts = next;
    }
    starts.last() == Some(&actual.len())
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
        next_listens: Vec::new(),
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

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::matches_pattern;

    #[test]
    fn matches_adjacent_placeholders_in_time_linear_in_the_text() {
        let vars: Vec<String> = ["A", "B", "C"].map(String::from).to_vec();
        let run = "x".repeat(4096);
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            let found = [
                matches_pattern(&run, "${A}${B}${C}", &vars),
                matches_pattern(&format!("{run} "), "${A}${B}${C}", &vars),
                matches_pattern(&format!("{run}:{run}"), "${A}:${B}${C}", &vars),
                matches_pattern(&format!("{run}:{run}"), "${A}${B}:${C}${A}", &vars),
                matches_pattern("xxx", "${A}${B}${C}", &vars),
                matches_pattern("xx", "${A}${B}${C}", &vars),
                matches_pattern("x=y", "${A}=${B}", &vars),
                matches_pattern("x==", "${A}=${B}", &vars),
                matches_pattern("x=", "${A}=${B}", &vars),
            ];
            sender.send(found).unwrap();
        });
        // A generous bound: backtracking takes minutes on this text.
        let found = receiver
            .recv_timeout(Duration::from_secs(30))
            .expect("matched within 30 seconds");
        assert_eq!(
            found,
            [true, false, true, true, true, false, true, true, false]
        );
    }
}
