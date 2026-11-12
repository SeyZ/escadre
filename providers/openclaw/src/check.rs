//! `check` (M4 spec §7.7): what `openclaw` can't express yet fails `validate`.

use escadre_provider::{AgentSpec, Diagnostic, PathSegment, Right};

pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let at = |keys: &[&str]| {
        let mut path: Vec<PathSegment> = vec!["agents".into(), name.into()];
        path.extend(keys.iter().map(|k| PathSegment::from(*k)));
        path
    };
    let mut found = Vec::new();
    let mut push =
        |d: Diagnostic, keys: &[&str]| found.push(d.with_agent(name).with_path(at(keys)));
    if agent.workspace.is_none() {
        push(
            Diagnostic::error("openclaw/needs-workspace", "openclaw needs a workspace")
                .with_fix(format!("add workspace: ./agents/{name}")),
            &[],
        );
    }
    if agent.budget.is_some() {
        push(
            Diagnostic::error(
                "openclaw/no-budget",
                "openclaw has no spend limits, but budget is set",
            )
            .with_fix(format!(
                "remove budget, or move {name} to a provider that supports it"
            )),
            &["budget"],
        );
    }
    if !agent.tools.is_empty() {
        push(
            Diagnostic::error(
                "openclaw/no-tools",
                format!(
                    "openclaw shares MCP servers with every agent on the gateway, so {name} can't have its own tools"
                ),
            )
            .with_fix(format!(
                "remove tools from {name}, or move it to a provider that scopes tools per agent"
            )),
            &["tools"],
        );
    }
    // No OpenClaw tool name is verified yet, and a wrong one would let a deny through (§7.4), so
    // every right is an error. An MCP right needs one of the agent's tools, which are an error
    // here already (`openclaw/no-tools`, or the core's `right/missing-tool` without them).
    for right in agent.rights.allow.iter().filter(|r| is_builtin(r)) {
        push(
            Diagnostic::error(
                "openclaw/cant-allow",
                format!("escadre can't set {} on openclaw yet", show(right)),
            )
            .with_fix("remove it from allow; openclaw's own tool policy then decides"),
            &["rights", "allow"],
        );
    }
    for right in &agent.rights.ask {
        let right = show(right);
        push(
            Diagnostic::error(
                "openclaw/cant-ask",
                format!("openclaw can't ask before {right}"),
            )
            .with_fix(format!("move {right} to allow or deny")),
            &["rights", "ask"],
        );
    }
    for right in agent.rights.deny.iter().filter(|r| is_builtin(r)) {
        push(
            Diagnostic::error(
                "openclaw/cant-deny",
                format!("escadre can't deny {} on openclaw yet", show(right)),
            )
            .with_fix(format!(
                "remove it from deny, or move {name} to a provider that can deny it"
            )),
            &["rights", "deny"],
        );
    }
    if let Some(model) = agent.model.as_deref().filter(|m| !is_provider_model(m)) {
        push(
            Diagnostic::error(
                "openclaw/model-format",
                format!("openclaw needs a model like anthropic/claude-opus-4-6, not \"{model}\""),
            )
            .with_fix("use provider/model"),
            &["model"],
        );
    }
    if !agent.skills.is_empty() {
        push(
            Diagnostic::warning(
                "openclaw/experimental",
                "openclaw support for workspace skills is experimental",
            )
            .with_fix(format!("check that {name} lists its skills after apply")),
            &["skills"],
        );
    }
    found
}

fn is_builtin(right: &Right) -> bool {
    matches!(right, Right::Builtin(_))
}

/// A right as `escadre.yaml` writes it: `files.read`, `github.get_pull_request`, `github.*`.
fn show(right: &Right) -> String {
    match right {
        Right::Builtin(builtin) => builtin.as_str().to_string(),
        Right::Mcp { tool, name } => format!("{tool}.{name}"),
    }
}

/// `^[^\s/]+/\S+$`: OpenClaw's `provider/model` form.
fn is_provider_model(model: &str) -> bool {
    let Some((provider, name)) = model.split_once('/') else {
        return false;
    };
    !provider.is_empty()
        && !name.is_empty()
        && !provider.chars().any(char::is_whitespace)
        && !name.chars().any(char::is_whitespace)
}
