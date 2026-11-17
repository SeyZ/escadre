//! What Gemini CLI can enforce of an agent's rights (M8 spec §4.4). Its policy engine decides
//! tool by tool, but its workspace tier doesn't work yet, so Escadre has only the approval mode
//! and each server's `excludeTools`. Every other right is a `check` error.

use escadre_provider::kit::diagnostics::{self, agent_path};
use escadre_provider::kit::rights::{Level, bypassed, level, text, unlisted};
use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, Right, Rights};

use crate::NAME;

/// `general.defaultApprovalMode`: `auto_edit` when `files.write` is allowed, else `default`,
/// which asks before edits.
pub fn approval_mode(rights: &Rights) -> &'static str {
    match level(rights, &Right::Builtin(BuiltinRight::FilesWrite)) {
        Level::Allow => "auto_edit",
        _ => "default",
    }
}

/// Whether `tool`'s server is written at all: a `<tool>.*` deny leaves it out.
pub fn kept(rights: &Rights, tool: &str) -> bool {
    let all = Right::Mcp {
        tool: tool.into(),
        name: "*".into(),
    };
    level(rights, &all) != Level::Deny
}

/// The tools of `tool`'s server the agent denies by name, in rights order: its `excludeTools`.
pub fn excluded(rights: &Rights, tool: &str) -> Vec<String> {
    rights
        .deny
        .iter()
        .filter_map(|right| match right {
            Right::Mcp { tool: t, name } if t == tool && name != "*" => Some(name.clone()),
            _ => None,
        })
        .collect()
}

/// What §4.4's table does with a listed right.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Cell {
    /// The approval mode or an `excludeTools` entry enforces it.
    Written,
    /// Allowing `files.read`: nothing is written, and Gemini CLI's built-in policy decides.
    Experimental,
    /// `gemini-cli/cant-allow`, `cant-ask` or `cant-deny`.
    Rejected,
}

fn cell(right: &Right, at: Level) -> Cell {
    match (right, at) {
        (Right::Builtin(BuiltinRight::FilesRead), Level::Allow) => Cell::Experimental,
        (Right::Builtin(BuiltinRight::FilesWrite), Level::Allow | Level::Ask) => Cell::Written,
        (Right::Mcp { .. }, Level::Deny) => Cell::Written,
        _ => Cell::Rejected,
    }
}

/// Each listed right's diagnostic in rights order (allow, ask, deny), then the unlisted rights
/// Gemini CLI's default mode may not ask before, then the shell bypass.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let rights = &agent.rights;
    let mut found = Vec::new();
    for (list, at) in [
        (&rights.allow, Level::Allow),
        (&rights.ask, Level::Ask),
        (&rights.deny, Level::Deny),
    ] {
        for right in list {
            match cell(right, at) {
                Cell::Written => {}
                Cell::Experimental => found.push(diagnostics::experimental(
                    NAME,
                    name,
                    "allowing files.read, which relies on Gemini CLI's built-in policy,",
                    &format!(
                        "check that {name} reads files without asking after apply, or remove files.read from allow"
                    ),
                    agent_path(name, &["rights", "allow"]),
                )),
                Cell::Rejected => found.push(rejected(name, right, at)),
            }
        }
    }
    // Unlisted files.read writes nothing and unlisted files.write is `default` mode, which asks.
    let unverified: Vec<Right> = unlisted(agent)
        .into_iter()
        .filter(|right| {
            !matches!(
                right,
                Right::Builtin(BuiltinRight::FilesRead | BuiltinRight::FilesWrite)
            )
        })
        .collect();
    if !unverified.is_empty() {
        found.push(diagnostics::unlisted_unverified(NAME, name, &unverified));
    }
    // Only a rule Gemini CLI enforces can be got around; a rejected one binds nothing.
    let enforced: Vec<Right> = bypassed(rights)
        .into_iter()
        .filter(|right| cell(right, level(rights, right)) == Cell::Written)
        .collect();
    let shell = level(rights, &Right::Builtin(BuiltinRight::Shell));
    if !enforced.is_empty() && !matches!(shell, Level::Ask | Level::Deny) {
        // Neither denying shell nor asking before it works on gemini-cli, so the fix moves the
        // agent, as on pi.
        found.push(diagnostics::shell_bypass(
            NAME,
            name,
            &enforced,
            &format!("move {name} to a provider that can deny shell or ask before it"),
        ));
    }
    found
}

/// `gemini-cli/cant-allow`, `cant-ask` or `cant-deny` for `right`, listed at `at`.
fn rejected(agent: &str, right: &Right, at: Level) -> Diagnostic {
    let right_text = text(right);
    let (code, message, fix) = match at {
        Level::Allow => (
            "cant-allow",
            format!("escadre can't allow {right_text} on gemini-cli yet"),
            "remove it from allow; gemini-cli then uses its default approval mode".to_string(),
        ),
        Level::Ask => (
            "cant-ask",
            format!("escadre can't make gemini-cli ask before {right_text} yet"),
            "remove it from ask; gemini-cli then uses its default approval mode".to_string(),
        ),
        _ => (
            "cant-deny",
            format!("escadre can't deny {right_text} on gemini-cli yet"),
            match right {
                Right::Builtin(BuiltinRight::FilesWrite) => format!(
                    "move files.write to ask, or move {agent} to a provider that can deny it"
                ),
                _ => format!("remove it from deny, or move {agent} to a provider that can deny it"),
            },
        ),
    };
    let list: Vec<&str> = std::iter::once("rights").chain(at.list()).collect();
    Diagnostic::error(format!("{NAME}/{code}"), message)
        .with_fix(fix)
        .with_agent(agent)
        .with_path(agent_path(agent, &list))
}
