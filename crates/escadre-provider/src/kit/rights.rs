//! Rights as `escadre.yaml` writes them.

use crate::Right;

/// A right's canonical text: `files.read`, `github.get_pull_request`, `github.*`.
pub fn text(right: &Right) -> String {
    match right {
        Right::Builtin(builtin) => builtin.as_str().to_string(),
        Right::Mcp { tool, name } => format!("{tool}.{name}"),
    }
}
