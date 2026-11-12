use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;

use escadre_provider::{Diagnostic, Error, Provider, ProviderContext, Resource, Result};
use indexmap::IndexMap;

use crate::hosts::{Hosts, Place, display_label, provider_id, reached_place};
use crate::plan::{AgentAction, AgentChange, Plan, ResourceAction, ResourceChange, unavailable};
use crate::resolve::ProviderResolver;
use crate::state::{AgentState, ResourceState, RetiringState, State, hash_content, write_state};

/// Runs `plan` in order (M1 spec §9). For a create or update: record the agent in state (a switch
/// moves the old record under `retiring`) and save, write, then remove deleted resources and save
/// again. For a destroy: remove, drop the record (the agent, or its `retiring` one), save.
/// Each resource is reached on its own host. Calls `on_change` after each completed change.
/// Returns the final state; on failure, the state on disk reflects every completed step. A failure
/// on a host keeps its diagnostic (`ssh/...`, with the host); any other is `apply/failed`. Both
/// carry the agent. No remove ever undoes a write of the same apply, whatever the records say.
/// A plan that would write a resource without the values it holds is refused before anything is
/// saved or written.
pub fn apply_plan(
    plan: &Plan,
    state: &State,
    state_dir: &Path,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    on_change: &mut dyn FnMut(&AgentChange),
) -> Result<State> {
    refuse_missing_values(plan)?;
    let mut state = state.clone();
    for stale in &plan.stale_hashes {
        let Some(agent) = state.agents.get_mut(&stale.agent) else {
            continue;
        };
        // In the retiring record when you switch back halfway; the swap then keeps the new hash.
        for recorded in agent
            .all_resources_mut()
            .filter_map(|r| r.get_mut(&stale.id))
        {
            recorded.hash = stale.hash.clone();
            recorded.channel = stale.channel.clone();
            recorded.bot = stale.bot.clone();
            recorded.vars = stale.vars.clone();
        }
    }
    if refresh_connections(&mut state, hosts) || !plan.stale_hashes.is_empty() {
        write_state(state_dir, &state)?;
    }
    let mut wrote = HashSet::new();
    for change in &plan.changes {
        apply_change(change, &mut state, state_dir, providers, hosts, &mut wrote).map_err(
            |error| {
                let d = match error {
                    Error::Diagnostic(d) if d.host.is_some() => *d,
                    error => Diagnostic::error("apply/failed", error.to_string()),
                };
                Error::from(d.with_agent(&change.agent))
            },
        )?;
        on_change(change);
    }
    Ok(state)
}

/// Refuses a plan that would write a resource holding variables without their values (a plan
/// made without them), before anything is saved or written (M4 spec §2.1).
fn refuse_missing_values(plan: &Plan) -> Result<()> {
    for change in &plan.changes {
        let missing = change
            .resources
            .iter()
            .find(|r| r.content.is_some() && !r.vars.is_empty() && r.values.is_none());
        if let Some(resource) = missing {
            let message = format!(
                "can't write {} without the values of {}",
                display_label(resource.host.as_deref(), &resource.label),
                resource.vars.join(", ")
            );
            return Err(Diagnostic::error("apply/failed", message)
                .with_agent(&change.agent)
                .into());
        }
    }
    Ok(())
}

/// Makes each remote record (a pending switch's included) remember how its host is reached now,
/// so a later plan places it on the right machine after a port change its file survived. Returns
/// whether anything changed.
fn refresh_connections(state: &mut State, hosts: &dyn Hosts) -> bool {
    let mut changed = false;
    for record in state
        .agents
        .values_mut()
        .flat_map(AgentState::all_resources_mut)
        .flat_map(|r| r.values_mut())
    {
        let Some(host) = record.host.as_deref().and_then(|key| hosts.host(key)) else {
            continue;
        };
        if record.user != host.user || record.port != host.port {
            record.user = host.user.clone();
            record.port = host.port;
            changed = true;
        }
    }
    changed
}

/// Removes `resource`, unless this apply wrote its file (`wrote` holds the places of every
/// write so far): that remove would undo the write.
fn remove(
    resource: &ResourceChange,
    provider: &dyn Provider,
    hosts: &dyn Hosts,
    wrote: &HashSet<Place>,
) -> Result<()> {
    if wrote.contains(&reached_place(
        hosts,
        resource.host.as_deref(),
        &resource.id,
    )) {
        return Ok(());
    }
    let (ctx, id) = reach(resource, provider, hosts)?;
    provider.remove(id, &ctx)
}

/// What state records for a written resource: the hash of its placeholder render, names only.
fn recorded(resource: &ResourceChange, hosts: &dyn Hosts) -> ResourceState {
    let reached = resource.host.as_deref().and_then(|key| hosts.host(key));
    ResourceState {
        label: resource.label.clone(),
        host: resource.host.clone(),
        user: reached.and_then(|h| h.user.clone()),
        port: reached.and_then(|h| h.port),
        channel: resource.channel.clone(),
        bot: resource.bot.clone(),
        vars: resource.vars.clone(),
        hash: hash_content(resource.content.as_deref().unwrap_or_default()),
    }
}

