//! `status` (M7 spec §8): one word per agent, from what `plan` and `drift` found.

use escadre_provider::Diagnostic;
use serde::Serialize;

use crate::ansi::{dim, green, red, yellow};
use crate::drift::{DriftItem, DriftKind, DriftOutput};
use crate::plan::{AgentAction, PlanOutput};
use crate::resolve::ResolvedAgent;
use crate::state::State;

/// §8.1's states, in precedence order: the first that applies wins.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum AgentStatus {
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
        }
    }

    /// The summary's order (§8.2).
    pub const SUMMARY: [AgentStatus; 6] = [
        AgentStatus::Ok,
        AgentStatus::Pending,
        AgentStatus::Drifted,
        AgentStatus::Missing,
        AgentStatus::Orphaned,
        AgentStatus::Unknown,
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
/// the state the plan and drift of this command give it. An agent is `unknown` when an error in
/// `diagnostics` names it, or when `plan` kept it out or `drift` couldn't read it: a failure is
/// reported once per host and account, so only the first agent there is named.
pub fn agent_statuses(
    agents: &[ResolvedAgent],
    state: &State,
    plan: &PlanOutput,
    drift: &DriftOutput,
    diagnostics: &[Diagnostic],
) -> Vec<StatusLine> {
    let unknown = |name: &str| {
        plan.blocked.iter().any(|a| a == name)
            || drift.unread.iter().any(|a| a == name)
            || diagnostics
                .iter()
                .any(|d| d.is_error() && d.agent.as_deref() == Some(name))
    };
    let line = |name: &str, provider: &str, target: Option<String>, configured: bool| {
        let resources: Vec<DriftItem> = drift
            .items
            .iter()
            .filter(|i| i.agent == name && i.kind != DriftKind::Unchecked)
            .cloned()
            .collect();
        let recorded = state.agents.get(name);
        let mut found = Vec::new();
        if !configured {
            found.push(AgentStatus::Orphaned);
        }
        if unknown(name) {
            found.push(AgentStatus::Unknown);
        }
        if let Some(record) = recorded {
            let deleted = resources
                .iter()
                .filter(|i| i.kind == DriftKind::Deleted)
                .count();
            if !record.resources.is_empty() && deleted == record.resources.len() {
                found.push(AgentStatus::Missing);
            } else if !resources.is_empty() {
                found.push(AgentStatus::Drifted);
            }
        }
        // A switch's `destroy (after create)` is pending too; an orphan's destroy isn't.
        let changes = plan
            .plan
            .changes
            .iter()
            .any(|c| c.agent == name && (configured || c.action != AgentAction::Destroy));
        if recorded.is_none() || changes {
            found.push(AgentStatus::Pending);
        }
        StatusLine {
            agent: name.to_string(),
            provider: provider.to_string(),
            target,
            state: found.into_iter().min().unwrap_or(AgentStatus::Ok),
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
    for (name, record) in &state.agents {
        if !agents.iter().any(|a| &a.spec.name == name) {
            lines.push(line(name, &record.provider, record.target.clone(), false));
        }
    }
    lines
}

/// §8.2: names and providers padded as in a plan, the state, `  on <target>`; states padded
/// only when some line has a target, and no line ends with spaces.
pub fn render_status(lines: &[StatusLine], color: bool) -> String {
    if lines.is_empty() {
        return "\n  No agents in escadre.yaml or .escadre/state.json.\n".to_string();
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
            AgentStatus::Unknown => dim(color, word),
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
