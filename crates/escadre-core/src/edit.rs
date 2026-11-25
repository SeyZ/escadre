//! Adding entries to `escadre.yaml` as text (M7 spec §7.7.1), so your comments and formatting
//! stay: new tools, channels and agents go after the last entry of their section, or in a new
//! section at its place in the root order.

use escadre_provider::Diagnostic;
use escadre_provider::kit::import::is_variable;

/// The sections import adds to, in the root order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Section {
    Tools,
    Channels,
    Agents,
}

impl Section {
    pub fn key(self) -> &'static str {
        match self {
            Section::Tools => "tools",
            Section::Channels => "channels",
            Section::Agents => "agents",
        }
    }
}

/// A value to write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Field {
    Scalar(String),
    /// A flow list.
    List(Vec<String>),
    /// A nested block mapping.
    Map(Vec<(String, Field)>),
}

/// One entry to add: `name:` and its fields, already in M4's key order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NewEntry {
    pub section: Section,
    pub name: String,
    pub fields: Vec<(String, Field)>,
}

/// The root keys in M9's order (M9 spec §2).
const ROOT_ORDER: [&str; 7] = [
    "version", "state", "targets", "tools", "channels", "people", "agents",
];

/// YAML 1.1 words that read as booleans or null, whatever their case, and `~`.
const RESERVED: [&str; 10] = [
    "y", "n", "yes", "no", "on", "off", "true", "false", "null", "~",
];

fn is_number(s: &str) -> bool {
    let t = s.strip_prefix(['+', '-']).unwrap_or(s);
    let digits = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
    let (mantissa, exponent) = match t.find(['e', 'E']) {
        Some(i) => (&t[..i], Some(&t[i + 1..])),
        None => (t, None),
    };
    let mantissa_ok = match mantissa.split_once('.') {
        Some((a, b)) => {
            (digits(a) || a.is_empty())
                && (digits(b) || b.is_empty())
                && !(a.is_empty() && b.is_empty())
        }
        None => digits(mantissa),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['+', '-']).unwrap_or(e)));
    (mantissa_ok && exponent_ok)
        || s.strip_prefix("0x")
            .is_some_and(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_hexdigit()))
        || s.strip_prefix("0o")
            .is_some_and(|x| !x.is_empty() && x.bytes().all(|b| (b'0'..=b'7').contains(&b)))
        || matches!(t.to_ascii_lowercase().as_str(), ".inf" | ".nan")
}

/// Whether every character of `text` may stand in a plain scalar: `^[A-Za-z0-9_./~-]+$` without
/// the anchors (callers check emptiness).
fn in_charset(text: &str) -> bool {
    text.chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '/' | '~' | '-'))
}

/// A scalar as §7.7.1 writes it: plain when it matches `^[A-Za-z0-9_./~-]+$` and isn't a number
/// or a reserved word, plain as one `${NAME}` outside flow lists, otherwise a JSON string. A lone
/// `-` is quoted too: plain, it starts a block sequence or can't end a flow item.
pub fn scalar(value: &str, in_list: bool) -> String {
    let plain = !value.is_empty()
        && value != "-"
        && in_charset(value)
        && !is_number(value)
        && !RESERVED.iter().any(|w| w.eq_ignore_ascii_case(value));
    if plain || (!in_list && is_variable(value)) {
        value.to_string()
    } else {
        serde_json::Value::from(value).to_string()
    }
}

/// A mapping key: plain when it matches `^[A-Za-z0-9_./~-]+$` and Escadre's own YAML 1.2 reads
/// it back as that string (so `on` and `yes` stay plain, plan Decision 34), a JSON string
/// otherwise.
fn key(name: &str) -> String {
    let plain = name != "-" && in_charset(name) && crate::yaml::reads_as_string(name);
    if plain {
        name.to_string()
    } else {
        serde_json::Value::from(name).to_string()
    }
}

