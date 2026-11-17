//! Dotenv files a provider shares with you and with the tool it configures, such as a Hermes
//! profile's `.env` (M5 spec §2). A lenient line scanner: it never fails, skips every line it
//! doesn't read as an assignment, and knows which lines sit in Escadre's managed blocks. Escadre's
//! own `.env` keeps the strict grammar of M4 spec §2.2.
//!
//! Values are for in-memory comparisons only: never put one in a message.

use crate::Secret;

/// One assignment: `[export ]NAME=value`, the name bare or in quotes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnvLine {
    /// 1-based.
    pub line: usize,
    pub name: String,
    /// The value is empty.
    pub empty: bool,
    /// `Some(name)` between `# BEGIN escadre:<name>` and `# END escadre:<name>`.
    pub block: Option<String>,
}

/// Every assignment in `text`, in file order.
pub fn scan(text: &str) -> Vec<EnvLine> {
    assignments(text)
        .map(|(line, name, value, block)| EnvLine {
            line,
            name: name.to_string(),
            empty: value.is_empty(),
            block: block.map(str::to_string),
        })
        .collect()
}

/// The value of the last assignment of `name` outside Escadre's blocks; `None` if there's none
/// or it's empty.
pub fn value(text: &str, name: &str) -> Option<Secret> {
    last_value(text, name, None)
}

/// The value of the last assignment of `name` inside Escadre's block `block`; `None` if there's
/// none or it's empty. A block name opened twice marks both copies, so this reads across them:
/// callers refuse a duplicated block first (`hermes/duplicate-block`).
pub fn value_in(text: &str, block: &str, name: &str) -> Option<Secret> {
    last_value(text, name, Some(block))
}

/// The value of the last assignment of `name` in `block` (`None`: outside every block), unless
/// it's empty.
fn last_value(text: &str, name: &str, block: Option<&str>) -> Option<Secret> {
    assignments(text)
        .filter(|(_, n, _, b)| *n == name && *b == block)
        .last()
        .map(|(_, _, value, _)| value)
        .filter(|value| !value.is_empty())
        .map(|value| Secret::new(value.to_string()))
}

/// `(line, name, value, block)` for each assignment.
fn assignments(text: &str) -> impl Iterator<Item = (usize, &str, &str, Option<&str>)> {
    let lines: Vec<&str> = text
        .split('\n')
        .map(|l| l.strip_suffix('\r').unwrap_or(l))
        .collect();
    let blocks = blocks(&lines);
    lines
        .into_iter()
        .zip(blocks)
        .enumerate()
        .filter_map(|(i, (line, block))| {
            let (name, raw) = assignment(line)?;
            Some((i + 1, name, value_of(raw), block))
        })
}

/// The block each line sits in. Only a BEGIN line closed by the END line of the same name makes a
/// block, so a broken marker never hides a line of yours.
fn blocks<'a>(lines: &[&'a str]) -> Vec<Option<&'a str>> {
    let marker = |line: &'a str, word: &str| {
        line.trim()
            .strip_prefix("# ")?
            .strip_prefix(word)?
            .strip_prefix(" escadre:")
            .filter(|name| !name.is_empty())
    };
    let mut owner = vec![None; lines.len()];
    let mut i = 0;
    while i < lines.len() {
        if let Some(name) = marker(lines[i], "BEGIN")
            && let Some(end) = (i + 1..lines.len()).find(|&j| marker(lines[j], "END") == Some(name))
        {
            owner[i + 1..end].fill(Some(name));
            i = end;
        }
        i += 1;
    }
    owner
}

/// `^\s*(export\s+)?(NAME|'NAME'|"NAME")\s*=\s*(.*)$`: the name and the raw value.
fn assignment(line: &str) -> Option<(&str, &str)> {
    let line = line.trim_start();
    if let Some(rest) = line.strip_prefix("export")
        && rest.starts_with(char::is_whitespace)
        && let Some(found) = name_and_value(rest.trim_start())
    {
        return Some(found);
    }
    name_and_value(line)
}

fn name_and_value(s: &str) -> Option<(&str, &str)> {
    let (name, rest) = match s.chars().next()? {
        quote @ ('\'' | '"') => {
            let inner = &s[1..];
            let end = inner.find(quote)?;
            (&inner[..end], &inner[end + 1..])
        }
        _ => {
            let end = s
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .unwrap_or(s.len());
            (&s[..end], &s[end..])
        }
    };
    let valid = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return None;
    }
    let raw = rest.trim_start().strip_prefix('=')?;
    Some((name, raw.trim_start()))
}

/// A quoted value up to its closing quote (the rest of the line if there's none, no escapes);
/// otherwise up to a `#` that follows a blank, trimmed.
fn value_of(raw: &str) -> &str {
    if let Some(quote @ ('\'' | '"')) = raw.chars().next() {
        let inner = &raw[1..];
        return inner.find(quote).map_or(inner, |end| &inner[..end]);
    }
    let mut end = raw.len();
    let mut after_blank = false;
    for (i, c) in raw.char_indices() {
        if c == '#' && after_blank {
            end = i;
            break;
        }
        after_blank = c.is_whitespace();
    }
    raw[..end].trim()
}
