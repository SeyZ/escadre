//! `plan --offline` (M9 spec §6.2): `escadre.yaml` against the recorded state only. It reaches no
//! host or account, reads no value and never calls a provider's `inspect`, `render` or `read`:
//! each agent is compared with its record, and the digests of its config inputs (§7.8) stand in
//! for the files a provider would write.

use std::collections::HashSet;

use escadre_provider::{Diagnostic, Error, ProviderContext, Result};
use indexmap::IndexMap;

use crate::handover::{Holder, Known, Wanted, handover_diagnostic, holders, known};
use crate::hosts::Hosts;
use crate::inputs::{INPUT_KEYS, inputs};
use crate::load::LoadedConfig;
use crate::plan::{
    AgentAction, AgentChange, Desired, Placement, Plan, PlanMode, PlanOutput, agent_placements,
    destroy, diff_ownership, diff_rights, failed, listens_lines, locate_diagnostics, same_members,
    stop_both_sides, switch_in_progress, switch_model,
};
use crate::resolve::{ProviderResolver, ResolvedAgent, by_location};
use crate::state::{Record, RightsState, State};

/// M1 to M4's plan wherever it needs no host, in the online engine's order: creates and updates,
/// M3's switches (a `retiring` record resumed as M8 says), the destroys of agents the config
/// drops, then handovers and `listens` lines. An agent is updated when the config changes its
/// record's target (not an API agent's, as online), rights, `listens`, owner, audience or one of
/// its inputs (a key the record lacks counts), or when the record has no inputs to compare with.
/// Handovers are found from each holder's agent, provider, target, host and channel name, never
/// its files, and go ahead on both sides or neither. No change has resources, a restart warning
/// or a hint.
pub(crate) fn offline_plan(
    agents: &[ResolvedAgent],
    state: &State,
    providers: &dyn ProviderResolver,
    config: Option<&LoadedConfig>,
) -> PlanOutput {
    let mut diagnostics = Vec::new();
    let mut changes = Vec::new();
    let mut after_create = Vec::new();
    let mut blocked: HashSet<String> = HashSet::new();
    let (held, mut channel_diagnostics) = holders(state);
    let mut wanted: Vec<Wanted> = Vec::new();
    // Nothing is rendered, so a destroy keeps nothing: its resources are dropped anyway.
    let nothing = Desired::new(&Nowhere);
    let no_rights = RightsState::default();

    for agent in agents {
        let name = &agent.spec.name;
        let provider = agent.spec.provider.as_str();
        let target = agent.target.as_ref().map(|t| t.name.clone());
        let previous = state.agents.get(name);
        if let Some(d) = previous.and_then(|p| switch_in_progress(name, p, provider)) {
            diagnostics.push(d);
            blocked.insert(name.clone());
            continue;
        }
        if let Some(d) = previous.and_then(|p| switch_model(&agent.spec, &p.provider, providers)) {
            channel_diagnostics.push(d);
        }
        let records: Vec<Record> = previous.map(|p| p.records().collect()).unwrap_or_default();
        let same_provider = records.iter().find(|r| r.provider == provider).copied();
        let old = records.iter().find(|r| r.provider != provider).copied();
        let swapped = same_provider.is_some() && previous.is_some_and(|p| p.provider != provider);
        if let (Some(old), Some(previous)) = (old, previous) {
            match destroy(name, previous, old, true, &nothing, None, providers) {
                Ok(change) => after_create.push(without_resources(change)),
                Err(d) => {
                    diagnostics.push(*d);
                    blocked.insert(name.clone());
                    continue;
                }
            }
        }
        for placement in agent_placements(agent, providers) {
            let host = match placement {
                Placement::Host(key) => Some(key),
                Placement::Local | Placement::Account(_) => None,
            };
            for channel in &agent.spec.channels {
                wanted.push(Wanted {
                    holder: Holder {
                        agent: name.clone(),
                        provider: provider.to_string(),
                        target: target.clone(),
                        host: host.clone(),
                        channel: channel.name().to_string(),
                        files: Vec::new(),
                    },
                    bot: channel.bot().to_string(),
                });
            }
        }
        let action = match same_provider {
            Some(_) => AgentAction::Update,
            None => AgentAction::Create,
        };
        let next_rights = RightsState::from_rights(&agent.spec.rights);
        let rights = diff_rights(previous.map_or(&no_rights, |p| &p.rights), &next_rights);
        // Targets naming one key variable are one account, as online.
        let api = providers.api_service(provider).is_some();
        let moved = !api && previous.is_some_and(|p| p.target != target);
        let listens: Vec<String> = agent
            .spec
            .channels
            .iter()
            .map(|c| c.name().to_string())
            .collect();
        let relistened = previous.is_some_and(|p| !same_members(&p.listens, &listens));
        let ownership = previous
            .map(|p| diff_ownership(p, agent.owner.as_deref(), agent.audience))
            .unwrap_or_default();
        // Only an update has a record whose inputs it can compare with.
        let (differing, recorded) = match (action, previous) {
            (AgentAction::Update, Some(p)) => compare(
                &p.inputs,
                config.map(|config| inputs(agent, config, providers)),
            ),
            _ => (Vec::new(), true),
        };
        if action == AgentAction::Update
            && rights.is_empty()
            && !moved
            && !swapped
            && !relistened
            && ownership.is_empty()
            && differing.is_empty()
            && recorded
        {
            continue;
        }
        changes.push(AgentChange {
            agent: name.clone(),
            provider: provider.to_string(),
            target,
            owner: agent.owner.clone(),
            audience: agent.audience,
            action,
            ownership,
            inputs: differing,
            inputs_recorded: recorded,
            rights,
            next_rights: Some(next_rights),
            next_listens: listens,
            ..AgentChange::default()
        });
    }

    changes.append(&mut after_create);
    for (name, previous) in &state.agents {
        if agents.iter().any(|a| &a.spec.name == name) {
            continue;
        }
        // A pending switch's old record goes first, as online.
        for record in previous.records().rev() {
            match destroy(name, previous, record, false, &nothing, None, providers) {
                Ok(change) => changes.push(without_resources(change)),
                Err(d) => {
                    diagnostics.push(*d);
                    blocked.insert(name.clone());
                }
            }
        }
    }

    let mut stopped: HashSet<String> = HashSet::new();
    let mut handovers: Vec<(Wanted, Known)> = Vec::new();
    let mut warnings: Vec<(String, Diagnostic)> = Vec::new();
    for wanted in wanted {
        // The recorded holder when it sits elsewhere, else the tombstone (DECISIONS 54). Only a
        // render knows a holder's files, so they aren't compared.
        let Some(found) = known(&wanted.bot, &held, state).into_iter().find(|k| {
            let place = Holder {
                files: Vec::new(),
                ..k.holder.clone()
            };
            place != wanted.holder
        }) else {
            continue;
        };
        let channel = &wanted.holder.channel;
        match handover_diagnostic(channel, &wanted.bot, &found, providers, false) {
            Ok(d) => warnings.push((wanted.holder.agent.clone(), d)),
            Err(error) => {
                diagnostics.push(failed(error, &found.holder.agent, None));
                stopped.insert(found.holder.agent.clone());
            }
        }
        handovers.push((wanted, found));
    }
    for change in changes.iter_mut().filter(|c| c.next_rights.is_some()) {
        change.listens = listens_lines(change, state, &handovers);
    }
    stop_both_sides(&handovers, agents, &blocked, &held, state, &mut stopped);
    changes.retain(|c| !stopped.contains(&c.agent));
    channel_diagnostics.extend(
        warnings
            .into_iter()
            .filter(|(agent, _)| !stopped.contains(agent))
            .map(|(_, d)| d),
    );
    locate_diagnostics(&mut channel_diagnostics, config);
    let mut blocked: Vec<String> = blocked.into_iter().chain(stopped).collect();
    blocked.sort();
    blocked.dedup();
    PlanOutput {
        plan: Plan {
            changes,
            mode: PlanMode::Offline,
            ..Plan::default()
        },
        channel_diagnostics: by_location(channel_diagnostics),
        diagnostics,
        blocked,
    }
}

