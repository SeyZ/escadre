//! `status` (M7 spec §8): one word per agent, from what `plan` and `drift` found.

use escadre_provider::Diagnostic;
use serde::Serialize;

use crate::ansi::{dim, green, red, yellow};
use crate::drift::{DriftItem, DriftKind, DriftOutput};
use crate::git::{shown_agent, shown_provider, shown_unless_secret};
use crate::grammar::is_name;
use crate::plan::{AgentAction, PlanOutput};
use crate::resolve::ResolvedAgent;
use crate::state::State;

/// §8.1's states, in precedence order: the first that applies wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
    /// M9 §7.7: in `State.imported`, not in this checkout's `escadre.yaml`.
    Imported,
    Orphaned,
    Unknown,
    Missing,
    Drifted,
    Pending,
    Ok,
}

impl AgentStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            AgentStatus::Ok => "ok",
            AgentStatus::Pending => "pending",
            AgentStatus::Drifted => "drifted",
            AgentStatus::Missing => "missing",
            AgentStatus::Orphaned => "orphaned",
            AgentStatus::Unknown => "unknown",
            AgentStatus::Imported => "imported",
        }
    }

    /// The summary's order (§8.2).
    pub const SUMMARY: [AgentStatus; 7] = [
        AgentStatus::Ok,
        AgentStatus::Pending,
        AgentStatus::Drifted,
        AgentStatus::Missing,
        AgentStatus::Orphaned,
        AgentStatus::Unknown,
        AgentStatus::Imported,
    ];
}

/// One agent's line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusLine {
    pub agent: String,
    pub provider: String,
    pub target: Option<String>,
    pub state: AgentStatus,
    /// Its drifted and missing resources, in drift's order.
    pub resources: Vec<DriftItem>,
}

/// Every configured agent (config order), then every agent only in state (state order), with
/// the state the plan and drift of this command give it, then every `imported` agent neither
/// configured nor applied (`imported` order, M9 spec §7.7). A line for an agent only in state
/// shows its name, provider and target as safe to print (`state_line`). An agent is `unknown`
/// when an error in `diagnostics` names it, when `plan` kept it out or `drift` couldn't read it (a failure is
/// reported once per host and account, so only the first agent there is named), or when one of
/// its resources wasn't checked because it holds one of `unusable`: values that may be set but
/// can't be used (DECISIONS 77). A value that simply isn't set doesn't change the word (§8.1).
pub fn agent_statuses(
    agents: &[ResolvedAgent],
    state: &State,
    plan: &PlanOutput,
    drift: &DriftOutput,
    diagnostics: &[Diagnostic],
    unusable: &[String],
) -> Vec<StatusLine> {
    let line = |name: &str, provider: &str, target: Option<String>, configured: bool| {
        let items = drift.items.iter().filter(|i| i.agent == name);
        let unchecked_unusable = items.clone().any(|i| {
            i.kind == DriftKind::Unchecked && i.unset.iter().any(|v| unusable.contains(v))
        });
        let resources: Vec<DriftItem> = items
            .filter(|i| i.kind != DriftKind::Unchecked)
            .cloned()
            .collect();
        let unknown = unchecked_unusable
            || plan.blocked.iter().any(|a| a == name)
            || drift.unread.iter().any(|a| a == name)
            || diagnostics
                .iter()
                .any(|d| d.is_error() && d.agent.as_deref() == Some(name));
        // A switch's `destroy (after create)` is pending too; an orphan's destroy isn't.
        let changed = plan
            .plan
            .changes
            .iter()
            .any(|c| c.agent == name && (configured || c.action != AgentAction::Destroy));
        let recorded = state.agents.get(name).map(|r| r.resources.len());
        StatusLine {
            agent: name.to_string(),
            provider: provider.to_string(),
            target,
            state: precedence(configured, unknown, recorded, &resources, changed),
            resources,
        }
    };
    let mut lines: Vec<StatusLine> = agents
        .iter()
        .map(|agent| {
            let target = agent.target.as_ref().map(|t| t.name.clone());
            line(&agent.spec.name, &agent.spec.provider, target, true)
        })
        .collect();
    let configured = |name: &String| agents.iter().any(|a| &a.spec.name == name);
    for (name, record) in &state.agents {
        if !configured(name) {
            let target = shown_target(record.target.as_deref());
            lines.push(state_line(line(name, &record.provider, target, false)));
        }
    }
    for (name, record) in &state.imported {
        if !configured(name) && !state.agents.contains_key(name) {
            lines.push(state_line(StatusLine {
                agent: name.clone(),
                provider: record.provider.clone(),
                target: shown_target(record.target.as_deref()),
                state: AgentStatus::Imported,
                resources: Vec::new(),
            }));
        }
    }
    lines
}

