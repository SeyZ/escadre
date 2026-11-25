//! An agent's rights as every M8 provider reads them (M8 spec §2.3): the list each right is in,
//! how strict that is, and the rights an agent leaves unlisted.

use std::cmp::Ordering;

use crate::{AgentSpec, BuiltinRight, Right, Rights};

/// Where an agent lists a right.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Level {
    Allow,
    Ask,
    Deny,
    Unlisted,
}

impl Level {
    /// The list the right is in: `allow`, `ask` or `deny`. `None` when it's unlisted.
    pub fn list(self) -> Option<&'static str> {
        match self {
            Level::Allow => Some("allow"),
            Level::Ask => Some("ask"),
            Level::Deny => Some("deny"),
            Level::Unlisted => None,
        }
    }
}

/// Strictness: `allow` < `ask` < `deny`. `Unlisted` compares only with itself, since what it
/// means depends on the provider.
impl PartialOrd for Level {
    fn partial_cmp(&self, other: &Level) -> Option<Ordering> {
        let rank = |level: &Level| match level {
            Level::Allow => Some(0),
            Level::Ask => Some(1),
            Level::Deny => Some(2),
            Level::Unlisted => None,
        };
        match (rank(self), rank(other)) {
            (Some(a), Some(b)) => Some(a.cmp(&b)),
            _ if self == other => Some(Ordering::Equal),
            _ => None,
        }
    }
}

pub fn level(rights: &Rights, right: &Right) -> Level {
    if rights.allow.contains(right) {
        Level::Allow
    } else if rights.ask.contains(right) {
        Level::Ask
    } else if rights.deny.contains(right) {
        Level::Deny
    } else {
        Level::Unlisted
    }
}

/// The level that applies to `right`: an unlisted per-tool right follows its server's
/// `<tool>.*`.
pub fn effective(rights: &Rights, right: &Right) -> Level {
    match (level(rights, right), right) {
        (Level::Unlisted, Right::Mcp { tool, name }) if name != "*" => level(
            rights,
            &Right::Mcp {
                tool: tool.clone(),
                name: "*".into(),
            },
        ),
        (found, _) => found,
    }
}

/// The right as `escadre.yaml` writes it: `shell`, `github.*`, `github.get_pull_request`.
pub fn text(right: &Right) -> String {
    match right {
        Right::Builtin(b) => b.as_str().to_string(),
        Right::Mcp { tool, name } => format!("{tool}.{name}"),
    }
}

/// The rights `agent` leaves unlisted: the built-ins in no list, in `BuiltinRight::ALL` order,
/// then for each tool in agent order its `<tool>.*` when that isn't listed. A per-tool right is
/// never in it: unlisted, it follows its server's `<tool>.*`.
pub fn unlisted(agent: &AgentSpec) -> Vec<Right> {
    let builtins = BuiltinRight::ALL.into_iter().map(Right::Builtin);
    let servers = agent.tools.iter().map(|tool| Right::Mcp {
        tool: tool.name().to_string(),
        name: "*".into(),
    });
    builtins
        .chain(servers)
        .filter(|right| level(&agent.rights, right) == Level::Unlisted)
        .collect()
}

/// The listed `files.read`, `files.write`, `web.fetch` and `web.search` at `ask` or `deny`, in
/// built-in order: what shell commands can get around (§2.3 "Shell bypass").
pub fn bypassed(rights: &Rights) -> Vec<Right> {
    BuiltinRight::ALL
        .into_iter()
        .filter(|b| *b != BuiltinRight::Shell)
        .map(Right::Builtin)
        .filter(|right| matches!(level(rights, right), Level::Ask | Level::Deny))
        .collect()
}
