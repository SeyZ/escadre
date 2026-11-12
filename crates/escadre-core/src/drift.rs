use escadre_provider::Diagnostic;
use serde::Serialize;

use crate::ansi::{red, yellow};
use crate::hosts::{Hosts, dedupe_unreachable, display_label, provider_id};
use crate::plan::unavailable;
use crate::resolve::ProviderResolver;
use crate::state::{State, hash_content};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DriftKind {
    Changed,
    Deleted,
}

/// One `drift` entry of `--json` (M2 spec §6).
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DriftItem {
    pub agent: String,
    /// The host key of a remote resource; `None` on this machine.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    pub label: String,
    pub kind: DriftKind,
}

pub struct DriftOutput {
    pub items: Vec<DriftItem>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Every resource in state whose content no longer matches its hash, whatever the config says
/// (M1 spec §10), each read on the host state records for it. A pending switch's `retiring`
/// record is left out: its files are about to be removed, not restored.
pub fn detect_drift(
    state: &State,
    providers: &dyn ProviderResolver,
    hosts: &dyn Hosts,
) -> DriftOutput {
    let mut items = Vec::new();
    let mut diagnostics = Vec::new();
    for (agent, recorded) in &state.agents {
        let provider = match providers.resolve(&recorded.provider) {
            Ok(Some(provider)) => provider,
            Ok(None) => {
                diagnostics.push(unavailable(agent, &recorded.provider));
                continue;
            }
            Err(error) => {
                diagnostics.push(error.into_diagnostic("provider/failed").with_agent(agent));
                continue;
            }
        };
        for (id, resource) in &recorded.resources {
            let host = resource.host.as_deref();
            let read = hosts
                .context(host, &provider.env(), &provider.env_presence())
                .and_then(|ctx| provider.read(provider_id(host, id), &ctx));
            let kind = match read {
                Ok(None) => DriftKind::Deleted,
                Ok(Some(content)) if hash_content(&content) != resource.hash => DriftKind::Changed,
                Ok(Some(_)) => continue,
                Err(error) => {
                    let mut d = error.into_diagnostic("provider/failed").with_agent(agent);
                    if d.host.is_none() {
                        d.host = resource.host.clone();
                    }
                    diagnostics.push(d);
                    continue;
                }
            };
            items.push(DriftItem {
                agent: agent.clone(),
                host: resource.host.clone(),
                label: resource.label.clone(),
                kind,
            });
        }
    }
    dedupe_unreachable(&mut diagnostics);
    DriftOutput { items, diagnostics }
}

/// M1 spec §10; a remote resource is labeled `<host key>:<label>` (M2 spec §5).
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
        let (symbol, word) = match item.kind {
            DriftKind::Changed => (yellow(color, "~"), "changed"),
            DriftKind::Deleted => (red(color, "-"), "deleted"),
        };
        out.push_str(&format!(
            "  {symbol} {:<agent_width$}  {label:<label_width$}  {word} outside Escadre\n",
            item.agent
        ));
    }
    if items.len() == 1 {
        out.push_str("\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n");
    } else {
        out.push_str(&format!(
            "\n  {} resources changed outside Escadre. Run escadre apply to restore them.\n",
            items.len()
        ));
    }
    out
}