/// A line for an agent only in state, which a hand or another run may have written (DECISIONS
/// 153 (f)): its name sanitized and hidden when it looks like a secret, its provider only when
/// it's a provider name.
fn state_line(line: StatusLine) -> StatusLine {
    StatusLine {
        agent: shown_agent(&line.agent),
        provider: shown_provider(&line.provider).to_string(),
        ..line
    }
}

/// A target read from the state, shown only when it's a name (M2's grammar), else left out.
fn shown_target(target: Option<&str>) -> Option<String> {
    target.and_then(shown_unless_secret).filter(|t| is_name(t))
}

/// §8.1's word for one agent: the first state that applies, in precedence order. `recorded` is
/// how many resources its own record in state holds (`None`: not in state), `resources` its
/// changed and deleted ones, `changed` whether the plan has a change for it.
fn precedence(
    configured: bool,
    unknown: bool,
    recorded: Option<usize>,
    resources: &[DriftItem],
    changed: bool,
) -> AgentStatus {
    let deleted = resources
        .iter()
        .filter(|i| i.kind == DriftKind::Deleted)
        .count();
    if !configured {
        AgentStatus::Orphaned
    } else if unknown {
        AgentStatus::Unknown
    } else if recorded.is_some_and(|n| n > 0 && deleted == n) {
        AgentStatus::Missing
    } else if recorded.is_some() && !resources.is_empty() {
        AgentStatus::Drifted
    } else if recorded.is_none() || changed {
        AgentStatus::Pending
    } else {
        AgentStatus::Ok
    }
}

/// §8.2: names and providers padded as in a plan, the state, `  on <target>`; states padded
/// only when some line has a target, and no line ends with spaces.
/// With no line, `location` names the state it read (M9 spec §4.3).
pub fn render_status(lines: &[StatusLine], color: bool, location: &str) -> String {
    if lines.is_empty() {
        return format!("\n  No agents in escadre.yaml or {location}.\n");
    }
    let width = |f: fn(&StatusLine) -> usize| lines.iter().map(f).max().unwrap_or(0);
    let aw = width(|l| l.agent.chars().count());
    let pw = width(|l| l.provider.chars().count());
    let sw = width(|l| l.state.as_str().len());
    let mut out = String::from("\n");
    for l in lines {
        let word = l.state.as_str();
        let painted = match l.state {
            AgentStatus::Ok => green(color, word),
            AgentStatus::Pending | AgentStatus::Orphaned => yellow(color, word),
            AgentStatus::Drifted | AgentStatus::Missing => red(color, word),
            AgentStatus::Unknown | AgentStatus::Imported => dim(color, word),
        };
        let provider = format!("{:<pw$}", l.provider);
        let mut text = format!("  {:<aw$}  {}  {painted}", l.agent, dim(color, &provider));
        // States line up only where a target follows them.
        if let Some(target) = &l.target {
            let pad = " ".repeat(sw - word.len());
            text.push_str(&format!("{pad}  {}", dim(color, &format!("on {target}"))));
        }
        out.push_str(text.trim_end());
        out.push('\n');
    }
    let count = |s: AgentStatus| lines.iter().filter(|l| l.state == s).count();
    let parts: Vec<String> = AgentStatus::SUMMARY
        .into_iter()
        .filter(|s| count(*s) > 0)
        .map(|s| format!("{} {}", count(s), s.as_str()))
        .collect();
    let noun = if lines.len() == 1 { "agent" } else { "agents" };
    out.push_str(&format!(
        "\n  {} {noun}: {}\n",
        lines.len(),
        parts.join(", ")
    ));
    out
}