fn write_fields(out: &mut Vec<String>, fields: &[(String, Field)], indent: &str, step: &str) {
    for (key_name, field) in fields {
        let key = key(key_name);
        match field {
            Field::Scalar(value) => out.push(format!("{indent}{key}: {}", scalar(value, false))),
            Field::List(items) => {
                let items: Vec<String> = items.iter().map(|i| scalar(i, true)).collect();
                out.push(format!("{indent}{key}: [{}]", items.join(", ")));
            }
            Field::Map(inner) => {
                out.push(format!("{indent}{key}:"));
                write_fields(out, inner, &format!("{indent}{step}"), step);
            }
        }
    }
}

/// The lines of `entry` at `indent`, nested a further `indent` per level.
fn entry_lines(entry: &NewEntry, indent: &str) -> Vec<String> {
    let mut out = vec![format!("{indent}{}:", key(&entry.name))];
    write_fields(
        &mut out,
        &entry.fields,
        &format!("{indent}{indent}"),
        indent,
    );
    out
}

/// One line of the file, its ending kept apart.
struct Line<'a> {
    text: &'a str,
}

/// A line of the file as it will be written: its text and its own ending (`\r\n`, `\n`, or
/// nothing for a last line without one).
struct Row {
    text: String,
    ending: &'static str,
}

/// Inserts `texts` before row `at`. New rows take the ending of the row they follow (`default`
/// at the start). After a last row without an ending, that row gets one and the last new row
/// goes without, so the file still ends as it did.
fn insert(rows: &mut Vec<Row>, at: usize, texts: Vec<String>, default: &'static str) {
    let Some(last) = texts.len().checked_sub(1) else {
        return;
    };
    let (ending, final_ending) = match at.checked_sub(1).map(|i| &mut rows[i]) {
        Some(previous) if previous.ending.is_empty() => {
            previous.ending = default;
            (default, "")
        }
        Some(previous) => (previous.ending, previous.ending),
        None => (default, default),
    };
    let new = texts.into_iter().enumerate().map(|(i, text)| Row {
        text,
        ending: if i == last { final_ending } else { ending },
    });
    rows.splice(at..at, new);
}

impl Line<'_> {
    fn indent(&self) -> usize {
        self.text.len() - self.text.trim_start_matches([' ', '\t']).len()
    }
    fn blank(&self) -> bool {
        self.text.trim().is_empty()
    }
    fn comment(&self) -> bool {
        self.text.trim_start().starts_with('#')
    }
    fn content(&self) -> bool {
        !self.blank() && !self.comment()
    }
    /// The key of a root-level `key:` line.
    fn root_key(&self) -> Option<String> {
        if self.indent() > 0 || !self.content() {
            return None;
        }
        let (key, _) = self.text.split_once(':')?;
        Some(key.trim().trim_matches(['"', '\'']).to_string())
    }
    /// What follows `key:` on this line, comment removed.
    fn value(&self) -> &str {
        let after = self.text.split_once(':').map_or("", |(_, v)| v);
        strip_comment(after).trim()
    }
}

/// `text` without a ` #` comment outside quotes.
fn strip_comment(text: &str) -> &str {
    let (mut single, mut double, mut previous) = (false, false, ' ');
    for (i, c) in text.char_indices() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '#' if !single && !double && previous.is_whitespace() => return &text[..i],
            _ => {}
        }
        previous = c;
    }
    text
}

/// Flow brackets opened minus closed on `text`, outside quotes and comments.
fn depth(text: &str) -> i32 {
    let (mut single, mut double, mut d) = (false, false, 0);
    for c in strip_comment(text).chars() {
        match c {
            '\'' if !double => single = !single,
            '"' if !single => double = !double,
            '[' | '{' if !single && !double => d += 1,
            ']' | '}' if !single && !double => d -= 1,
            _ => {}
        }
    }
    d
}

/// An anchor or alias on `text`: `&name` or `*name` where a value starts.
fn anchored(text: &str) -> bool {
    let text = strip_comment(text);
    let bytes = text.as_bytes();
    (0..bytes.len()).any(|i| {
        let marker = bytes[i] == b'&' || bytes[i] == b'*';
        let starts = i == 0 || matches!(bytes[i - 1], b' ' | b'[' | b'{' | b',' | b'-');
        let named = bytes
            .get(i + 1)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_');
        marker && starts && named
    })
}

