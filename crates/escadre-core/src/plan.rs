use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::path::Path;

use escadre_provider::{AgentSpec, Diagnostic, Error, Resource, Rights};
use serde::Serialize;

use crate::hosts::{Hosts, dedupe_unreachable, display_label, located_id};
use crate::paths::resolve_path;
use crate::resolve::{ProviderResolver, ResolvedAgent};
use crate::rights::format_right;
use crate::state::{AgentState, ResourceState, RightsState, State, hash_content};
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
    key: Option<&'a str>,
    rendered: Vec<Resource>,
}

/// Diffs the configured agents against state and what providers read back (M1 spec §8), on every
/// placement: one agent on one host (M2 spec §5). Destroying everything is `compute_plan(&[], ..)`.
pub fn compute_plan(
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
) -> PlanOutput {
    let mut changes = Vec::new();
    let mut after_create = Vec::new();
    let mut stale_hashes = Vec::new();
    // No delete or destroy removes an id a configured agent renders, so a file another agent takes
    // over (after a rename, or a workspace handed on) is never removed once it's written.
    let mut desired: HashSet<String> = HashSet::new();
    // What each agent renders (located ids), keyed by (name, provider) so `released` knows what a
    // kept agent (same name and provider) still writes.
    let mut rendered_by: HashMap<(&str, &str), Vec<String>> = HashMap::new();
    // Diagnostics buffered per agent, so M1 order is kept (agent A's inspect, then A's resources, then B's).
    let mut agent_diagnostics: HashMap<&str, Vec<Diagnostic>> = HashMap::new();
    // The rendered resources for each agent and placement, so the main loop doesn't render again.
    let mut placements_map: HashMap<&str, Vec<Placement>> = HashMap::new();

    // One pass: inspect and render each placement, build `desired` and `rendered_by`, buffer diagnostics.
    for agent in agents {
        let name = agent.spec.name.as_str();
        let provider = agent.spec.provider.as_str();
        let mut agent_diags = Vec::new();
        let mut placements_list = Vec::new();
        let mut agent_renders = Vec::new();
        let mut blocked = false;

        for host in placements(agent) {
            let key = host.map(|h| h.key.as_str());
            let failed = |error: Error| {
                let mut d = error.into_diagnostic("provider/failed").with_agent(name);
                if let (Some(key), None) = (key, &d.host) {
                    d.host = Some(key.to_string());
                }
                d
            };
            let ctx = match hosts.context(key, agent.provider.env()) {
                Ok(ctx) => ctx,
                Err(error) => {
                    agent_diags.push(failed(error));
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
                Err(error) => agent_diags.push(failed(error)),
            }
            let rendered: Vec<Resource> = match key {
                None => agent.resources.clone(),
                Some(_) => match agent.provider.render(&spec) {
                    Ok(r) => r,
                    Err(error) => {
                        agent_diags.push(failed(error));
                        blocked = true;
                        continue;
                    }
                },
            };
            for resource in &rendered {
                let id = located_id(key, &resource.id);
                desired.insert(id.clone());
                agent_renders.push(id);
            }
            placements_list.push(Placement { key, rendered });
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
    // Who renders each remote id: ids depend on each host's home, so duplicates show up only here.
    let mut owners: HashMap<String, String> = HashMap::new();
    let mut diagnostics = Vec::new();

    for agent in agents {
        let name = &agent.spec.name;
        if let Some(diags) = agent_diagnostics.remove(name.as_str()) {
            diagnostics.extend(diags);
        }
        let target = agent.target.as_ref().map(|t| t.name.clone());
        let previous = state.agents.get(name);
        let same_provider = previous.filter(|p| p.provider == agent.spec.provider);
        let next_rights = RightsState::from_rights(&agent.spec.rights);
        let mut resources = Vec::new();
        let mut blocked = false;

        let Some(placements_list) = placements_map.get(name.as_str()) else {
            continue;
        };

        for placement in placements_list {
            let key = placement.key;
            let failed = |error: Error| {
                let mut d = error.into_diagnostic("provider/failed").with_agent(name);
                if let (Some(key), None) = (key, &d.host) {
                    d.host = Some(key.to_string());
                }
                d
            };
            let ctx = match hosts.context(key, agent.provider.env()) {
                Ok(ctx) => ctx,
                Err(error) => {
                    diagnostics.push(failed(error));
                    blocked = true;
                    continue;
                }
            };

            for resource in &placement.rendered {
                let id = located_id(key, &resource.id);
                let label = display_label(key, &resource.label);
                let actual = match agent.provider.read(&resource.id, &ctx) {
                    Ok(actual) => actual,
                    Err(error) => {
                        diagnostics.push(failed(error));
                        blocked = true;
                        continue;
                    }
                };
                let recorded = same_provider.and_then(|p| p.resources.get(&id));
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
                    (None, Some(_)) if released.contains(id.as_str()) => {
                        (ResourceAction::Create, None)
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
                // Check for duplicates on remote hosts after validation passes.
                if key.is_some() {
                    match owners.get(&id) {
                        Some(owner) if owner != name => {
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
                        Some(_) => {}
                        None => {
                            owners.insert(id.clone(), name.clone());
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
        if let Some(previous) = same_provider {
            for (id, recorded) in &previous.resources {
                if !desired.contains(id) {
                    resources.push(deleted(id, recorded));
                }
            }
        }
        if blocked {
            continue;
        }

        // Verify that the provider can read every resource marked for deletion.
        for resource in &resources {
            if resource.action != ResourceAction::Delete {
                continue;
            }
            let key = resource.host.as_deref();
            let failed = |error: Error| {
                let mut d = error.into_diagnostic("provider/failed").with_agent(name);
                if let (Some(key), None) = (key, &d.host) {
                    d.host = Some(key.to_string());
                }
                d
            };
            let ctx = match hosts.context(key, agent.provider.env()) {
                Ok(ctx) => ctx,
                Err(error) => {
                    diagnostics.push(failed(error));
                    blocked = true;
                    break;
                }
            };
            if let Err(error) = agent.provider.read(bare_id(&resource.id, key), &ctx) {
                diagnostics.push(failed(error));
                blocked = true;
                break;
            }
        }
        if blocked {
            continue;
        }

        let (action, rights) = match (previous, same_provider) {
            (None, _) => (
                AgentAction::Create,
                diff_rights(&RightsState::default(), &next_rights),
            ),
            (Some(previous), None) => {
                match destroy(name, previous, true, &desired, providers, hosts) {
                    Ok(change) => after_create.push(change),
                    Err(d) => {
                        diagnostics.push(*d);
                        continue;
                    }
                }
                (
                    AgentAction::Create,
                    diff_rights(&previous.rights, &next_rights),
                )
            }
            (Some(_), Some(previous)) => (
                AgentAction::Update,
                diff_rights(&previous.rights, &next_rights),
            ),
        };
        let moved = previous.is_some_and(|p| p.target != target);
        if action == AgentAction::Update && resources.is_empty() && rights.is_empty() && !moved {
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
        });
    }

    changes.append(&mut after_create);
    for (name, previous) in &state.agents {
        if agents.iter().any(|a| &a.spec.name == name) {
            continue;
        }
        match destroy(name, previous, false, &desired, providers, hosts) {
            Ok(change) => changes.push(change),
            Err(d) => diagnostics.push(*d),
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

/// Extracts the bare resource id, stripping the `ssh://<key>/` prefix for remote resources.
fn bare_id<'a>(located_id: &'a str, host_key: Option<&str>) -> &'a str {
    match host_key {
        None => located_id,
        Some(key) => located_id
            .strip_prefix(&format!("ssh://{key}/"))
            .unwrap_or(located_id),
    }
}

/// Deletes every resource `previous` recorded except `keep`, through its provider, which must still be available.
fn destroy(
    name: &str,
    previous: &AgentState,
    after_create: bool,
    keep: &HashSet<String>,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
) -> Result<AgentChange, Box<Diagnostic>> {
    let provider = match providers.resolve(&previous.provider) {
        Ok(Some(p)) => p,
        Ok(None) => return Err(Box::new(unavailable(name, &previous.provider))),
        Err(error) => {
            return Err(Box::new(
                error.into_diagnostic("provider/failed").with_agent(name),
            ));
        }
    };

    let resources: Vec<ResourceChange> = previous
        .resources
        .iter()
        .filter(|(id, _)| !keep.contains(id.as_str()))
        .map(|(id, r)| deleted(id, r))
        .collect();

    // Verify that the provider can read every resource marked for deletion.
    for resource in &resources {
        let key = resource.host.as_deref();
        let failed = |error: Error| {
            let mut d = error.into_diagnostic("provider/failed").with_agent(name);
            if let (Some(key), None) = (key, &d.host) {
                d.host = Some(key.to_string());
            }
            d
        };
        let ctx = match hosts.context(key, provider.env()) {
            Ok(ctx) => ctx,
            Err(error) => return Err(Box::new(failed(error))),
        };
        if let Err(error) = provider.read(bare_id(&resource.id, key), &ctx) {
            return Err(Box::new(failed(error)));
        }
    }

    Ok(AgentChange {
        agent: name.to_string(),
        provider: previous.provider.clone(),
        target: previous.target.clone(),
        action: AgentAction::Destroy,
        after_create,
        rights: Vec::new(),
        resources,
        next_rights: None,
    })
}

/// Ids the plan takes from the state entry that recorded them: every id of an entry it destroys (an
/// agent no longer configured, or the previous provider of a switch), and the ids a kept entry's
/// agent no longer renders. An agent that renders one of them creates it, rather than finding it
/// unmanaged.
fn released<'a>(
    rendered_by: &HashMap<(&str, &str), Vec<String>>,
    state: &'a State,
) -> HashSet<&'a str> {
    let mut ids = HashSet::new();
    for (name, previous) in &state.agents {
        let key = (name.as_str(), previous.provider.as_str());
        let still_renders = rendered_by.get(&key);
        let renders =
            |id: &str| still_renders.is_some_and(|located| located.iter().any(|loc| loc == id));
        ids.extend(
            previous
                .resources
                .keys()
                .map(String::as_str)
                .filter(|id| !renders(id)),
        );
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
