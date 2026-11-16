//! `escadre.yaml` as a tree that keeps the position of every key and value.

use std::collections::HashMap;

use saphyr_parser::{Event, Parser, ScalarStyle, Span, StrInput, Tag};

/// A 1-based position in the source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pos {
    pub line: usize,
    pub col: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Seq(Vec<Node>),
    /// Entries in file order.
    Map(Vec<(Key, Node)>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub value: Value,
    pub pos: Pos,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    pub text: String,
    pub pos: Pos,
}

#[derive(Clone, Debug, PartialEq)]
pub enum YamlError {
    Syntax { message: String, pos: Pos },
    DuplicateKey { key: String, pos: Pos },
    MultipleDocuments { pos: Pos },
    Invalid { message: String, pos: Pos },
}

/// Parses a single YAML document. No document at all gives a `Null` root at 1:1.
pub fn parse(source: &str) -> Result<Node, YamlError> {
    let mut builder = Builder {
        parser: Parser::new_from_str(source),
        anchors: HashMap::new(),
    };
    let mut root = None;
    loop {
        let (event, span) = builder.next()?;
        match event {
            Event::StreamEnd => break,
            Event::DocumentStart(_) if root.is_some() => {
                return Err(YamlError::MultipleDocuments { pos: pos(span) });
            }
            Event::DocumentStart(_) => {
                let (event, span) = builder.next()?;
                root = Some(builder.build(event, span)?);
            }
            _ => {}
        }
    }
    Ok(root.unwrap_or(Node {
        value: Value::Null,
        pos: Pos { line: 1, col: 1 },
    }))
}

fn pos(span: Span) -> Pos {
    Pos {
        line: span.start.line(),
        col: span.start.col() + 1,
    }
}

struct Builder<'a> {
    parser: Parser<'a, StrInput<'a>>,
    anchors: HashMap<usize, Node>,
}

impl<'a> Builder<'a> {
    fn next(&mut self) -> Result<(Event<'a>, Span), YamlError> {
        match self.parser.next_event() {
            Some(Ok(event)) => Ok(event),
            Some(Err(error)) => Err(YamlError::Syntax {
                message: error.info().lines().next().unwrap_or_default().to_string(),
                pos: Pos {
                    line: error.marker().line(),
                    col: error.marker().col() + 1,
                },
            }),
            None => Ok((Event::StreamEnd, Span::default())),
        }
    }

    fn build(&mut self, event: Event<'a>, span: Span) -> Result<Node, YamlError> {
        let at = pos(span);
        let (node, anchor) = match event {
            Event::Scalar(text, style, anchor, tag) => (
                Node {
                    value: scalar(&text, style, tag.as_deref(), at)?,
                    pos: at,
                },
                anchor,
            ),
            Event::SequenceStart(anchor, tag) => {
                collection_tag(tag.as_deref(), "seq", at)?;
                let mut items = Vec::new();
                loop {
                    let (event, span) = self.next()?;
                    if matches!(event, Event::SequenceEnd) {
                        break;
                    }
                    items.push(self.build(event, span)?);
                }
                (
                    Node {
                        value: Value::Seq(items),
                        pos: at,
                    },
                    anchor,
                )
            }
            Event::MappingStart(anchor, tag) => {
                collection_tag(tag.as_deref(), "map", at)?;
                let mut entries: Vec<(Key, Node)> = Vec::new();
                loop {
                    let (event, span) = self.next()?;
                    if matches!(event, Event::MappingEnd) {
                        break;
                    }
                    let key = self.build(event, span)?;
                    let text = match key.value {
                        Value::Seq(_) | Value::Map(_) => {
                            return Err(YamlError::Invalid {
                                message: "keys should be plain text".to_string(),
                                pos: key.pos,
                            });
                        }
                        _ => scalar_text(&key.value),
                    };
                    if entries.iter().any(|(existing, _)| existing.text == text) {
                        return Err(YamlError::DuplicateKey {
                            key: text,
                            pos: key.pos,
                        });
                    }
                    let (event, span) = self.next()?;
                    let value = self.build(event, span)?;
                    entries.push((Key { text, pos: key.pos }, value));
                }
                (
                    Node {
                        value: Value::Map(entries),
                        pos: at,
                    },
                    anchor,
                )
            }
            Event::Alias(id) => match self.anchors.get(&id) {
                Some(node) => {
                    return Ok(Node {
                        value: node.value.clone(),
                        pos: at,
                    });
                }
                None => {
                    return Err(YamlError::Invalid {
                        message: "unknown alias".to_string(),
                        pos: at,
                    });
                }
            },
            _ => {
                return Err(YamlError::Syntax {
                    message: "unexpected YAML event".to_string(),
                    pos: at,
                });
            }
        };
        if anchor > 0 {
            self.anchors.insert(anchor, node.clone());
        }
        Ok(node)
    }
}

/// The text a scalar was written with, used for map keys.
fn scalar_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Int(n) => n.to_string(),
        Value::Float(f) => f.to_string(),
        Value::Str(s) => s.clone(),
        Value::Seq(_) | Value::Map(_) => String::new(),
    }
}

fn collection_tag(tag: Option<&Tag>, expected: &str, at: Pos) -> Result<(), YamlError> {
    match tag {
        None => Ok(()),
        Some(tag) if tag.is_yaml_core_schema() && tag.suffix == expected => Ok(()),
        Some(tag) => Err(unsupported(tag, at)),
    }
}

fn unsupported(tag: &Tag, at: Pos) -> YamlError {
    let name = if tag.is_yaml_core_schema() {
        format!("!!{}", tag.suffix)
    } else {
        tag.to_string()
    };
    YamlError::Invalid {
        message: format!("unsupported tag \"{name}\""),
        pos: at,
    }
}

