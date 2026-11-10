use std::path::Path;
use std::sync::Arc;

use escadre_provider::{Diagnostic, Error, Provider, ProviderContext, Resource, Result};
use indexmap::IndexMap;

use crate::hosts::{Hosts, provider_id};
use crate::plan::{AgentAction, AgentChange, Plan, ResourceAction, ResourceChange, unavailable};
use crate::resolve::ProviderResolver;
use crate::state::{AgentState, ResourceState, State, hash_content, write_state};

/// Runs `plan` in order (M1 spec §9). For a create or update: record the agent in state and save,
/// write, then remove deleted resources and save again. For a destroy: remove, drop the agent, save.
/// Each resource is reached on its own host. Calls `on_change` after each completed change.
/// Returns the final state; on failure, the state on disk reflects every completed step. A failure
/// on a host keeps its diagnostic (`ssh/...`, with the host); any other is `apply/failed`. Both
/// carry the agent.
pub fn apply_plan(
    plan: &Plan,
    state: &State,
    state_dir: &Path,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    on_change: &mut dyn FnMut(&AgentChange),
) -> Result<State> {
    let mut state = state.clone();
    if !plan.stale_hashes.is_empty() {
        for stale in &plan.stale_hashes {
            if let Some(recorded) = state
                .agents
                .get_mut(&stale.agent)
                .and_then(|a| a.resources.get_mut(&stale.id))
            {
                recorded.hash = stale.hash.clone();
            }
        }
        write_state(state_dir, &state)?;
    }
    for change in &plan.changes {
        apply_change(change, &mut state, state_dir, providers, hosts).map_err(|error| {
            let d = match error {
                Error::Diagnostic(d) if d.host.is_some() => *d,
                error => Diagnostic::error("apply/failed", error.to_string()),
            };
            Error::from(d.with_agent(&change.agent))
        })?;
        on_change(change);
    }
    Ok(state)
}

/// The context of the host `resource` lives on, and its id as the provider knows it.
fn reach<'h, 'r>(
    resource: &'r ResourceChange,
    provider: &dyn Provider,
    hosts: &'h dyn Hosts,
) -> Result<(ProviderContext<'h>, &'r str)> {
    let host = resource.host.as_deref();
    let ctx = hosts.context(host, provider.env())?;
    Ok((ctx, provider_id(host, &resource.id)))
}

fn apply_change(
    change: &AgentChange,
    state: &mut State,
    state_dir: &Path,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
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
            let (ctx, id) = reach(resource, provider.as_ref(), hosts)?;
            provider.remove(id, &ctx)?;
        }
        if state
            .agents
            .get(&change.agent)
            .is_some_and(|a| a.provider == change.provider)
        {
            state.agents.shift_remove(&change.agent);
        }
        return write_state(state_dir, state);
    }

    // 1. Record first, so an interrupted write shows up as a change, never as an unmanaged file.
    let mut resources = match state.agents.get(&change.agent) {
        Some(previous) if change.action == AgentAction::Update => previous.resources.clone(),
        _ => IndexMap::new(),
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
        let reached = resource.host.as_deref().and_then(|key| hosts.host(key));
        resources.insert(
            resource.id.clone(),
            ResourceState {
                label: resource.label.clone(),
                host: resource.host.clone(),
                user: reached.and_then(|h| h.user.clone()),
                port: reached.and_then(|h| h.port),
                hash: hash_content(resource.content.as_deref().unwrap_or_default()),
            },
        );
    }
    // An id another agent recorded is taken over in the same save, so no two agents record it.
    for (agent, entry) in state.agents.iter_mut() {
        if agent != &change.agent {
            entry
                .resources
                .retain(|id, _| !written.iter().any(|r| &r.id == id) && !replaced(id));
        }
    }
    let rights = change.next_rights.clone().unwrap_or_default();
    state.agents.insert(
        change.agent.clone(),
        AgentState {
            provider: change.provider.clone(),
            target: change.target.clone(),
            rights,
            resources,
        },
    );
    write_state(state_dir, state)?;

    // 2. Write.
    for resource in &written {
        let (ctx, id) = reach(resource, provider.as_ref(), hosts)?;
        let content = resource.content.clone().unwrap_or_default();
        let resource = Resource {
            id: id.to_string(),
            label: resource.label.clone(),
            content,
        };
        provider.write(&resource, &ctx)?;
    }

    // 3. Remove, then forget.
    let mut any_removed = false;
    for resource in removed() {
        let (ctx, id) = reach(resource, provider.as_ref(), hosts)?;
        provider.remove(id, &ctx)?;
        any_removed = true;
    }
    if any_removed {
        if let Some(agent) = state.agents.get_mut(&change.agent) {
            for resource in removed() {
                agent.resources.shift_remove(&resource.id);
            }
        }
        write_state(state_dir, state)?;
    }
    Ok(())
}
