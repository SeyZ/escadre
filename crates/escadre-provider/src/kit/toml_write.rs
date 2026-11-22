//! The small part of TOML Escadre writes (M3 spec §3): basic strings, booleans, inline arrays of
//! strings and inline tables of strings, under top-level keys and `[tables]`.

/// The first line of every TOML file Escadre writes, after `# ` (M3 spec §3, M8 spec §2.2).
pub const HEADER: &str = "Managed by Escadre. Edit escadre.yaml instead.";

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Str(String),
    Bool(bool),
    /// `["a", "b"]`.
    List(Vec<String>),
    /// `{ K = "v" }`, keys in insertion order.
    Map(Vec<(String, String)>),
}

pub fn str(text: &str) -> Value {
    Value::Str(text.to_string())
}

/// A `[path]` table and its keys.
#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub path: Vec<String>,
    pub entries: Vec<(String, Value)>,
}

/// A TOML basic string: `\\`, `\"`, `\n`, `\t`, other control characters as `\uXXXX`.
pub fn string(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                out.push_str(&format!("\\u{:04X}", c as u32));
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// Bare when it matches `^[A-Za-z0-9_-]+$`, quoted otherwise.
pub fn key(text: &str) -> String {
    let bare = !text.is_empty()
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    if bare { text.to_string() } else { string(text) }
}

/// `[a.b."c d"]`.
pub fn header<S: AsRef<str>>(path: &[S]) -> String {
    let keys: Vec<String> = path.iter().map(|k| key(k.as_ref())).collect();
    format!("[{}]", keys.join("."))
}

fn value(v: &Value) -> String {
    match v {
        Value::Str(text) => string(text),
        Value::Bool(b) => b.to_string(),
        Value::List(items) => {
            let strings = items.iter().map(|i| string(i)).collect::<Vec<_>>();
            format!("[{}]", strings.join(", "))
        }
        Value::Map(entries) => {
            let pairs = entries
                .iter()
                .map(|(k, v)| format!("{} = {}", key(k), string(v)))
                .collect::<Vec<_>>();
            format!("{{ {} }}", pairs.join(", "))
        }
    }
}

fn lines(entries: &[(String, Value)]) -> String {
    entries
        .iter()
        .map(|(k, v)| format!("{} = {}\n", key(k), value(v)))
        .collect()
}

/// `# <comment>`, then the top-level keys, then each table, separated by one blank line. Ends
/// with exactly one newline.
pub fn document(comment: &str, top: &[(String, Value)], tables: &[Table]) -> String {
    let mut sections = vec![format!("# {comment}\n")];
    if !top.is_empty() {
        sections.push(lines(top));
    }
    for table in tables {
        sections.push(format!(
            "{}\n{}",
            header(&table.path),
            lines(&table.entries)
        ));
    }
    sections.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(k: &str, v: Value) -> (String, Value) {
        (k.to_string(), v)
    }

    #[test]
    fn escapes_basic_strings() {
        assert_eq!(
            string("a\\b\"c\nd\te\u{1}f\r\u{7f}é"),
            r#""a\\b\"c\nd\te\u0001f\u000D\u007Fé""#
        );
    }

    #[test]
    fn quotes_keys_only_when_needed() {
        assert_eq!(key("shell_tool"), "shell_tool");
        assert_eq!(key("X-Api-Key"), "X-Api-Key");
        assert_eq!(key("/home/me"), r#""/home/me""#);
        assert_eq!(key("a.b"), r#""a.b""#);
        assert_eq!(key(""), r#""""#);
        assert_eq!(
            header(&["projects", "/home/me/my \"ws\""]),
            r#"[projects."/home/me/my \"ws\""]"#
        );
    }

    #[test]
    fn writes_keys_then_tables_with_one_blank_line_between() {
        let tables = [
            Table {
                path: vec!["mcp_servers".into(), "github".into()],
                entries: vec![
                    entry("args", Value::List(vec!["-y".into(), "x".into()])),
                    entry(
                        "env",
                        Value::Map(vec![("A".into(), "1".into()), ("B C".into(), "2".into())]),
                    ),
                    entry("env_vars", Value::List(vec![])),
                ],
            },
            Table {
                path: vec!["features".into()],
                entries: vec![entry("shell_tool", Value::Bool(false))],
            },
        ];
        assert_eq!(
            document("Managed.", &[entry("model", str("o3"))], &tables),
            "# Managed.\n\nmodel = \"o3\"\n\n[mcp_servers.github]\nargs = [\"-y\", \"x\"]\nenv = { A = \"1\", \"B C\" = \"2\" }\nenv_vars = []\n\n[features]\nshell_tool = false\n"
        );
        assert_eq!(document("Managed.", &[], &[]), "# Managed.\n");
    }
}
