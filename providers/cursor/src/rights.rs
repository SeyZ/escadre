//! What Cursor's CLI can enforce of an agent's rights (M8 spec §5.4, §5.7), and the rules
//! `W/.cursor/cli.json` holds for them (§5.3). Cursor has `allow` and `deny` lists only and
//! "Deny rules take precedence over allow rules", so an `ask` is written as no rule, which asks
//! in allowlist mode (`inspect` requires that mode). Anything else Cursor can't enforce is a
//! `check` error.

use escadre_provider::kit::diagnostics::{self, agent_path};
use escadre_provider::kit::rights::{Level, bypassed, level, text, unlisted};
use escadre_provider::kit::workspace;
use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, Right, Rights};
use serde_json::json;

use crate::NAME;

/// The allow rule derived from "Globs support `**`, `*`, and `?`" for a built-in right no
/// example shows: allow-only, with a `cursor/experimental` warning (§2.1, §5.10).
fn derived(right: BuiltinRight) -> Option<&'static str> {
    match right {
        BuiltinRight::Shell => Some("Shell(*)"),
        BuiltinRight::FilesRead => Some("Read(**)"),
        BuiltinRight::FilesWrite => Some("Write(**)"),
        BuiltinRight::WebFetch | BuiltinRight::WebSearch => None,
    }
}

/// The level of `<tool>.*`.
pub(crate) fn server_level(rights: &Rights, tool: &str) -> Level {
    let all = Right::Mcp {
        tool: tool.to_string(),
        name: "*".into(),
    };
    level(rights, &all)
}

/// The rule `right` turns into in the `allow` list, or in `deny` when `deny` is set. `None` for
/// a right Cursor can't write there (a `check` error).
pub(crate) fn rule(right: &Right, deny: bool) -> Option<String> {
    match right {
        // "every domain".
        Right::Builtin(BuiltinRight::WebFetch) => Some("WebFetch(*)".into()),
        Right::Builtin(b) if !deny => derived(*b).map(String::from),
        Right::Builtin(_) => None,
        Right::Mcp { tool, name } => Some(format!("Mcp({tool}:{name})")),
    }
}

/// Whether a denied `right` is written as a deny rule in `cli.json` (`check` rejects the others).
pub(crate) fn writes_deny(right: &Right) -> bool {
    rule(right, true).is_some()
}

/// The rules of one list: built-ins in the order `shell`, `files.read`, `files.write`,
/// `web.fetch`, then MCP rules in rights order.
pub(crate) fn rules(list: &[Right], deny: bool) -> Vec<String> {
    let builtins = BuiltinRight::ALL
        .into_iter()
        .map(Right::Builtin)
        .filter(|right| list.contains(right));
    let mcp = list
        .iter()
        .filter(|right| matches!(right, Right::Mcp { .. }))
        .cloned();
    builtins
        .chain(mcp)
        .filter_map(|right| rule(&right, deny))
        .collect()
}

/// `W/.cursor/cli.json`: both arrays always present, even empty.
pub fn cli_json(rights: &Rights) -> String {
    workspace::json(&json!({
        "permissions": {
            "allow": rules(&rights.allow, false),
            "deny": rules(&rights.deny, true),
        }
    }))
}

