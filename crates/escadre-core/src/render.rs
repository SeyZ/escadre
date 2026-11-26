use std::borrow::Cow;

use crate::ansi::{cyan, dim, green, red, yellow};
use crate::grammar::is_name;
use crate::plan::{AgentAction, AgentChange, Outside, Plan, PlanMode, ResourceAction, Sign};
use crate::shown::{self, Kind};
use crate::team::Audience;

/// Widths of the agent and provider columns, shared by the plan and the apply progress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Columns {
    pub agent: usize,
    pub provider: usize,
}

pub fn plan_columns(plan: &Plan) -> Columns {
    let width = |len: fn(&AgentChange) -> usize| plan.changes.iter().map(len).max().unwrap_or(0);
    Columns {
        agent: width(|c| shown(c).chars().count()),
        provider: width(|c| shown_provider(c).chars().count()),
    }
}

/// The agent's name as its line shows it. A destroyed agent's comes from the state, which a hand
/// or another run may have written (DECISIONS 153 (c)).
fn shown(change: &AgentChange) -> Cow<'_, str> {
    match change.action {
        AgentAction::Destroy => Cow::Owned(shown::agent(&change.agent)),
        _ => Cow::Borrowed(&change.agent),
    }
}

/// The provider as its line shows it. A destroyed agent's, read from the state, only when it is
/// a provider name (`@escadre/<name>` or a plugin's name), else `another provider` (DECISIONS
/// 153 (e)).
fn shown_provider(change: &AgentChange) -> &str {
    match change.action {
        AgentAction::Destroy => shown::provider(&change.provider),
        _ => &change.provider,
    }
}

/// The owner as its line shows it. A destroyed agent's, read from the state, is sanitized, and
/// reads as missing when it then looks like a secret or is blank (DECISIONS 133, 153 (e)).
fn shown_owner(change: &AgentChange) -> Option<Cow<'_, str>> {
    let owner = change.owner.as_deref()?;
    match change.action {
        AgentAction::Destroy => shown::name_json(owner).map(Cow::Owned),
        _ => Some(Cow::Borrowed(owner)),
    }
}

fn sign(color: bool, symbol: char) -> String {
    let text = symbol.to_string();
    match symbol {
        '+' => green(color, &text),
        '~' => yellow(color, &text),
        _ => red(color, &text),
    }
}

/// `  on <target>` (dim) after an agent line, when the agent is on a target (M2 spec §5). A
/// destroyed agent's comes from the state, and is shown only when it's a target name.
fn on_target(change: &AgentChange, color: bool) -> String {
    let shown = |target: &str| match change.action {
        AgentAction::Destroy => shown::grammar(Kind::Target, target, is_name),
        _ => target.to_string(),
    };
    change
        .target
        .as_deref()
        .map(|target| format!("  {}", dim(color, &format!("on {}", shown(target)))))
        .unwrap_or_default()
}

/// `  owned by <owner>` when the change has an owner, then `  (private)` (dim) for a private
/// audience (M9 spec §6.1).
fn owned_by(change: &AgentChange, color: bool) -> String {
    let Some(owner) = shown_owner(change) else {
        return String::new();
    };
    let mut suffix = format!("  owned by {owner}");
    // Beside an owner only, as `--json` writes `audience` only with `owner`.
    if change.audience == Audience::Private {
        suffix.push_str(&format!("  {}", dim(color, "(private)")));
    }
    suffix
}

/// The line that ends an offline plan (M9 spec §6.2), dim.
fn offline_line(config_name: &str, color: bool) -> String {
    let text = format!(
        "Offline: compared {config_name} with the recorded state only. No host, account or file was read."
    );
    format!("  {}\n", dim(color, &text))
}

