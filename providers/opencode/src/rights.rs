//! The top-level `permission` object (M8 spec §6.4). OpenCode applies the last rule that
//! matches, and every agent starts from these rules, so Escadre writes the built-in keys,
//! `codesearch` and `task` first, then each server's `<tool>_*` before its per-tool keys.

use escadre_provider::kit::diagnostics::shell_bypass;
use escadre_provider::kit::grammar::{is_mcp_tool_name, is_tool_name};
use escadre_provider::kit::rights::{Level, bypassed, level};
use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, Right, Rights};

use crate::NAME;
use crate::tools::OWN_KEYS;

/// A key of `permission` and its level.
pub type Rule = (String, Level);

/// The keys a listed `files.read` writes.
pub const READ_KEYS: [&str; 5] = ["read", "glob", "grep", "list", "lsp"];

/// The keys of `permission` that aren't a server's, in §6.4's order.
pub const BUILTIN_KEYS: [&str; 11] = [
    "bash",
    "read",
    "glob",
    "grep",
    "list",
    "lsp",
    "edit",
    "webfetch",
    "websearch",
    "codesearch",
    "task",
];

/// What a key of `permission` is to Escadre.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'a> {
    /// One of [`BUILTIN_KEYS`].
    Builtin,
    /// `<tool>_<name>`, split at the first `_`, as render writes it: `tool` an M1 tool name and
    /// `name` `*` or an M1 right name, which holds no wildcard.
    Server { tool: &'a str, name: &'a str },
    /// Anything else: OpenCode's own keys, and patterns or names Escadre never writes.
    Other,
}

/// What `key` is. OpenCode matches keys as wildcards (`*` and `?`), so a key holding one
/// anywhere but a final `_*` is a pattern, never a server's.
pub fn key(key: &str) -> Key<'_> {
    if BUILTIN_KEYS.contains(&key) {
        return Key::Builtin;
    }
    match key.split_once('_') {
        Some((tool, name))
            if !OWN_KEYS.contains(&key)
                && is_tool_name(tool)
                && (name == "*" || is_mcp_tool_name(name)) =>
        {
            Key::Server { tool, name }
        }
        _ => Key::Other,
    }
}

/// Every rule, in §6.4's order.
pub fn rules(agent: &AgentSpec) -> Vec<Rule> {
    let rights = &agent.rights;
    let builtin = |right| level(rights, &Right::Builtin(right));
    // What each built-in writes: nothing when allowed, its level when listed, and the
    // unlisted column otherwise.
    let written = |right, unlisted: Option<Level>| match builtin(right) {
        Level::Allow => None,
        Level::Unlisted => unlisted,
        listed => Some(listed),
    };
    let shell = written(BuiltinRight::Shell, Some(Level::Ask));
    let read = written(BuiltinRight::FilesRead, None);
    let search = written(BuiltinRight::WebSearch, Some(Level::Deny));
    // Whatever `codesearch` reaches is covered by the stricter of the two.
    let codesearch = match (read, search) {
        (Some(a), Some(b)) => Some(if b > a { b } else { a }),
        (one, other) => one.or(other),
    };
    let mut keys = vec![("bash", shell)];
    keys.extend(READ_KEYS.map(|key| (key, read)));
    keys.extend([
        ("edit", written(BuiltinRight::FilesWrite, Some(Level::Ask))),
        (
            "webfetch",
            written(BuiltinRight::WebFetch, Some(Level::Ask)),
        ),
        ("websearch", search),
        ("codesearch", codesearch),
    ]);
    let mut rules: Vec<Rule> = keys
        .into_iter()
        .filter_map(|(key, level)| Some((key.to_string(), level?)))
        .collect();
    let servers: Vec<Rule> = agent
        .tools
        .iter()
        .flat_map(|tool| server_rules(rights, tool.name()))
        .collect();
    // Subagents' own rules could come after Escadre's, so they're off whenever there's a rule.
    if rules
        .iter()
        .chain(&servers)
        .any(|(_, level)| matches!(level, Level::Ask | Level::Deny))
    {
        rules.push(("task".into(), Level::Deny));
    }
    rules.extend(servers);
    rules
}

/// Whether `permission` holds an `ask` or a `deny`: the agent "has rules" (§6.8).
pub fn has_rules(agent: &AgentSpec) -> bool {
    rules(agent)
        .iter()
        .any(|(_, level)| matches!(level, Level::Ask | Level::Deny))
}

/// `<tool>_*`, then the tool's own rights in rights order (allow, ask, deny). An allowed tool
/// is written only after a stricter `<tool>_*`, so no rule ever allows by wildcard.
pub fn server_rules(rights: &Rights, tool: &str) -> Vec<Rule> {
    let server = level(rights, &wildcard(tool));
    let mut rules = Vec::new();
    match server {
        Level::Allow => {}
        Level::Unlisted => rules.push((format!("{tool}_*"), Level::Ask)),
        listed => rules.push((format!("{tool}_*"), listed)),
    }
    for (list, at) in [
        (&rights.allow, Level::Allow),
        (&rights.ask, Level::Ask),
        (&rights.deny, Level::Deny),
    ] {
        if at == Level::Allow && server == Level::Allow {
            continue;
        }
        rules.extend(own(list, tool).map(|name| (format!("{tool}_{name}"), at)));
    }
    rules
}

/// Whether `tool`'s server goes in `mcp`: unless its `<tool>.*` is denied and none of its
/// tools is allowed or asked.
pub fn keeps(rights: &Rights, tool: &str) -> bool {
    level(rights, &wildcard(tool)) != Level::Deny
        || own(&rights.allow, tool)
            .chain(own(&rights.ask, tool))
            .next()
            .is_some()
}

/// §2.3's shell bypass: shell commands run without asking only while `shell` is allowed, since
/// OpenCode asks before them when it's unlisted.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let rights = &agent.rights;
    let around = bypassed(rights);
    if level(rights, &Right::Builtin(BuiltinRight::Shell)) != Level::Allow || around.is_empty() {
        return Vec::new();
    }
    vec![shell_bypass(
        NAME,
        &agent.name,
        &around,
        "deny shell, or ask before it",
    )]
}

fn wildcard(tool: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: "*".into(),
    }
}

/// The names of `tool`'s own rights in `list`, `*` aside, in list order.
fn own<'a>(list: &'a [Right], tool: &'a str) -> impl Iterator<Item = &'a str> {
    list.iter().filter_map(move |right| match right {
        Right::Mcp { tool: t, name } if t == tool && name != "*" => Some(name.as_str()),
        _ => None,
    })
}
