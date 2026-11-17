use std::collections::{BTreeMap, HashSet};

use escadre_provider::Diagnostic;
use serde::Serialize;

use crate::ansi::{dim, red, yellow};
use crate::api::id_in_account;
use crate::hosts::{Hosts, dedupe_unreachable, display_label, provider_context, provider_id};
use crate::plan::{push_failure, read_only, seen, unavailable};
use crate::resolve::ProviderResolver;
use crate::state::{State, hash_content, recorded_vars};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DriftKind {
    Changed,
    Deleted,
    /// It holds a value that isn't set, so it wasn't read (M4 spec §6.7).
    Unchecked,
}

/// One `drift` entry of `--json` (M2 spec §6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DriftItem {
    pub agent: String,
    /// The host key of a remote resource; `None` on this machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// M6: the key variable of the account an API resource lives in.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    pub label: String,
    pub kind: DriftKind,
    /// For `Unchecked`: the variables it holds that aren't set, in state order. Names only.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub unset: Vec<String>,
}

pub struct DriftOutput {
    pub items: Vec<DriftItem>,
    pub diagnostics: Vec<Diagnostic>,
    /// Agents with a resource that couldn't be read, in state order. Failures are reported once
    /// per host and account, so some have no diagnostic naming them.
    pub unread: Vec<String>,
}

/// Every resource in state whose content no longer matches its hash, whatever the config says
/// (M1 spec §10), each read on the host state records for it. A pending switch's `retiring`
/// record is left out: its files are about to be removed, not restored. So are the files a
/// tombstone names: they were removed on purpose. Without values, as `detect_drift_with` with
/// none.
pub fn detect_drift(
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
) -> DriftOutput {
    detect_drift_with(state, providers, hosts, &BTreeMap::new())
}

/// `detect_drift` for resources that hold values too (M4 spec §6.7): each is compared masked
/// back to its placeholders with `values`, as `plan` does, or left unchecked, and never read,
/// when one of the variables state records for it isn't in `values`. A resource in an account is
/// read there (M6 spec §3.3), and left unchecked without its key.
pub fn detect_drift_with(
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
    values: &BTreeMap<String, String>,
) -> DriftOutput {
    let mut items = Vec::new();
    let mut diagnostics = Vec::new();
    let mut unread: Vec<String> = Vec::new();
    // Account failures already reported, as (key variable, code, message): an account that fails
    // once fails the same way for every resource in it.
    let mut failed_accounts: HashSet<(String, String, String)> = HashSet::new();
    for (agent, recorded) in &state.agents {
        let provider = match providers.resolve(&recorded.provider) {
            Ok(Some(provider)) => provider,
            Ok(None) => {
                diagnostics.push(unavailable(agent, &recorded.provider));
                unread.push(agent.clone());
                continue;
            }
            Err(error) => {
                diagnostics.push(error.into_diagnostic("provider/failed").with_agent(agent));
                unread.push(agent.clone());
                continue;
            }
        };
        let materialized = recorded_vars(&recorded.resources);
        for (id, resource) in &recorded.resources {
            let host = resource.host.as_deref();
            let account = resource.account.as_deref();
            let item = |kind, unset| DriftItem {
                agent: agent.clone(),
                host: resource.host.clone(),
                account: resource.account.clone(),
                label: resource.label.clone(),
                kind,
                unset,
            };
            // An account's resources need its key, as others need the values they hold.
            let unset: Vec<String> = resource
                .vars
                .iter()
                .chain(&resource.account)
                .filter(|name| !values.contains_key(*name))
                .cloned()
                .collect();
            if !unset.is_empty() {
                items.push(item(DriftKind::Unchecked, unset));
                continue;
            }
            let read = match account {
                Some(var) => hosts
                    .account(provider.name(), var)
                    .and_then(|ctx| read_only(provider.as_ref(), id_in_account(var, id), &ctx)),
                None => provider_context(hosts, host, provider.as_ref(), &materialized)
                    .and_then(|ctx| read_only(provider.as_ref(), provider_id(host, id), &ctx)),
            };
            let kind = match read {
                Ok(None) => DriftKind::Deleted,
                Ok(Some(content))
                    if hash_content(&seen(&content, &resource.vars, values)) != resource.hash =>
                {
                    DriftKind::Changed
                }
                Ok(Some(_)) => continue,
                Err(error) => {
                    let mut d = error.into_diagnostic("provider/failed").with_agent(agent);
                    if d.host.is_none() {
                        d.host = resource.host.clone();
                    }
                    push_failure(&mut diagnostics, &mut failed_accounts, account, d);
                    if !unread.contains(agent) {
                        unread.push(agent.clone());
                    }
                    continue;
                }
            };
            items.push(item(kind, Vec::new()));
        }
    }
    dedupe_unreachable(&mut diagnostics);
    DriftOutput {
        items,
        diagnostics,
        unread,
    }
}

/// M1 spec §10; a remote resource is labeled `<host key>:<label>` (M2 spec §5). A resource that
/// wasn't checked gets M4 spec §6.7's `?` line and the summary says so.
pub fn render_drift(items: &[DriftItem], color: bool) -> String {
    if items.is_empty() {
        return "\n  No drift. Everything matches the last apply.\n".to_string();
    }
    let labels: Vec<String> = items
        .iter()
        .map(|i| display_label(i.host.as_deref(), &i.label))
        .collect();
    let agent_width = items
        .iter()
        .map(|i| i.agent.chars().count())
        .max()
        .unwrap_or(0);
    let label_width = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let mut out = String::from("\n");
    for (item, label) in items.iter().zip(&labels) {
        let (symbol, what) = match item.kind {
            DriftKind::Changed => (yellow(color, "~"), "changed outside Escadre".to_string()),
            DriftKind::Deleted => (red(color, "-"), "deleted outside Escadre".to_string()),
            DriftKind::Unchecked => {
                let verb = if item.unset.len() == 1 {
                    "isn't"
                } else {
                    "aren't"
                };
                let names = item.unset.join(", ");
                (dim(color, "?"), format!("not checked, {names} {verb} set"))
            }
        };
        out.push_str(&format!(
            "  {symbol} {:<agent_width$}  {label:<label_width$}  {what}\n",
            item.agent
        ));
    }
    let unchecked = items
        .iter()
        .filter(|i| i.kind == DriftKind::Unchecked)
        .count();
    let mut summary = match items.len() - unchecked {
        0 => "No drift in what Escadre could check.".to_string(),
        1 => "1 resource changed outside Escadre. Run escadre apply to restore it.".to_string(),
        n => format!("{n} resources changed outside Escadre. Run escadre apply to restore them."),
    };
    match unchecked {
        0 => {}
        1 => summary.push_str(" 1 resource wasn't checked."),
        n => summary.push_str(&format!(" {n} resources weren't checked.")),
    }
    out.push_str(&format!("\n  {summary}\n"));
    out
}
