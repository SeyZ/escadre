//! M1's and M4's small grammars, shared by the core and every provider, without a regex engine.

use std::collections::BTreeMap;

use crate::Secret;

/// Tool names that would clash with built-in rights.
pub const RESERVED_TOOL_NAMES: [&str; 3] = ["shell", "files", "web"];

/// `^[a-z][a-z0-9-]{0,62}$`: agent, tool, channel and provider names.
pub fn is_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// A tool name M1 accepts: a name, and not a built-in right's prefix.
pub fn is_tool_name(name: &str) -> bool {
    is_name(name) && !RESERVED_TOOL_NAMES.contains(&name)
}

/// `^[A-Za-z0-9_-]+$`: the `<name>` of a right `<tool>.<name>` that names one MCP tool.
pub fn is_mcp_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// `^[A-Z_][A-Z0-9_]*$`: the `NAME` in `${NAME}`.
pub fn is_variable_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && (bytes[0].is_ascii_uppercase() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

/// The inside of the first closed `${...}` in `value`, whatever it holds.
pub fn first_variable(value: &str) -> Option<&str> {
    let start = value.find("${")? + 2;
    let end = value[start..].find('}')? + start;
    Some(&value[start..end])
}

/// The name in each well-formed `${NAME}` of `value`, in order.
pub fn variables_in(value: &str) -> Vec<&str> {
    references(value)
        .into_iter()
        .filter(|name| is_variable_name(name))
        .collect()
}

/// The inside of every closed `${...}` in `value`, in order, valid name or not.
pub fn references(value: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        names.push(&after[..end]);
        rest = &after[end + 1..];
    }
    names
}

/// `value` with each closed `${NAME}` replaced by `vars[NAME]` (its value, or its placeholder),
/// and kept as written when `vars` doesn't hold it: how a provider that materializes values
/// (`hermes`, `kimi`) writes them in. The text a value brings in is never read again.
pub fn fill(value: &str, vars: &BTreeMap<String, Secret>) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        out.push_str(&rest[..start]);
        match vars.get(&after[..end]) {
            Some(secret) => out.push_str(secret.expose()),
            None => out.push_str(&rest[start..start + end + 3]),
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    out
}

/// `first`, then at least six uppercase letters or digits.
fn is_slack_id(id: &str, first: &[u8]) -> bool {
    let bytes = id.as_bytes();
    bytes.len() >= 7
        && first.contains(&bytes[0])
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// `^[CG][A-Z0-9]{6,}$`: a Slack channel ID.
pub fn is_slack_channel(id: &str) -> bool {
    is_slack_id(id, b"CG")
}

/// `^[UW][A-Z0-9]{6,}$`: a Slack member ID.
pub fn is_slack_user(id: &str) -> bool {
    is_slack_id(id, b"UW")
}

/// `^-?[1-9][0-9]{0,18}$`: a Telegram chat ID.
pub fn is_telegram_chat(id: &str) -> bool {
    is_telegram_user(id.strip_prefix('-').unwrap_or(id))
}

/// `^[1-9][0-9]{0,18}$`: a Telegram user ID.
pub fn is_telegram_user(id: &str) -> bool {
    let bytes = id.as_bytes();
    (1..=19).contains(&bytes.len())
        && (b'1'..=b'9').contains(&bytes[0])
        && bytes.iter().all(u8::is_ascii_digit)
}
