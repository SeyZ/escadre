//! The files Escadre writes in an agent's workspace.

use crate::kit::import::HEADER;

/// The instruction file for `role` (M1 §6): the header, an empty line, the role without trailing
/// `\n`s, then one `\n`.
pub fn instruction(role: &str) -> String {
    format!("{HEADER}\n\n{}\n", role.trim_end_matches('\n'))
}
