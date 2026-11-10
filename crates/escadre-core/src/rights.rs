use escadre_provider::{BuiltinRight, Right};

use crate::grammar::{RESERVED_TOOL_NAMES, is_name};

/// Built-ins first, then `<tool>.<name>`: `<tool>` a valid, non-reserved tool name, `<name>`
/// matching `[A-Za-z0-9_-]+` or `*`.
pub fn parse_right(s: &str) -> Option<Right> {
    if let Some(builtin) = BuiltinRight::from_name(s) {
        return Some(Right::Builtin(builtin));
    }
    let (tool, name) = s.split_once('.')?;
    let name_ok = name == "*"
        || (!name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-'));
    (is_name(tool) && !RESERVED_TOOL_NAMES.contains(&tool) && name_ok).then(|| Right::Mcp {
        tool: tool.to_string(),
        name: name.to_string(),
    })
}

/// The canonical string, as written in `escadre.yaml`.
pub fn format_right(right: &Right) -> String {
    match right {
        Right::Builtin(builtin) => builtin.as_str().to_string(),
        Right::Mcp { tool, name } => format!("{tool}.{name}"),
    }
}
