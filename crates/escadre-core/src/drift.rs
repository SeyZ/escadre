use std::collections::{BTreeMap, HashSet};

use escadre_provider::Diagnostic;
use serde::Serialize;

use crate::ansi::{dim, red, yellow};
use crate::api::id_in_account;
use crate::grammar::is_variable_name;
use crate::hosts::{Hosts, dedupe_unreachable, display_label, provider_context, provider_id};
use crate::plan::{foreign, push_failure, read_only, seen, unavailable};
use crate::resolve::ProviderResolver;
use crate::shown::{self, Kind};
use crate::state::{State, hash_content, recorded_vars};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DriftKind {
    Changed,
    Deleted,
    /// It holds a value that isn't set, so it wasn't read (M4 spec §6.7).
    Unchecked,
}

/// One `drift` entry of `--json` (M2 spec §6). Every value comes from the state, so it's
/// printed as `shown` shows it: `shown_agent` and `shown_label` in text, `null` in `--json`
/// for a value that isn't shown.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriftItem {
    pub agent: String,
    /// The host key of a remote resource; `None` on this machine.
    pub host: Option<String>,
    /// M6: the key variable of the account an API resource lives in.
    pub account: Option<String>,
    pub label: String,
    pub kind: DriftKind,
    /// For `Unchecked`: the variables it holds that aren't set, in state order. Names only.
    pub unset: Vec<String>,
}

impl DriftItem {
    pub fn shown_agent(&self) -> String {
        shown::agent(&self.agent)
    }

    /// `<host>:<label>`, or the label alone on this machine.
    pub fn shown_label(&self) -> String {
        let host = self.host.as_deref().map(|h| shown::name(Kind::Host, h));
        display_label(host.as_deref(), &shown::name(Kind::Label, &self.label))
    }

    /// The variables that aren't set, joined with `, `.
    fn shown_unset(&self) -> String {
        let names: Vec<String> = self
            .unset
            .iter()
            .map(|v| shown::grammar(Kind::Variable, v, is_variable_name))
            .collect();
        names.join(", ")
    }
}

impl Serialize for DriftItem {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct JsonDrift {
            agent: Option<String>,
            #[serde(skip_serializing_if = "Option::is_none")]
            host: Option<Option<String>>,
            #[serde(skip_serializing_if = "Option::is_none")]
            account: Option<Option<String>>,
            label: Option<String>,
            kind: DriftKind,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            unset: Vec<Option<String>>,
        }
        JsonDrift {
            agent: shown::name_json(&self.agent),
            host: self.host.as_deref().map(shown::name_json),
            account: self.account.as_deref().map(shown::name_json),
            label: shown::name_json(&self.label),
            kind: self.kind,
            unset: self
                .unset
                .iter()
                .map(|v| shown::grammar_json(v, is_variable_name))
                .collect(),
        }
        .serialize(serializer)
    }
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
        let provider = match providers.resolve_recorded(&recorded.provider, true) {
            Ok(Some(provider)) => provider,
            Ok(None) => {
                diagnostics.push(unavailable(agent, &recorded.provider));
                unread.push(agent.clone());
                continue;
            }
            Err(error) => {
                diagnostics.push(shown::for_agent(
                    error.into_diagnostic("provider/failed"),
                    agent,
                ));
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
            // In an account, the id within it (DECISIONS 58). Checked as `plan` checks it before
            // the provider reads it (DECISIONS 160 (a)).
            let provider_side = match account {
                Some(var) => id_in_account(var, id),
                None => provider_id(host, id),
            };
            if let Some(d) = foreign(provider.as_ref(), agent, provider_side, host) {
                diagnostics.push(d);
                if !unread.contains(agent) {
                    unread.push(agent.clone());
                }
                continue;
            }
            let ctx = match account {
                Some(var) => hosts.account(provider.name(), var),
                None => provider_context(hosts, host, provider.as_ref(), &materialized),
            };
            let read = ctx.and_then(|ctx| read_only(provider.as_ref(), provider_side, &ctx));
            let kind = match read {
                Ok(None) => DriftKind::Deleted,
                Ok(Some(content))
                    if hash_content(&seen(&content, &resource.vars, values)) != resource.hash =>
                {
                    DriftKind::Changed
                }
                Ok(Some(_)) => continue,
                Err(error) => {
                    let d = error.into_diagnostic("provider/failed");
                    let mut d = shown::for_agent(shown::read_error(d, provider_side), agent);
                    if d.host.is_none() {
                        d.host = resource.host.as_deref().map(|h| shown::name(Kind::Host, h));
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
    let labels: Vec<String> = items.iter().map(DriftItem::shown_label).collect();
    let agents: Vec<String> = items.iter().map(DriftItem::shown_agent).collect();
    let agent_width = agents.iter().map(|a| a.chars().count()).max().unwrap_or(0);
    let label_width = labels.iter().map(|l| l.chars().count()).max().unwrap_or(0);
    let mut out = String::from("\n");
    for ((item, label), agent) in items.iter().zip(&labels).zip(&agents) {
        let (symbol, what) = match item.kind {
            DriftKind::Changed => (yellow(color, "~"), "changed outside Escadre".to_string()),
            DriftKind::Deleted => (red(color, "-"), "deleted outside Escadre".to_string()),
            DriftKind::Unchecked => {
                let verb = if item.unset.len() == 1 {
                    "isn't"
                } else {
                    "aren't"
                };
                let names = item.shown_unset();
                (dim(color, "?"), format!("not checked, {names} {verb} set"))
            }
        };
        out.push_str(&format!(
            "  {symbol} {agent:<agent_width$}  {label:<label_width$}  {what}\n"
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