/// §5.4's error and warning cells, walking `allow`, `ask` and `deny` in order, then the unlisted
/// rights Cursor may not ask before, then shell bypass.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let rights = &agent.rights;
    let error = |code: &str, message: String, fix: String, list: &str| {
        Diagnostic::error(format!("{NAME}/{code}"), message)
            .with_fix(fix)
            .with_agent(name)
            .with_path(agent_path(name, &["rights", list]))
    };
    let mut found = Vec::new();
    for right in &rights.allow {
        match right {
            Right::Builtin(BuiltinRight::WebSearch) => found.push(error(
                "cant-allow",
                "escadre can't allow web.search on cursor yet".into(),
                "remove it from allow".into(),
                "allow",
            )),
            Right::Builtin(b) => found.extend(derived(*b).map(|rule| {
                diagnostics::experimental(
                    NAME,
                    name,
                    &format!("allowing {} with {rule}", b.as_str()),
                    "check after apply that agent runs it without asking, or remove it from allow",
                    agent_path(name, &["rights", "allow"]),
                )
            })),
            Right::Mcp { .. } => found.extend(tool_override(agent, right, Level::Allow)),
        }
    }
    for right in &rights.ask {
        let r = text(right);
        // Whether allowlist mode asks before file edits and web searches isn't documented.
        let fix = match right {
            Right::Builtin(BuiltinRight::FilesRead | BuiltinRight::FilesWrite) => {
                format!("move {r} to allow, or remove it from ask")
            }
            Right::Builtin(BuiltinRight::WebSearch) => "remove it from ask".into(),
            Right::Builtin(_) => continue,
            Right::Mcp { .. } => {
                found.extend(tool_override(agent, right, Level::Ask));
                continue;
            }
        };
        found.push(error(
            "cant-ask",
            format!("escadre can't make cursor ask before {r} yet"),
            fix,
            "ask",
        ));
    }
    for right in &rights.deny {
        match right {
            // A catch-all deny needs a verified form: only these two have one.
            Right::Builtin(BuiltinRight::WebFetch) | Right::Mcp { .. } => {}
            Right::Builtin(b) => found.push(error(
                "cant-deny",
                format!("escadre can't deny {} on cursor yet", b.as_str()),
                format!("remove it from deny, or move {name} to a provider that can deny it"),
                "deny",
            )),
        }
    }
    // Unlisted, both are written as no rule, and whether allowlist mode asks before them isn't
    // documented. Unlisted `shell`, `web.fetch` and MCP tools ask in allowlist mode, and an
    // unlisted `files.read` is allowed, as the baseline has it.
    let unverified: Vec<Right> = unlisted(agent)
        .into_iter()
        .filter(|right| {
            matches!(
                right,
                Right::Builtin(BuiltinRight::FilesWrite | BuiltinRight::WebSearch)
            )
        })
        .collect();
    if !unverified.is_empty() {
        found.push(diagnostics::unlisted_unverified(NAME, name, &unverified));
    }
    // Only an allowed shell runs commands without asking: unlisted or asked, it's no rule.
    let around = bypassed(rights);
    if level(rights, &Right::Builtin(BuiltinRight::Shell)) == Level::Allow && !around.is_empty() {
        found.push(diagnostics::shell_bypass(
            NAME,
            name,
            &around,
            "ask before shell",
        ));
    }
    found
}

/// `cursor/tool-override` for a per-tool right at `at` that its server's `<tool>.*` overrides:
/// Cursor applies the strictest matching rule, and an `ask` is no rule, so `Mcp(<tool>:*)` in
/// `allow` still allows it.
fn tool_override(agent: &AgentSpec, right: &Right, at: Level) -> Option<Diagnostic> {
    let Right::Mcp { tool, name } = right else {
        return None;
    };
    if name == "*" {
        return None;
    }
    let server = server_level(&agent.rights, tool);
    let agent = agent.name.as_str();
    match (at, server) {
        (Level::Allow | Level::Ask, Level::Deny) => {
            Some(diagnostics::tool_override(NAME, agent, right, at, server))
        }
        (Level::Ask, Level::Allow) => Some(
            Diagnostic::error(
                format!("{NAME}/tool-override"),
                format!(
                    "cursor writes ask as no rule, so {} can't be asked while {tool}.* is allowed",
                    text(right)
                ),
            )
            .with_fix(format!(
                "list {tool}'s tools one by one instead of {tool}.*"
            ))
            .with_agent(agent)
            .with_path(agent_path(agent, &["rights", "ask"])),
        ),
        _ => None,
    }
}
