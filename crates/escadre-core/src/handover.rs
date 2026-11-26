//! Bots, holders and handovers (M4 spec §6.1): who state says serves each bot, who the config
//! gives it to, and what a plan says about the difference.

use std::collections::HashMap;

use escadre_provider::{Diagnostic, PathSegment, Result};
use serde::Serialize;

use crate::git::shown_agent;
use crate::hosts::provider_id;
use crate::resolve::ProviderResolver;
use crate::state::State;

/// Who serves a bot: an agent's record on one host, its channel and the files its channel
/// resources live in (their ids without the fragment, sorted).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Holder {
    pub agent: String,
    pub provider: String,
    pub target: Option<String>,
    pub host: Option<String>,
    pub channel: String,
    pub files: Vec<String>,
}

/// Where the config gives a bot: the placement of the agent listening to its channel,
/// described like a holder from that placement's render.
pub(crate) struct Wanted {
    pub holder: Holder,
    pub bot: String,
}

/// A bot's holder in state, or its tombstone.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Known {
    pub holder: Holder,
    /// A tombstone: an earlier apply released the bot.
    pub released: bool,
    /// An `imported` record whose agent the config lacks (M9 spec §7.7): never released.
    pub imported: bool,
}

/// What `--json` says about a handover: who held the bot. Names only.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Handover {
    pub agent: String,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub released: bool,
}

impl From<&Known> for Handover {
    fn from(known: &Known) -> Handover {
        Handover {
            agent: known.holder.agent.clone(),
            provider: known.holder.provider.clone(),
            target: known.holder.target.clone(),
            host: known.holder.host.clone(),
            released: known.released,
        }
    }
}

impl Handover {
    /// `support on openclaw`, then ` at <host>` when remote and `, removed earlier` for a tombstone.
    pub fn holder(&self) -> String {
        let mut out = format!("{} on {}", shown_agent(&self.agent), self.provider);
        if let Some(host) = &self.host {
            out.push_str(&format!(" at {host}"));
        }
        if self.released {
            out.push_str(", removed earlier");
        }
        out
    }
}

/// `file:/a/openclaw.json` for `file:/a/openclaw.json#/bindings/...`: the fragment is everything
/// after the last `#`.
pub(crate) fn file_of(id: &str) -> &str {
    id.rsplit_once('#').map_or(id, |(file, _)| file)
}

/// The holder of each bot in state, and `state/channel-held-twice` when two records hold one.
/// `imported` records count too (M9 spec §7.7), after `agents`.
pub(crate) fn holders(state: &State) -> (HashMap<String, Holder>, Vec<Diagnostic>) {
    let mut found: HashMap<String, Holder> = HashMap::new();
    let mut problems = Vec::new();
    let waiting = state
        .imported
        .iter()
        .filter(|(agent, _)| !state.agents.contains_key(*agent));
    for (agent, recorded) in state.agents.iter().chain(waiting) {
        for record in recorded.records() {
            // This record's bots, in state order.
            let mut bots: Vec<(String, Holder)> = Vec::new();
            for (id, resource) in record.resources {
                let (Some(bot), Some(channel)) = (&resource.bot, &resource.channel) else {
                    continue;
                };
                let file = file_of(provider_id(resource.host.as_deref(), id)).to_string();
                match bots.iter_mut().find(|(b, _)| b == bot) {
                    Some((_, holder)) => {
                        if !holder.files.contains(&file) {
                            holder.files.push(file);
                        }
                    }
                    None => bots.push((
                        bot.clone(),
                        Holder {
                            agent: agent.clone(),
                            provider: record.provider.to_string(),
                            target: record.target.map(str::to_string),
                            host: resource.host.clone(),
                            channel: channel.clone(),
                            files: vec![file],
                        },
                    )),
                }
            }
            for (bot, mut holder) in bots {
                holder.files.sort();
                if let Some(other) = found.get(&bot) {
                    problems.push(
                        Diagnostic::error(
                            "state/channel-held-twice",
                            format!(
                                ".escadre/state.json says {} and {} both hold {bot}",
                                other.agent, holder.agent
                            ),
                        )
                        .with_fix(
                            "remove the stale agent from .escadre/state.json, then plan again",
                        ),
                    );
                    continue;
                }
                found.insert(bot, holder);
            }
        }
    }
    (found, problems)
}

/// Who state says a bot changed hands from: its holder in state, then its tombstone. Both exist
/// only when an apply failed in phase 3 after it released the bot and recorded the new holder:
/// before it wrote that holder's binding, or after it wrote it but before a later write of the
/// same change. A desired holder that differs from either is a handover (DECISIONS 54): the
/// recorded one may be bound on disk, and the next apply drops the tombstone.
pub(crate) fn known(bot: &str, holders: &HashMap<String, Holder>, state: &State) -> Vec<Known> {
    let recorded = holders.get(bot).map(|holder| Known {
        holder: holder.clone(),
        released: false,
        imported: !state.agents.contains_key(&holder.agent)
            && state.imported.contains_key(&holder.agent),
    });
    let tombstone = state
        .released
        .iter()
        .find(|r| r.bot == bot)
        .map(|released| {
            let mut files = released.files.clone();
            files.sort();
            Known {
                holder: Holder {
                    agent: released.agent.clone(),
                    provider: released.provider.clone(),
                    target: released.target.clone(),
                    host: released.host.clone(),
                    channel: released.channel.clone(),
                    files,
                },
                released: true,
                imported: false,
            }
        });
    recorded.into_iter().chain(tombstone).collect()
}

/// What serves `agent`'s channels on `provider`: its `gateway_name` (`the OpenClaw gateway`),
/// else `the <provider> gateway for <agent>`, then ` on <host>` when remote. A provider that
/// isn't available gets the default; one that fails stops the plan.
pub(crate) fn gateway(
    providers: &dyn ProviderResolver,
    provider: &str,
    agent: &str,
    host: Option<&str>,
) -> Result<String> {
    let named = match providers.resolve(provider)? {
        Some(found) => found.gateway_name(agent)?,
        None => None,
    };
    let mut out = named.unwrap_or_else(|| format!("the {provider} gateway for {agent}"));
    if let Some(host) = host {
        out.push_str(&format!(" on {host}"));
    }
    Ok(out)
}

/// `channel/handover` for `channel`, whose bot `known` holds: a warning in `plan`, an error in
/// `apply` without `--handover` (`refuse`). No agent: the message names the holder. A holder
/// only `imported` records is never released (M9 spec §7.7, DECISIONS 131 (2)): always an
/// error, which no `--handover` lifts.
pub(crate) fn handover_diagnostic(
    channel: &str,
    bot: &str,
    known: &Known,
    providers: &dyn ProviderResolver,
    refuse: bool,
) -> Result<Diagnostic> {
    let holder = &known.holder;
    let message = format!(
        "the bot behind {channel} ({bot}) is held by {}",
        Handover::from(known).holder()
    );
    let path = vec![PathSegment::from("channels"), channel.into()];
    if known.imported {
        let fix = format!(
            "merge the change that adds {}, or remove it from the state with escadre state push",
            shown_agent(&holder.agent)
        );
        return Ok(Diagnostic::error("channel/handover", message)
            .with_fix(fix)
            .with_path(path));
    }
    let stop = gateway(
        providers,
        &holder.provider,
        &holder.agent,
        holder.host.as_deref(),
    )?;
    let d = if refuse {
        Diagnostic::error("channel/handover", message)
    } else {
        Diagnostic::warning("channel/handover", message)
    };
    Ok(
        d.with_fix(format!("stop {stop}, then run escadre apply --handover"))
            .with_path(path),
    )
}