/// M1 spec §8, with M2's targets and host labels, and M9's owners. An offline plan (M9 spec
/// §6.2) shows input lines instead of resource lines, and ends with its `Offline:` line.
pub fn render_plan(plan: &Plan, color: bool, config_name: &str) -> String {
    let offline = plan.mode == PlanMode::Offline;
    if plan.changes.is_empty() {
        if offline {
            return format!(
                "\n  No changes. {config_name} matches the recorded state.\n{}",
                offline_line(config_name, color)
            );
        }
        return format!("\n  No changes. Your agents match {config_name}.\n");
    }
    let columns = plan_columns(plan);
    let mut out = String::from("\n");
    for change in &plan.changes {
        let (symbol, word) = match change.action {
            AgentAction::Create => ('+', "create".to_string()),
            AgentAction::Update => ('~', "update".to_string()),
            AgentAction::Destroy if change.after_create => {
                ('-', format!("destroy {}", dim(color, "(after create)")))
            }
            AgentAction::Destroy => ('-', "destroy".to_string()),
        };
        out.push_str(&format!(
            "  {} {:<aw$}  {}  {word}{}{}\n",
            sign(color, symbol),
            shown(change),
            dim(
                color,
                &format!("{:<pw$}", shown_provider(change), pw = columns.provider)
            ),
            on_target(change, color),
            owned_by(change, color),
            aw = columns.agent,
        ));
        if change.action == AgentAction::Destroy {
            continue;
        }
        for line in &change.ownership {
            let was = line
                .shown_was()
                .map(|was| format!("  {}", dim(color, &format!("(was {was})"))))
                .unwrap_or_default();
            out.push_str(&format!(
                "      {} {}  {}{was}\n",
                sign(color, line.sign),
                line.key.as_str(),
                line.shown_value()
            ));
        }
        for right in &change.rights {
            let symbol = if right.sign == Sign::Plus { '+' } else { '-' };
            out.push_str(&format!(
                "      {} {:<5}  {}\n",
                sign(color, symbol),
                right.level.as_str(),
                right.shown()
            ));
        }
        for listens in &change.listens {
            let symbol = match listens.sign {
                Sign::Plus => '+',
                Sign::Minus => '-',
                Sign::Tilde => '~',
            };
            let note = listens
                .handover
                .as_ref()
                .map(|h| {
                    let from = format!("(handover from {})", h.holder());
                    format!("  {}", dim(color, &from))
                })
                .unwrap_or_default();
            out.push_str(&format!(
                "      {} listens  {}{note}\n",
                sign(color, symbol),
                listens.shown()
            ));
        }
        for key in &change.inputs {
            out.push_str(&format!("      {} {key}\n", sign(color, '~')));
        }
        if !change.inputs_recorded {
            out.push_str(&format!(
                "      {} inputs  {}\n",
                dim(color, "?"),
                dim(color, "(not recorded by the last apply)")
            ));
        }
        if change.action == AgentAction::Update {
            for resource in &change.resources {
                let symbol = match resource.action {
                    ResourceAction::Create => '+',
                    ResourceAction::Update => '~',
                    ResourceAction::Delete => '-',
                };
                let note = match resource.outside {
                    Some(Outside::Changed) => {
                        format!("  {}", dim(color, "(changed outside Escadre)"))
                    }
                    Some(Outside::Deleted) => {
                        format!("  {}", dim(color, "(deleted outside Escadre)"))
                    }
                    Some(Outside::Secret) => {
                        format!("  {}", dim(color, "(secret value differs)"))
                    }
                    Some(Outside::Unchecked) => {
                        let verb = if resource.unset.len() == 1 {
                            "isn't"
                        } else {
                            "aren't"
                        };
                        let names = resource.unset.join(", ");
                        format!(
                            "  {}",
                            dim(color, &format!("(not checked: {names} {verb} set)"))
                        )
                    }
                    None => String::new(),
                };
                out.push_str(&format!(
                    "      {} {}{note}\n",
                    sign(color, symbol),
                    resource.shown_label()
                ));
            }
        }
    }
    let count = |action| plan.changes.iter().filter(|c| c.action == action).count();
    let parts: Vec<String> = [
        (AgentAction::Create, "to create"),
        (AgentAction::Update, "to update"),
        (AgentAction::Destroy, "to destroy"),
    ]
    .into_iter()
    .filter(|(action, _)| count(*action) > 0)
    .map(|(action, words)| format!("{} {words}", count(action)))
    .collect();
    out.push_str(&format!("\n  {}\n", parts.join(", ")));
    if offline {
        out.push_str(&offline_line(config_name, color));
    }
    out
}

/// `  ✓ <agent>  <provider>  created|updated|destroyed`, then `  on <target>` when set, without a newline.
pub fn render_apply_line(change: &AgentChange, columns: &Columns, color: bool) -> String {
    let word = match change.action {
        AgentAction::Create => "created",
        AgentAction::Update => "updated",
        AgentAction::Destroy => "destroyed",
    };
    format!(
        "  {} {:<aw$}  {}  {word}{}",
        green(color, "✓"),
        shown(change),
        dim(
            color,
            &format!("{:<pw$}", shown_provider(change), pw = columns.provider)
        ),
        on_target(change, color),
        aw = columns.agent,
    )
}

/// `      → <hint>` (cyan, like a fix), printed after the `✓` line of an agent with channels
/// (M4 spec §6.6), without a newline.
pub fn render_hint(hint: &str, color: bool) -> String {
    format!("      {}", cyan(color, &format!("→ {hint}")))
}

/// `\n  Done. 1 created, 1 updated, 1 destroyed.\n`, non-zero parts only.
pub fn render_apply_summary(plan: &Plan) -> String {
    let count = |action| plan.changes.iter().filter(|c| c.action == action).count();
    let parts: Vec<String> = [
        (AgentAction::Create, "created"),
        (AgentAction::Update, "updated"),
        (AgentAction::Destroy, "destroyed"),
    ]
    .into_iter()
    .filter(|(action, _)| count(*action) > 0)
    .map(|(action, word)| format!("{} {word}", count(action)))
    .collect();
    format!("\n  Done. {}.\n", parts.join(", "))
}

/// `\n  ✓ escadre.yaml is valid (1 agent)\n`, `agents` when not 1.
pub fn render_valid(config_name: &str, agents: usize, color: bool) -> String {
    let noun = if agents == 1 { "agent" } else { "agents" };
    format!(
        "\n  {} {config_name} is valid ({agents} {noun})\n",
        green(color, "✓")
    )
}
