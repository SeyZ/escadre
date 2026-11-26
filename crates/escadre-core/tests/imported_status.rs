//! `status`'s `imported` state (M9 spec §7.7, §7.9) and its no-agents line with shared state
//! (§4.3).

use escadre_core::{
    AgentState, AgentStatus, DriftOutput, Plan, PlanOutput, State, StatusLine, agent_statuses,
    render_status, status_exit_code,
};

fn record(provider: &str) -> AgentState {
    AgentState {
        provider: provider.into(),
        ..AgentState::default()
    }
}

fn statuses(state: &State) -> Vec<StatusLine> {
    let plan = PlanOutput {
        plan: Plan::default(),
        channel_diagnostics: Vec::new(),
        diagnostics: Vec::new(),
        blocked: Vec::new(),
    };
    let drift = DriftOutput {
        items: Vec::new(),
        diagnostics: Vec::new(),
        unread: Vec::new(),
    };
    agent_statuses(&[], state, &plan, &drift, &[], &[])
}

#[test]
fn lists_imported_agents_the_config_lacks_after_the_others() {
    let mut state = State::empty();
    state.agents.insert("legacy".into(), record("claude-code"));
    state.imported.insert("triager".into(), record("codex"));
    state.imported.insert("docs".into(), record("hermes"));
    // In both maps: `state/imported-twice` says so, and its applied record is the one shown.
    state.imported.insert("legacy".into(), record("codex"));
    let words: Vec<(String, AgentStatus)> = statuses(&state)
        .into_iter()
        .map(|l| (l.agent, l.state))
        .collect();
    assert_eq!(
        words,
        [
            ("legacy".to_string(), AgentStatus::Orphaned),
            ("triager".to_string(), AgentStatus::Imported),
            ("docs".to_string(), AgentStatus::Imported),
        ]
    );
    assert!(
        AgentStatus::Imported < AgentStatus::Orphaned,
        "first in precedence"
    );
    assert_eq!(AgentStatus::SUMMARY.last(), Some(&AgentStatus::Imported));
    assert_eq!(AgentStatus::Imported.as_str(), "imported");
    assert_eq!(
        serde_json::to_value(AgentStatus::Imported).unwrap(),
        "imported"
    );
}

#[test]
fn renders_imported_dim_counts_it_last_and_exits_0() {
    let mut state = State::empty();
    state.imported.insert("triager".into(), record("codex"));
    let mut target = record("claude-code");
    target.target = Some("ci".into());
    state.imported.insert("docs".into(), target);
    state.agents.insert("old".into(), record("codex"));
    let lines = statuses(&state);
    assert_eq!(
        render_status(&lines, false, "the state on origin"),
        "\n  old      codex        orphaned\n  triager  codex        imported\n  docs     claude-code  imported  on ci\n\n  3 agents: 1 orphaned, 2 imported\n"
    );
    assert!(
        render_status(&lines, true, "the state on origin")
            .contains("  \u{1b}[2mimported\u{1b}[22m\n")
    );
    assert_eq!(status_exit_code(&lines, &[]), 0);
}

#[test]
fn shows_values_read_from_the_state_only_when_they_are_safe() {
    let mut state = State::empty();
    let mut odd = record("../bin/evil\u{1b}[31m");
    odd.target = Some("ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa".into());
    state
        .imported
        .insert("tri\u{200b}ager\u{1b}[2J".into(), odd.clone());
    state.imported.insert(
        "ghp_\u{200b}bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb".into(),
        record("@escadre/codex"),
    );
    odd.target = Some("../etc".into());
    state.agents.insert("old\u{202e}".into(), odd);
    let shown: Vec<(String, String, Option<String>)> = statuses(&state)
        .into_iter()
        .map(|l| (l.agent, l.provider, l.target))
        .collect();
    let hidden = "an agent (it looks like it holds a secret, so it isn't shown)";
    assert_eq!(
        shown,
        [
            ("old".to_string(), "another provider".to_string(), None),
            (
                "triager[2J".to_string(),
                "another provider".to_string(),
                None
            ),
            (hidden.to_string(), "@escadre/codex".to_string(), None),
        ]
    );
}

#[test]
fn names_the_state_it_read_when_there_are_no_agents() {
    assert_eq!(
        render_status(&[], false, "the state on origin"),
        "\n  No agents in escadre.yaml or the state on origin.\n"
    );
    assert_eq!(
        render_status(&[], false, ".escadre/state.json"),
        "\n  No agents in escadre.yaml or .escadre/state.json.\n"
    );
}