/// The keys of `INPUT_KEYS` whose digest in `recorded` isn't `current`'s, in that order (a key
/// the record lacks counts; one it holds beyond them is ignored), and whether there was anything
/// to compare: a record with inputs, and the config's (`current`).
fn compare(
    recorded: &IndexMap<String, String>,
    current: Option<IndexMap<String, String>>,
) -> (Vec<String>, bool) {
    let Some(current) = current.filter(|_| !recorded.is_empty()) else {
        return (Vec::new(), false);
    };
    let differing = INPUT_KEYS
        .iter()
        .filter(|key| {
            recorded
                .get(**key)
                .is_none_or(|digest| current.get(**key) != Some(digest))
        })
        .map(|key| key.to_string())
        .collect();
    (differing, true)
}

/// A destroy as offline shows it: the files its record lists aren't read, so it lists none.
fn without_resources(change: AgentChange) -> AgentChange {
    AgentChange {
        resources: Vec::new(),
        ..change
    }
}

/// What offline reaches: nothing.
struct Nowhere;

impl Hosts for Nowhere {
    fn context(
        &self,
        host: Option<&str>,
        _env_keys: &[String],
        _presence_keys: &[String],
    ) -> Result<ProviderContext<'_>> {
        Err(Error::Message(format!(
            "plan --offline doesn't reach {}",
            host.unwrap_or("this machine")
        )))
    }
}
