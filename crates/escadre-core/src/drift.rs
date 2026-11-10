//! Drift detection: comparing the current state of resources to recorded state.

use escadre_provider::{Diagnostic, ProviderContext};

use crate::ansi::{red, yellow};
use crate::plan::unavailable;
use crate::resolve::ProviderResolver;
use crate::state::{State, hash_content};

/// The kind of drift detected.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DriftKind {
    Changed,
    Deleted,
}

/// A single drifted resource.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DriftItem {
    pub agent: String,
    pub label: String,
    pub kind: DriftKind,
}

/// The result of drift detection.
#[derive(Debug, Default)]
pub struct DriftOutput {
    pub items: Vec<DriftItem>,
    pub diagnostics: Vec<Diagnostic>,
}

/// Detects drift by comparing current resources to state.
pub fn detect_drift(
    state: &State,
    providers: &dyn ProviderResolver,
    ctx: &ProviderContext,
) -> DriftOutput {
    let mut out = DriftOutput::default();

    for (agent_name, agent_state) in &state.agents {
        let provider = match providers.resolve(&agent_state.provider) {
            Ok(Some(p)) => p,
            Ok(None) => {
                out.diagnostics
                    .push(unavailable(agent_name, &agent_state.provider));
                continue;
            }
            Err(error) => {
                out.diagnostics.push(
                    error
                        .into_diagnostic("provider/failed")
                        .with_agent(agent_name),
                );
                continue;
            }
        };

        for (resource_id, resource_state) in &agent_state.resources {
            match provider.read(resource_id, ctx) {
                Ok(Some(content)) => {
                    let current_hash = hash_content(&content);
                    if current_hash != resource_state.hash {
                        out.items.push(DriftItem {
                            agent: agent_name.clone(),
                            label: resource_state.label.clone(),
                            kind: DriftKind::Changed,
                        });
                    }
                }
                Ok(None) => {
                    out.items.push(DriftItem {
                        agent: agent_name.clone(),
                        label: resource_state.label.clone(),
                        kind: DriftKind::Deleted,
                    });
                }
                Err(error) => {
                    out.diagnostics.push(
                        error
                            .into_diagnostic("provider/failed")
                            .with_agent(agent_name),
                    );
                }
            }
        }
    }

    out
}

/// Renders drift items with optional ANSI colors.
pub fn render_drift(items: &[DriftItem], color: bool) -> String {
    if items.is_empty() {
        return String::from("\n  No drift. Everything matches the last apply.\n");
    }

    let agent_width = items
        .iter()
        .map(|i| i.agent.chars().count())
        .max()
        .unwrap_or(0);
    let label_width = items
        .iter()
        .map(|i| i.label.chars().count())
        .max()
        .unwrap_or(0);

    let mut out = String::from("\n");
    for item in items {
        let (sign, word) = match item.kind {
            DriftKind::Changed => (yellow(color, "~"), "changed"),
            DriftKind::Deleted => (red(color, "-"), "deleted"),
        };
        let agent_padded = format!("{:<agent_width$}", item.agent);
        let label_padded = format!("{:<label_width$}", item.label);
        out.push_str(&format!(
            "  {sign} {agent_padded}  {label_padded}  {word} outside Escadre\n"
        ));
    }

    let count = items.len();
    if count == 1 {
        out.push_str("\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n");
    } else {
        out.push_str(&format!(
            "\n  {count} resources changed outside Escadre. Run escadre apply to restore them.\n"
        ));
    }

    out
}