/// §8.3: 1 with any error, else 2 with any `drifted` or `missing`, else 0.
pub fn status_exit_code(lines: &[StatusLine], diagnostics: &[Diagnostic]) -> u8 {
    if diagnostics.iter().any(Diagnostic::is_error) {
        1
    } else if lines
        .iter()
        .any(|l| matches!(l.state, AgentStatus::Drifted | AgentStatus::Missing))
    {
        2
    } else {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOCAL: &str = ".escadre/state.json";

    fn item(kind: DriftKind) -> DriftItem {
        DriftItem {
            agent: "a".into(),
            host: None,
            account: None,
            label: "CLAUDE.md".into(),
            kind,
            unset: Vec::new(),
        }
    }

    fn line(agent: &str, state: AgentStatus, target: Option<&str>) -> StatusLine {
        StatusLine {
            agent: agent.into(),
            provider: "claude-code".into(),
            target: target.map(str::to_string),
            state,
            resources: Vec::new(),
        }
    }

    #[test]
    fn takes_the_first_state_that_applies() {
        use AgentStatus::*;
        let (changed, deleted) = (item(DriftKind::Changed), item(DriftKind::Deleted));
        let both = [deleted.clone(), deleted.clone()];
        /// configured, unknown, recorded, resources, changed, the word.
        type Case<'a> = (
            bool,
            bool,
            Option<usize>,
            &'a [DriftItem],
            bool,
            AgentStatus,
        );
        let cases: [Case; 11] = [
            // An orphan stays orphaned whatever else applies.
            (false, true, Some(2), &both, true, Orphaned),
            (false, false, Some(1), &[], false, Orphaned),
            // Unknown over missing, drifted and pending.
            (true, true, Some(2), &both, false, Unknown),
            (
                true,
                true,
                Some(2),
                std::slice::from_ref(&changed),
                true,
                Unknown,
            ),
            (true, true, None, &[], true, Unknown),
            // Missing only when every recorded resource is gone, over pending.
            (true, false, Some(2), &both, true, Missing),
            (
                true,
                false,
                Some(2),
                std::slice::from_ref(&deleted),
                false,
                Drifted,
            ),
            // Drifted over pending.
            (
                true,
                false,
                Some(1),
                std::slice::from_ref(&changed),
                true,
                Drifted,
            ),
            // Pending: never applied, or a change to make.
            (true, false, None, &[], false, Pending),
            (true, false, Some(1), &[], true, Pending),
            (true, false, Some(1), &[], false, Ok),
        ];
        for (configured, unknown, recorded, resources, changed, want) in cases {
            assert_eq!(
                precedence(configured, unknown, recorded, resources, changed),
                want,
                "{configured} {unknown} {recorded:?} {resources:?} {changed}"
            );
        }
        // An agent recorded with no resources isn't missing.
        assert_eq!(precedence(true, false, Some(0), &[], false), Ok);
    }

    #[test]
    fn pads_states_to_the_longest_shown_only_before_a_target() {
        let lines = [
            line("reviewer", AgentStatus::Ok, Some("ci")),
            line("old", AgentStatus::Orphaned, None),
            line("triager", AgentStatus::Unknown, Some("lab")),
            line("support", AgentStatus::Pending, None),
        ];
        assert_eq!(
            render_status(&lines, false, LOCAL),
            "\n  reviewer  claude-code  ok        on ci\n  old       claude-code  orphaned\n  triager   claude-code  unknown   on lab\n  support   claude-code  pending\n\n  4 agents: 1 ok, 1 pending, 1 orphaned, 1 unknown\n"
        );
        assert_eq!(
            render_status(&lines[1..2], true, LOCAL),
            "\n  old  \x1b[2mclaude-code\x1b[22m  \x1b[33morphaned\x1b[39m\n\n  1 agent: 1 orphaned\n"
        );
        assert_eq!(
            render_status(&[line("x", AgentStatus::Unknown, None)], true, LOCAL),
            "\n  x  \x1b[2mclaude-code\x1b[22m  \x1b[2munknown\x1b[22m\n\n  1 agent: 1 unknown\n"
        );
    }

    #[test]
    fn exits_1_on_an_error_then_2_on_drift() {
        let drifted = [line("a", AgentStatus::Drifted, None)];
        let missing = [line("a", AgentStatus::Missing, None)];
        let error = [Diagnostic::error("x/y", "broken")];
        let warning = [Diagnostic::warning("x/y", "careful")];
        assert_eq!(status_exit_code(&drifted, &error), 1);
        assert_eq!(status_exit_code(&drifted, &warning), 2);
        assert_eq!(status_exit_code(&missing, &[]), 2);
        assert_eq!(
            status_exit_code(&[line("a", AgentStatus::Orphaned, None)], &[]),
            0
        );
        assert_eq!(
            status_exit_code(&[line("a", AgentStatus::Pending, None)], &warning),
            0
        );
    }
}