/// YAML 1.2 core schema: plain scalars may be null, booleans or numbers; quoted ones are strings.
fn scalar(text: &str, style: ScalarStyle, tag: Option<&Tag>, at: Pos) -> Result<Value, YamlError> {
    let Some(tag) = tag else {
        return Ok(if style == ScalarStyle::Plain {
            plain(text)
        } else {
            Value::Str(text.to_string())
        });
    };
    if !tag.is_yaml_core_schema() {
        return Err(unsupported(tag, at));
    }
    let value = match (tag.suffix.as_str(), plain(text)) {
        ("str", _) => Value::Str(text.to_string()),
        ("null", Value::Null) => Value::Null,
        ("bool", value @ Value::Bool(_)) => value,
        ("int", value @ Value::Int(_)) => value,
        ("float", Value::Int(n)) => Value::Float(n as f64),
        ("float", value @ Value::Float(_)) => value,
        _ => return Err(unsupported(tag, at)),
    };
    Ok(value)
}

/// Whether the plain scalar `text` reads as the string `text` (not null, a boolean or a number).
pub(crate) fn reads_as_string(text: &str) -> bool {
    matches!(plain(text), Value::Str(_))
}

fn plain(text: &str) -> Value {
    match text {
        "" | "~" | "null" | "Null" | "NULL" => return Value::Null,
        "true" | "True" | "TRUE" => return Value::Bool(true),
        "false" | "False" | "FALSE" => return Value::Bool(false),
        ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF" => {
            return Value::Float(f64::INFINITY);
        }
        "-.inf" | "-.Inf" | "-.INF" => return Value::Float(f64::NEG_INFINITY),
        ".nan" | ".NaN" | ".NAN" => return Value::Float(f64::NAN),
        _ => {}
    }
    let radix = |prefix: &str, radix: u32| {
        let digits = text.strip_prefix(prefix)?;
        if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
            return None;
        }
        i64::from_str_radix(digits, radix).ok()
    };
    if let Some(n) = radix("0x", 16).or_else(|| radix("0o", 8)) {
        return Value::Int(n);
    }
    let unsigned = text.strip_prefix(['-', '+']).unwrap_or(text);
    if !unsigned.is_empty()
        && unsigned.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = text.parse::<i64>()
    {
        return Value::Int(n);
    }
    if is_float(unsigned)
        && let Ok(f) = text.parse::<f64>()
    {
        return Value::Float(f);
    }
    Value::Str(text.to_string())
}

/// `(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?`, sign already removed.
fn is_float(text: &str) -> bool {
    let (mantissa, exponent) = match text.find(['e', 'E']) {
        Some(i) => (&text[..i], Some(&text[i + 1..])),
        None => (text, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let mantissa_ok = match mantissa.split_once('.') {
        Some(("", fraction)) => digits(fraction),
        Some((whole, fraction)) => digits(whole) && (fraction.is_empty() || digits(fraction)),
        None => digits(mantissa),
    };
    let exponent_ok = exponent.is_none_or(|e| digits(e.strip_prefix(['-', '+']).unwrap_or(e)));
    mantissa_ok && exponent_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root(source: &str) -> Vec<(String, Value)> {
        match parse(source).unwrap().value {
            Value::Map(entries) => entries
                .into_iter()
                .map(|(k, v)| (k.text, v.value))
                .collect(),
            other => panic!("not a map: {other:?}"),
        }
    }

    #[test]
    fn resolves_scalars_with_the_core_schema() {
        let values = root(
            "a: 1\nb: 1.5\nc: true\nd: ~\ne:\nf: '1'\ng: !!str 2\nh: 0x1f\ni: hello\nj: .5\nk: 1e3\nl: 12abc\n",
        );
        let values: Vec<Value> = values.into_iter().map(|(_, v)| v).collect();
        assert_eq!(
            values,
            vec![
                Value::Int(1),
                Value::Float(1.5),
                Value::Bool(true),
                Value::Null,
                Value::Null,
                Value::Str("1".into()),
                Value::Str("2".into()),
                Value::Int(31),
                Value::Str("hello".into()),
                Value::Float(0.5),
                Value::Float(1000.0),
                Value::Str("12abc".into()),
            ]
        );
    }

    #[test]
    fn keeps_positions_of_keys_and_items() {
        let node = parse("agents:\n  reviewer:\n    skills:\n      - ./a\n").unwrap();
        let Value::Map(entries) = &node.value else {
            panic!()
        };
        assert_eq!(entries[0].0.pos, Pos { line: 1, col: 1 });
        let Value::Map(agents) = &entries[0].1.value else {
            panic!()
        };
        assert_eq!(agents[0].0.pos, Pos { line: 2, col: 3 });
        let Value::Map(fields) = &agents[0].1.value else {
            panic!()
        };
        let Value::Seq(items) = &fields[0].1.value else {
            panic!()
        };
        assert_eq!(items[0].pos, Pos { line: 4, col: 9 });
    }

    #[test]
    fn expands_aliases_and_rejects_custom_tags() {
        assert_eq!(
            root("a: &x [1]\nb: *x\n")[1].1,
            Value::Seq(vec![Node {
                value: Value::Int(1),
                pos: Pos { line: 1, col: 8 }
            }])
        );
        assert_eq!(
            parse("a: !secret x\n"),
            Err(YamlError::Invalid {
                message: "unsupported tag \"!secret\"".into(),
                pos: Pos { line: 1, col: 4 }
            })
        );
    }

    #[test]
    fn treats_an_empty_file_as_null() {
        assert_eq!(parse("# nothing\n").unwrap().value, Value::Null);
    }
}
