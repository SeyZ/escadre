use std::path::Path;
use std::sync::Arc;

use escadre_provider::{Diagnostic, Error, Provider, ProviderContext, Resource, Result};
use indexmap::IndexMap;

use crate::plan::{AgentAction, AgentChange, Plan, ResourceAction, unavailable};
use crate::resolve::ProviderResolver;
use crate::state::{AgentState, ResourceState, State, hash_content, write_state};

/// Records the plan's stale hashes, then runs its changes in order. For a create or update: record
/// the agent in state and save, write, then remove deleted resources and save again. For a destroy:
/// remove, drop the agent, save. Calls `on_change` after each completed change. Returns the final
/// state; on failure, the state on disk reflects every completed step, and a failed change is an
/// `apply/failed` diagnostic with the agent.
pub fn apply_plan(
    plan: &Plan,
    state: &State,
    state_dir: &Path,
    providers: &dyn ProviderResolver,
    ctx: &ProviderContext,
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
        apply_change(change, &mut state, state_dir, providers, ctx).map_err(|error| {
            Error::from(
                Diagnostic::error("apply/failed", error.to_string()).with_agent(&change.agent),
            )
        })?;
        on_change(change);
    }
    Ok(state)
}

fn apply_change(
    change: &AgentChange,
    state: &mut State,
    state_dir: &Path,
    providers: &dyn ProviderResolver,
    ctx: &ProviderContext,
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
            provider.remove(&resource.id, ctx)?;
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
    let written: Vec<Resource> = change
        .resources
        .iter()
        .filter_map(|r| {
            let content = r.content.clone()?;
            Some(Resource {
                id: r.id.clone(),
                label: r.label.clone(),
                content,
            })
        })
        .collect();
    for resource in &written {
        resources.insert(
            resource.id.clone(),
            ResourceState {
                label: resource.label.clone(),
                host: None,
                hash: hash_content(&resource.content),
            },
        );
    }
    // An id another agent recorded is taken over in the same save, so no two agents record it.
    for (agent, entry) in state.agents.iter_mut() {
        if agent != &change.agent {
            entry
                .resources
                .retain(|id, _| !written.iter().any(|r| &r.id == id));
        }
    }
    let rights = change.next_rights.clone().unwrap_or_default();
    state.agents.insert(
        change.agent.clone(),
        AgentState {
            provider: change.provider.clone(),
            target: None,
            rights,
            resources,
        },
    );
    write_state(state_dir, state)?;

    // 2. Write.
    for resource in &written {
        provider.write(resource, ctx)?;
    }

    // 3. Remove, then forget.
    let removed_ids: Vec<String> = removed().map(|r| r.id.clone()).collect();
    for id in &removed_ids {
        provider.remove(id, ctx)?;
    }
    if !removed_ids.is_empty() {
        if let Some(agent) = state.agents.get_mut(&change.agent) {
            for id in &removed_ids {
                agent.resources.shift_remove(id);
            }
        }
        write_state(state_dir, state)?;
    }
    Ok(())
}
