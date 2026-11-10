//! Rendering for plan, apply progress, drift and validation.

use crate::ansi::{dim, green, red, yellow};
use crate::{AgentAction, AgentChange, Plan, ResourceAction, Sign};

/// Column widths for aligned output.
#[derive(Debug)]
pub struct Columns {
    pub agent: usize,
    pub provider: usize,
}

/// Computes column widths for a plan.
pub fn plan_columns(plan: &Plan) -> Columns {
    let mut agent = 0;
    let mut provider = 0;
    for change in &plan.changes {
        agent = agent.max(change.agent.chars().count());
        provider = provider.max(change.provider.chars().count());
    }
    Columns { agent, provider }
}

fn count_actions(plan: &Plan) -> (usize, usize, usize) {
    let mut create = 0;
    let mut update = 0;
    let mut destroy = 0;
    for change in &plan.changes {
        match change.action {
            AgentAction::Create => create += 1,
            AgentAction::Update => update += 1,
            AgentAction::Destroy => destroy += 1,
        }
    }
    (create, update, destroy)
}

/// Renders a plan with optional ANSI colors.
pub fn render_plan(plan: &Plan, color: bool, config_name: &str) -> String {
    if plan.changes.is_empty() {
        return format!("\n  No changes. Your agents match {config_name}.\n");
    }

    let cols = plan_columns(plan);
    let mut out = String::from("\n");

    for change in &plan.changes {
        let (sign, word) = match change.action {
            AgentAction::Create => (green(color, "+"), "create"),
            AgentAction::Update => (yellow(color, "~"), "update"),
            AgentAction::Destroy => (red(color, "-"), "destroy"),
        };
        let provider_col = dim(
            color,
            &format!("{:<width$}", change.provider, width = cols.provider),
        );
        let agent_padded = format!("{:<width$}", change.agent, width = cols.agent);

        if change.action == AgentAction::Destroy && change.after_create {
            let note = dim(color, "(after create)");
            out.push_str(&format!(
                "  {sign} {agent_padded}  {provider_col}  {word} {note}\n"
            ));
        } else {
            out.push_str(&format!(
                "  {sign} {agent_padded}  {provider_col}  {word}\n"
            ));
        }

        if matches!(change.action, AgentAction::Create | AgentAction::Update) {
            for right in &change.rights {
                let sign = match right.sign {
                    Sign::Plus => green(color, "+"),
                    Sign::Minus => red(color, "-"),
                };
                let level = right.level.as_str();
                out.push_str(&format!("      {sign} {level:<5}  {}\n", right.right));
            }
        }

        if change.action == AgentAction::Update {
            for resource in &change.resources {
                let sign = match resource.action {
                    ResourceAction::Create => green(color, "+"),
                    ResourceAction::Update => yellow(color, "~"),
                    ResourceAction::Delete => red(color, "-"),
                };
                let note = if let Some(outside) = &resource.outside {
                    let text = match outside {
                        crate::Outside::Changed => "(changed outside Escadre)",
                        crate::Outside::Deleted => "(deleted outside Escadre)",
                    };
                    format!("  {}", dim(color, text))
                } else {
                    String::new()
                };
                out.push_str(&format!("      {sign} {}{note}\n", resource.label));
            }
        }
    }

    let (create_count, update_count, destroy_count) = count_actions(plan);

    let mut parts = Vec::new();
    if create_count > 0 {
        parts.push(format!("{create_count} to create"));
    }
    if update_count > 0 {
        parts.push(format!("{update_count} to update"));
    }
    if destroy_count > 0 {
        parts.push(format!("{destroy_count} to destroy"));
    }

    out.push_str(&format!("\n  {}\n", parts.join(", ")));
    out
}

/// Renders a single apply progress line (no newline).
pub fn render_apply_line(change: &AgentChange, columns: &Columns, color: bool) -> String {
    let word = match change.action {
        AgentAction::Create => "created",
        AgentAction::Update => "updated",
        AgentAction::Destroy => "destroyed",
    };
    let check = green(color, "✓");
    let provider_col = dim(
        color,
        &format!("{:<width$}", change.provider, width = columns.provider),
    );
    let agent_padded = format!("{:<width$}", change.agent, width = columns.agent);
    format!("  {check} {agent_padded}  {provider_col}  {word}")
}

/// Renders the apply summary.
pub fn render_apply_summary(plan: &Plan) -> String {
    let (create_count, update_count, destroy_count) = count_actions(plan);

    let mut parts = Vec::new();
    if create_count > 0 {
        parts.push(format!("{create_count} created"));
    }
    if update_count > 0 {
        parts.push(format!("{update_count} updated"));
    }
    if destroy_count > 0 {
        parts.push(format!("{destroy_count} destroyed"));
    }

    format!("\n  Done. {}.\n", parts.join(", "))
}

/// Renders a valid config message.
pub fn render_valid(config_name: &str, agents: usize, color: bool) -> String {
    let check = green(color, "✓");
    let noun = if agents == 1 { "agent" } else { "agents" };
    format!("\n  {check} {config_name} is valid ({agents} {noun})\n")
}