/// `import/cant-edit`, §12's message and fix, at the section.
fn cant_edit(section: Section, what: &str, fix: &str) -> Box<Diagnostic> {
    Box::new(
        Diagnostic::error(
            "import/cant-edit",
            format!("can't add to {} {what}", section.key()),
        )
        .with_fix(fix)
        .with_path(vec![section.key().into()]),
    )
}

const MOVE_IT: &str = "move that entry up so it isn't the last one";
const REMOVE_THEM: &str = "remove them from escadre.yaml";

/// `text` (`None`: no config yet, which starts as `version: 1\n`) with `entries` added, line
/// endings and a leading byte order mark kept. `file` names the config in messages.
pub fn add_entries(
    text: Option<&str>,
    entries: &[NewEntry],
    file: &str,
) -> Result<String, Box<Diagnostic>> {
    let source = text.unwrap_or("version: 1\n");
    if entries.is_empty() {
        return Ok(source.to_string());
    }
    let (bom, body) = match source.strip_prefix('\u{feff}') {
        Some(rest) => ("\u{feff}", rest),
        None => ("", source),
    };
    let mut rows: Vec<Row> = body
        .split_inclusive('\n')
        .map(|piece| {
            let (text, ending) = match piece.strip_suffix("\r\n") {
                Some(text) => (text, "\r\n"),
                None => match piece.strip_suffix('\n') {
                    Some(text) => (text, "\n"),
                    None => (piece, ""),
                },
            };
            Row {
                text: text.to_string(),
                ending,
            }
        })
        .collect();
    // New lines after the first row take its ending, unless they follow another one.
    let default = rows
        .iter()
        .map(|r| r.ending)
        .find(|e| !e.is_empty())
        .unwrap_or("\n");
    let marker = rows.iter().any(|r| {
        let l = &r.text;
        (l.starts_with("---") || l.starts_with("..."))
            && l[3..].chars().next().is_none_or(char::is_whitespace)
    });
    for section in [Section::Tools, Section::Channels, Section::Agents] {
        let adding: Vec<&NewEntry> = entries.iter().filter(|e| e.section == section).collect();
        if adding.is_empty() {
            continue;
        }
        if marker {
            return Err(cant_edit(
                section,
                "in a file with document markers",
                REMOVE_THEM,
            ));
        }
        add_section(&mut rows, section, &adding, file, default)?;
    }
    let mut out = String::from(bom);
    for row in &rows {
        out.push_str(&row.text);
        out.push_str(row.ending);
    }
    Ok(out)
}

