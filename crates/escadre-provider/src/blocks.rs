//! Managed blocks: the part of a shared file Escadre owns, between a `BEGIN escadre:<name>` and an
//! `END escadre:<name>` comment line. Everything else in the file stays yours.

use crate::{Error, Result};

/// How a file format writes a comment, e.g. `#` for TOML and YAML.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlockSyntax {
    pub comment: &'static str,
}

/// The id of block `name` in the file at `path`: `file:<path>#escadre:<name>`.
pub fn block_id(path: &str, name: &str) -> String {
    format!("file:{path}#escadre:{name}")
}

/// The path and block name of a block id, `None` for any other id.
pub fn split_block_id(id: &str) -> Option<(&str, &str)> {
    id.strip_prefix("file:")?
        .rsplit_once("#escadre:")
        .filter(|(_, name)| !name.is_empty())
}

/// Byte offsets of a block in its file.
struct Span {
    /// Start of the BEGIN line.
    start: usize,
    /// Start of the content, right after the BEGIN line.
    inner: usize,
    /// Start of the END line.
    inner_end: usize,
    /// Right after the END line and its newline.
    end: usize,
}

fn find(text: &str, name: &str, syntax: &BlockSyntax) -> Result<Option<Span>> {
    let begin = format!("{} BEGIN escadre:{name}", syntax.comment);
    let end = format!("{} END escadre:{name}", syntax.comment);
    let mut offset = 0;
    let mut open = None;
    for line in text.split_inclusive('\n') {
        let next = offset + line.len();
        match open {
            None if line.trim() == begin => open = Some((offset, next)),
            Some((start, inner)) if line.trim() == end => {
                return Ok(Some(Span {
                    start,
                    inner,
                    inner_end: offset,
                    end: next,
                }));
            }
            _ => {}
        }
        offset = next;
    }
    match open {
        Some(_) => Err(Error::Message(format!(
            "{name} block in this file has no END line"
        ))),
        None => Ok(None),
    }
}

/// The text between the markers of block `name`, `None` when the file or the block is missing.
pub fn read_block(text: Option<&str>, name: &str, syntax: &BlockSyntax) -> Result<Option<String>> {
    let Some(text) = text else { return Ok(None) };
    Ok(find(text, name, syntax)?.map(|span| text[span.inner..span.inner_end].to_string()))
}

/// `text` with block `name` holding `content`: replaced in place, or appended after one blank line.
pub fn write_block(
    text: Option<&str>,
    name: &str,
    content: &str,
    syntax: &BlockSyntax,
) -> Result<String> {
    let c = syntax.comment;
    let newline = if content.is_empty() || content.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    let block = format!("{c} BEGIN escadre:{name}\n{content}{newline}{c} END escadre:{name}\n");
    let text = match text {
        None | Some("") => return Ok(block),
        Some(text) => text,
    };
    if let Some(span) = find(text, name, syntax)? {
        return Ok(format!(
            "{}{block}{}",
            &text[..span.start],
            &text[span.end..]
        ));
    }
    let mut out = text.to_string();
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out.push('\n');
    out.push_str(&block);
    Ok(out)
}

/// `text` without block `name` and the blank line right before it. `None` when only whitespace
/// would be left, so the caller removes the file.
pub fn remove_block(
    text: Option<&str>,
    name: &str,
    syntax: &BlockSyntax,
) -> Result<Option<String>> {
    let Some(text) = text else { return Ok(None) };
    let Some(span) = find(text, name, syntax)? else {
        return Ok(Some(text.to_string()));
    };
    let mut before = &text[..span.start];
    if let Some(rest) = before.strip_suffix('\n') {
        let line_start = rest.rfind('\n').map_or(0, |i| i + 1);
        if rest[line_start..].trim().is_empty() {
            before = &before[..line_start];
        }
    }
    let rest = format!("{before}{}", &text[span.end..]);
    Ok((!rest.trim().is_empty()).then_some(rest))
}
