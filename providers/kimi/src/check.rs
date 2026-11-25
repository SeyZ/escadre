//! `check` (M8 spec §8.6, §8.7): §8.7's rows in its table's order, §2.7's shared rows first. No
//! I/O.

use escadre_provider::kit::diagnostics::{
    agent_path, experimental, needs_workspace, no_budget, no_model,
};
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::kit::skills::{self, NameRule, front_matter, skill_md};
use escadre_provider::{AgentSpec, Diagnostic, PathSegment};

use crate::agent_file::{is_kimi_name, label};
use crate::{rights, tools};

pub(crate) fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let mut found = Vec::new();
    if agent.workspace.is_none() {
        found.push(needs_workspace("kimi", name));
    }
    if agent.budget.is_some() {
        found.push(no_budget("kimi", name));
    }
    if agent.model.is_some() {
        found.push(no_model("kimi", name, "kimi", Some("kimi --model <alias>")));
    }
    found.extend(skill_rows(agent));
    found.extend(rights::bypass(agent));
    found.extend(rights::cant_ask(agent));
    found.extend(rights::long_denies(agent));
    if !is_kimi_name(name) {
        found.push(
            Diagnostic::error(
                "kimi/agent-name",
                format!(
                    "kimi needs agent names without consecutive or trailing dashes, so it can't use \"{name}\""
                ),
            )
            .with_fix("rename this agent")
            .with_agent(name)
            .with_path(agent_path(name, &[])),
        );
    }
    if agent.role.trim().is_empty() {
        let role = match agent.sources.role.as_str() {
            "" => format!("./roles/{name}.md"),
            written => written.to_string(),
        };
        found.push(
            Diagnostic::error(
                "kimi/empty-role",
                format!("kimi needs a non-empty system prompt, and {role} is empty"),
            )
            .with_fix("write the agent's instructions in it")
            .with_agent(name)
            .with_path(agent_path(name, &["role"])),
        );
    }
    let workspace = agent
        .sources
        .workspace
        .clone()
        .or_else(|| agent.workspace.clone())
        .unwrap_or_else(|| format!("./agents/{name}"));
    found.push(experimental(
        "kimi",
        name,
        "agents started with kimi --agent-file",
        &format!(
            "start {name} in {workspace} with kimi --agent-file {}; plain kimi doesn't load its rights",
            label(name)
        ),
        agent_path(name, &[]),
    ));
    found.extend(rights::odd_names(agent));
    found.extend(tools::check(agent));
    if !agent.skills.is_empty() {
        found.push(experimental(
            "kimi",
            name,
            "project skills in .kimi-code/skills",
            &format!("check that kimi lists {name}'s skills after apply"),
            agent_path(name, &["skills"]),
        ));
    }
    found
}

/// §2.7's `kimi/skill-front-matter` rows without the folder-name rule, and §8.7's `type` row,
/// each skill's rows together in skills order.
fn skill_rows(agent: &AgentSpec) -> Vec<Diagnostic> {
    let mut rows = skills::check("kimi", agent, NameRule::Any);
    for (i, skill) in agent.skills.iter().enumerate() {
        let Ok(front) = front_matter(skill) else {
            continue;
        };
        let Some((_, kind)) = front.other.iter().rev().find(|(key, _)| key == "type") else {
            continue;
        };
        if matches!(kind.as_str(), "prompt" | "inline" | "flow") {
            continue;
        }
        let mut path = agent_path(&agent.name, &["skills"]);
        path.push(PathSegment::Index(i));
        // DECISIONS 80: the value comes from the skill's own file, so it's quoted only when it
        // doesn't look like a secret, and as a JSON string.
        let md = skill_md(agent, i);
        let (message, fix) = match looks_secret(kind) {
            true => (
                format!("{md} has a type kimi doesn't accept {NOT_SHOWN}"),
                "use prompt, inline or flow, or remove type",
            ),
            false => (
                format!(
                    "{md} has type {}, and kimi accepts prompt, inline or flow",
                    serde_json::Value::from(kind.as_str())
                ),
                "use one of those, or remove type",
            ),
        };
        rows.push(
            Diagnostic::error("kimi/skill-front-matter", message)
                .with_fix(fix)
                .with_agent(&agent.name)
                .with_path(path),
        );
    }
    // Stable, so each skill keeps the kit's rows first.
    rows.sort_by_key(|row| match row.path.get(3) {
        Some(PathSegment::Index(i)) => *i,
        _ => usize::MAX,
    });
    rows
}