/// Writes `resource` on its host: its value render when it holds values (`apply_plan` refused a
/// plan without them), else its content.
fn write(resource: &ResourceChange, provider: &dyn Provider, hosts: &dyn Hosts) -> Result<()> {
    let content = resource
        .values
        .as_ref()
        .or(resource.content.as_ref())
        .cloned()
        .unwrap_or_default();
    let (ctx, id) = reach(resource, provider, hosts)?;
    let to_write = Resource {
        id: id.to_string(),
        label: resource.label.clone(),
        content,
        channel: resource.channel.clone(),
    };
    provider.write(&to_write, &ctx)
}

/// The context of the host `resource` lives on, and its id as the provider knows it.
fn reach<'h, 'r>(
    resource: &'r ResourceChange,
    provider: &dyn Provider,
    hosts: &'h dyn Hosts,
) -> Result<(ProviderContext<'h>, &'r str)> {
    let host = resource.host.as_deref();
    let ctx = hosts.context(host, &provider.env(), &provider.env_presence())?;
    Ok((ctx, provider_id(host, &resource.id)))
}

fn apply_change(
    change: &AgentChange,
    state: &mut State,
    state_dir: &Path,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    wrote: &mut HashSet<Place>,
) -> Result<()> {
    let provider: Arc<dyn Provider> = providers
        .resolve(&change.provider)?
        .ok_or_else(|| Error::from(unavailable(&change.agent, &change.provider)))?;
    let removed = || {
        change
            .resources
            .iter()
            .filter(|r| r.action == ResourceAction::Delete)
    };

    if change.action == AgentAction::Destroy {
        for resource in removed() {
            remove(resource, provider.as_ref(), hosts, wrote)?;
        }
        // Drop the record this destroyed: a pending switch's old one, or the agent's own.
        if let Some(agent) = state.agents.get_mut(&change.agent) {
            if agent
                .retiring
                .as_ref()
                .is_some_and(|r| r.provider == change.provider)
            {
                agent.retiring = None;
            } else if agent.provider == change.provider {
                state.agents.shift_remove(&change.agent);
            }
        }
        return write_state(state_dir, state);
    }

    // 1. Record first, so an interrupted write shows up as a change, never as an unmanaged file.
    //    A switch keeps the old record under `retiring` until its destroy has run; switching back
    //    to the retiring provider swaps the two.
    let (mut resources, retiring) = match state.agents.get(&change.agent) {
        None => (IndexMap::new(), None),
        Some(previous) if previous.provider == change.provider => {
            (previous.resources.clone(), previous.retiring.clone())
        }
        Some(previous) => {
            let back = previous
                .retiring
                .as_ref()
                .filter(|r| r.provider == change.provider);
            let old = RetiringState {
                provider: previous.provider.clone(),
                target: previous.target.clone(),
                resources: previous.resources.clone(),
            };
            (
                back.map(|r| r.resources.clone()).unwrap_or_default(),
                Some(old),
            )
        }
    };
    let written: Vec<&ResourceChange> = change
        .resources
        .iter()
        .filter(|r| r.content.is_some())
        .collect();
    // A record under another key for a file written here goes in the same save, never with the file.
    let replaced = |id: &String| change.replaces.contains(id);
    resources.retain(|id, _| !replaced(id));
    for resource in &written {
        resources.insert(resource.id.clone(), recorded(resource, hosts));
    }
    // An id another agent recorded (in either of its records) is taken over in the same save, so
    // no two agents record it.
    for (agent, entry) in state.agents.iter_mut() {
        if agent != &change.agent {
            for recorded in entry.all_resources_mut() {
                recorded.retain(|id, _| !written.iter().any(|r| &r.id == id) && !replaced(id));
            }
        }
    }
    let rights = change.next_rights.clone().unwrap_or_default();
    state.agents.insert(
        change.agent.clone(),
        AgentState {
            provider: change.provider.clone(),
            target: change.target.clone(),
            rights,
            listens: change.next_listens.clone(),
            resources,
            retiring,
        },
    );
    write_state(state_dir, state)?;

    // 2. Write.
    for resource in &written {
        write(resource, provider.as_ref(), hosts)?;
        wrote.insert(reached_place(hosts, resource.host.as_deref(), &resource.id));
    }

    // 3. Remove, then forget (a remove `wrote` skips is forgotten too), except a record this
    //    change just made under the same id: a channel bound to another bot.
    if removed().next().is_some() {
        for resource in removed() {
            remove(resource, provider.as_ref(), hosts, wrote)?;
        }
        if let Some(agent) = state.agents.get_mut(&change.agent) {
            for resource in removed().filter(|r| !written.iter().any(|w| w.id == r.id)) {
                agent.resources.shift_remove(&resource.id);
            }
        }
        write_state(state_dir, state)?;
    }
    Ok(())
}
