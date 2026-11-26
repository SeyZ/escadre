//! Digests of each agent's config inputs (M9 spec §7.8), so a plan can tell what changed in
//! `escadre.yaml` without reading a host. Each is `sha256-<hex>` of the compact JSON of what the
//! config says, never of a value, a home or an absolute path: the same file gives the same
//! digests on every machine.

use indexmap::IndexMap;
use serde::Serialize;

use crate::load::LoadedConfig;
use crate::plan::{Placement, agent_placements};
use crate::resolve::{ProviderResolver, ResolvedAgent};
use crate::state::hash_content;

/// §7.8: one `sha256-<hex>` per key, in this order.
pub const INPUT_KEYS: &[&str] = &[
    "model",
    "workspace",
    "role",
    "skills",
    "tools",
    "channels",
    "budget",
    "hosts",
];

/// The digest of each of `INPUT_KEYS` for `agent`, in that order: its model, its workspace as
/// written (before `~/` expansion), its role text without front matter, its skills, its tools
/// (with `${NAME}` as written), its channels in `listens` order (variable names only), its budget
/// as written, and where it's placed (its target's host keys, `local`, or its account's key
/// variable). `agent.spec` holds placeholders, never values, and none of these read them.
pub fn inputs(
    agent: &ResolvedAgent,
    config: &LoadedConfig,
    providers: &dyn ProviderResolver,
) -> IndexMap<String, String> {
    let spec = &agent.spec;
    let budget = config
        .raw
        .agents
        .get(&spec.name)
        .and_then(|raw| raw.budget.as_deref());
    let hosts: Vec<String> = agent_placements(agent, providers)
        .into_iter()
        .map(|placement| match placement {
            Placement::Local => "local".to_string(),
            Placement::Host(key) | Placement::Account(key) => key,
        })
        .collect();
    let digests = [
        digest(&spec.model),
        digest(&spec.sources.workspace),
        digest(&spec.role),
        digest(&spec.skills),
        digest(&spec.tools),
        digest(&spec.channels),
        digest(&budget),
        digest(&hosts),
    ];
    INPUT_KEYS
        .iter()
        .map(|key| key.to_string())
        .zip(digests)
        .collect()
}

/// `sha256-<hex>` of `value` as compact JSON, fields in struct order.
fn digest(value: &impl Serialize) -> String {
    // Strings, lists and maps with string keys always serialize: the fallback never runs.
    let json = serde_json::to_string(value).unwrap_or_default();
    hash_content(&json)
}