fn add_section(
    lines: &mut Vec<Row>,
    section: Section,
    adding: &[&NewEntry],
    file: &str,
    default: &'static str,
) -> Result<(), Box<Diagnostic>> {
    let key = section.key();
    fn view(lines: &[Row], i: usize) -> Line<'_> {
        Line {
            text: lines[i].text.as_str(),
        }
    }
    let start = (0..lines.len()).find(|&i| view(lines, i).root_key().as_deref() == Some(key));
    let Some(start) = start else {
        // A new section, before the first root key that comes after it, or at the end.
        let later: Vec<&str> = ROOT_ORDER
            .iter()
            .skip_while(|k| **k != key)
            .skip(1)
            .copied()
            .collect();
        let before = (0..lines.len()).find(|&i| {
            view(lines, i)
                .root_key()
                .is_some_and(|k| later.contains(&k.as_str()))
        });
        let mut at = before.unwrap_or(lines.len());
        // Comments right above that key stay with it.
        while at > 0 && before.is_some() && view(lines, at - 1).comment() {
            at -= 1;
        }
        let mut block = Vec::new();
        if at > 0 && !view(lines, at - 1).blank() {
            block.push(String::new());
        }
        block.push(format!("{key}:"));
        for entry in adding {
            block.extend(entry_lines(entry, "  "));
        }
        if before.is_some() {
            block.push(String::new());
        }
        insert(lines, at, block, default);
        return Ok(());
    };
    let value = view(lines, start).value().to_string();
    let flow = value.starts_with('{') || value.starts_with('[');
    let empty_map = value
        .strip_prefix('{')
        .and_then(|inside| inside.strip_suffix('}'))
        .is_some_and(|inside| inside.trim().is_empty());
    if empty_map {
        // `agents: {}` becomes a block; a comment after it stays.
        let text = &lines[start].text;
        let open = text.find('{').unwrap_or(text.len());
        let close = text[open..].find('}').map_or(text.len(), |i| open + i + 1);
        lines[start].text = format!("{}{}", text[..open].trim_end(), &text[close..]);
    } else if flow {
        return Err(Box::new(
            Diagnostic::error(
                "import/flow-style",
                format!("{file} writes {key} in flow style, so import can't add to it"),
            )
            .with_fix(format!("rewrite {key} as a block mapping"))
            .with_path(vec![key.into()]),
        ));
    } else if !value.is_empty() {
        // A scalar section (`agents: ~` included), which M1 refuses before import gets here.
        return Err(cant_edit(section, "after a multi-line value", MOVE_IT));
    }
    let end = (start + 1..lines.len())
        .find(|&i| {
            let line = view(lines, i);
            line.content() && line.indent() == 0
        })
        .unwrap_or(lines.len());
    let body: Vec<usize> = (start + 1..end).collect();
    if body
        .iter()
        .any(|&i| lines[i].text[..view(lines, i).indent()].contains('\t'))
    {
        return Err(cant_edit(section, "where tabs indent", REMOVE_THEM));
    }
    if std::iter::once(start)
        .chain(body.iter().copied())
        .any(|i| anchored(view(lines, i).value()) || anchored(&lines[i].text))
    {
        return Err(cant_edit(
            section,
            "where anchors or aliases are used",
            REMOVE_THEM,
        ));
    }
    let content: Vec<usize> = body
        .iter()
        .copied()
        .filter(|&i| view(lines, i).content())
        .collect();
    let indent = content.first().map_or(2, |&i| view(lines, i).indent());
    let indent = " ".repeat(indent);
    let last = content.last().copied();
    if let Some(last) = last {
        // What the last content line belongs to: a block scalar, or a flow value left open.
        let mut scalar_indent: Option<usize> = None;
        let mut open = 0;
        let mut ends_in_scalar = false;
        let mut ends_in_flow = false;
        for &i in &content {
            let line = view(lines, i);
            match scalar_indent {
                Some(at) if line.indent() > at => {
                    ends_in_scalar = i == last;
                    continue;
                }
                _ => scalar_indent = None,
            }
            ends_in_scalar = false;
            // A line inside a flow value an earlier line opened.
            ends_in_flow = open > 0 && i == last;
            if open == 0 {
                // The value after `key: ` or `key:<tab>`, else the item after `- ` (`- |+` is a
                // block scalar).
                let item = line.text.trim_start().trim_start_matches("- ");
                let value = item
                    .match_indices(':')
                    .find(|(i, _)| matches!(item.as_bytes().get(i + 1), Some(b' ' | b'\t')))
                    .map_or(item, |(i, _)| &item[i + 2..]);
                let value = strip_comment(value).trim();
                if value.starts_with('|') || value.starts_with('>') {
                    scalar_indent = Some(line.indent());
                }
            }
            open += depth(line.text);
        }
        if ends_in_scalar {
            return Err(cant_edit(section, "after a block scalar", MOVE_IT));
        }
        if open != 0 || ends_in_flow {
            return Err(cant_edit(section, "after a multi-line value", MOVE_IT));
        }
    }
    let at = last.map_or(start + 1, |i| i + 1);
    let mut block = Vec::new();
    for entry in adding {
        block.extend(entry_lines(entry, &indent));
    }
    insert(lines, at, block, default);
    Ok(())
}
