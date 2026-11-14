//! The YAML of Escadre's block in a Hermes `config.yaml` (M5 spec §4.2): block mappings of
//! double-quoted strings and flow lists of them, nothing else, so YAML 1.1 and 1.2 parsers read
//! the same values. No numbers, no booleans, no nulls.

/// A value Escadre writes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Yaml {
    Str(String),
    List(Vec<String>),
    /// Entries in the order they're written.
    Map(Vec<(String, Yaml)>),
}

/// `entries` as a block mapping: two spaces of indent per level, no blank lines, one `\n` after
/// every line. An empty list or mapping is written `[]` or `{}`.
pub fn mapping(entries: &[(String, Yaml)]) -> String {
    let mut out = String::new();
    write_mapping(&mut out, entries, 0);
    out
}

fn write_mapping(out: &mut String, entries: &[(String, Yaml)], depth: usize) {
    for (name, value) in entries {
        out.push_str(&"  ".repeat(depth));
        out.push_str(&key(name));
        out.push(':');
        match value {
            Yaml::Str(text) => {
                out.push(' ');
                out.push_str(&string(text));
                out.push('\n');
            }
            Yaml::List(items) => {
                let formatted: Vec<_> = items.iter().map(|item| string(item)).collect();
                out.push_str(&format!(" [{}]\n", formatted.join(", ")));
            }
            Yaml::Map(inner) if inner.is_empty() => out.push_str(" {}\n"),
            Yaml::Map(inner) => {
                out.push('\n');
                write_mapping(out, inner, depth + 1);
            }
        }
    }
}

/// `value` as a JSON string, with U+007F to U+009F, U+2028, U+2029 and U+FEFF also escaped as
/// `\uXXXX`: a double-quoted scalar YAML 1.1 and 1.2 read the same way (YAML 1.1 folds U+0085,
/// U+2028 and U+2029 as line breaks, and some of its parsers reject DEL and C1 controls).
pub fn string(value: &str) -> String {
    let json = serde_json::Value::from(value).to_string();
    let mut out = String::with_capacity(json.len());
    for c in json.chars() {
        if matches!(
            c,
            '\u{7f}'..='\u{9f}' | '\u{2028}' | '\u{2029}' | '\u{feff}'
        ) {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

/// Words YAML 1.1 reads as booleans or null, whatever their case.
pub(crate) const RESERVED: [&str; 9] =
    ["y", "n", "yes", "no", "on", "off", "true", "false", "null"];

/// A mapping key: bare when it matches `^[A-Za-z_][A-Za-z0-9_-]*$` and isn't one of
/// [`RESERVED`], otherwise quoted like a string.
pub fn key(name: &str) -> String {
    let bare = name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        && !RESERVED.iter().any(|word| word.eq_ignore_ascii_case(name));
    if bare { name.to_string() } else { string(name) }
}
