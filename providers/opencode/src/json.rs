//! OpenCode's config files as `serde_json` values: plain JSON, or JSON5 for JSONC (M8 spec §2.5),
//! read through the kit's position reader (R15), so a file that doesn't parse gives its line and
//! column in characters, never its text.

use escadre_provider::kit::json_keys::{Syntax, value_at};
use serde_json::{Map, Value};

/// Where a file stops parsing: a 1-based line and column.
pub type Position = (usize, usize);

/// The top-level object of `text`, `{}` when it holds only whitespace. A top level that isn't an
/// object doesn't parse, at its first character.
pub fn parse(text: &str, syntax: Syntax) -> Result<Map<String, Value>, Position> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    match value_at(text, syntax)? {
        Value::Object(doc) => Ok(doc),
        _ => Err(first_character(text)),
    }
}

/// Where the first character of `text` that isn't whitespace is.
fn first_character(text: &str) -> Position {
    let (mut line, mut column) = (1, 1);
    for c in text.chars().take_while(|c| c.is_whitespace()) {
        if c == '\n' {
            (line, column) = (line + 1, 1);
        } else {
            column += 1;
        }
    }
    (line, column)
}
