//! Keys in shared JSON or JSON5 files (M4 spec §5): the part of a file such as OpenClaw's
//! `openclaw.json` that Escadre owns, one member or array element at a time. The keys, array
//! elements and values Escadre doesn't own are kept; the comments and JSON5 syntax around them
//! are not, because a changed file is rewritten in the tool's own layout (plain JSON, two-space
//! indent). Integers beyond 64 bits are read as floats, so they come back as, for example,
//! `1.8446744073709552e+19`.
//!
//! Errors never quote the file: it can hold secrets. A parse error says `line L, column C`.

use std::fmt;

use serde::Deserializer;
use serde::de::{self, MapAccess, SeqAccess, Visitor};
use serde_json::{Map, Value};

use crate::{Error, Result};

/// One step of a [`Pointer`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    /// An object member.
    Key(String),
    /// The element of an array that is an object whose `member` is the string `value`.
    Select { member: String, value: String },
}

/// Where a key lives in a document: an RFC 6901 pointer whose segments may be selectors,
/// e.g. `/bindings/[comment=escadre:support]`. Never empty: the root itself is never owned.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pointer(pub Vec<Segment>);

impl Pointer {
    /// `/agents/entries/support`, `/bindings/[comment=escadre:support]`. `~1` is `/` and `~0`
    /// is `~` inside a segment.
    pub fn parse(s: &str) -> Result<Pointer> {
        let Some(rest) = s.strip_prefix('/') else {
            return Err(Error::Message(format!(
                "{s:?} isn't a JSON pointer: it should start with /"
            )));
        };
        let segments = rest
            .split('/')
            .map(|raw| segment(&raw.replace("~1", "/").replace("~0", "~")))
            .collect();
        Ok(Pointer(segments))
    }

    /// `agents.entries.support`, `bindings[comment=escadre:support]`: how messages name a key.
    pub fn dotted(&self) -> String {
        dotted(&self.0)
    }
}

/// A selector when the whole segment is `[member=value]` with a non-empty `member` (no `=` or
/// `]`) and a `value` without `]`; an object key otherwise.
fn segment(raw: &str) -> Segment {
    let selector = raw
        .strip_prefix('[')
        .and_then(|inner| inner.strip_suffix(']'))
        .and_then(|inner| inner.split_once('='))
        .filter(|(member, value)| {
            !member.is_empty() && !member.contains(']') && !value.contains(']')
        });
    match selector {
        Some((member, value)) => Segment::Select {
            member: member.to_string(),
            value: value.to_string(),
        },
        None => Segment::Key(raw.to_string()),
    }
}

fn dotted(segments: &[Segment]) -> String {
    let mut out = String::new();
    for segment in segments {
        match segment {
            Segment::Key(key) => {
                if !out.is_empty() {
                    out.push('.');
                }
                out.push_str(key);
            }
            Segment::Select { member, value } => out.push_str(&format!("[{member}={value}]")),
        }
    }
    out
}

/// The inverse of [`Pointer::parse`].
impl fmt::Display for Pointer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let escape = |s: &str| s.replace('~', "~0").replace('/', "~1");
        for segment in &self.0 {
            match segment {
                Segment::Key(key) => write!(f, "/{}", escape(key))?,
                Segment::Select { member, value } => {
                    write!(f, "/[{}={}]", escape(member), escape(value))?
                }
            }
        }
        Ok(())
    }
}

/// The id of the key at `at` in the file at `path`: `file:<path>#<pointer>`.
/// An error when `path` or the pointer holds a `#`: such an id can't be split back safely.
pub fn key_id(path: &str, at: &Pointer) -> Result<String> {
    let id = format!("file:{path}#{at}");
    if path.contains('#') || at.to_string().contains('#') {
        return Err(ambiguous(&id));
    }
    Ok(id)
}

fn ambiguous(id: &str) -> Error {
    Error::Message(format!(
        "can't use {id}: a # in the path or the pointer can't be told from the one that starts it"
    ))
}

/// The path and pointer of a key id. `Ok(None)` when the id isn't a `file:` id or its fragment
/// doesn't start with `/`; an error when it holds more than one `#`, which can't be split safely.
pub fn split_key_id(id: &str) -> Result<Option<(&str, Pointer)>> {
    let Some(rest) = id.strip_prefix("file:") else {
        return Ok(None);
    };
    if rest.matches('#').count() > 1 {
        return Err(ambiguous(id));
    }
    let Some((path, fragment)) = rest.split_once('#') else {
        return Ok(None);
    };
    if !fragment.starts_with('/') {
        return Ok(None);
    }
    Ok(Pointer::parse(fragment).ok().map(|at| (path, at)))
}

/// Refuses what Escadre can't own safely: the root, and keys holding `#`.
fn check_pointer(at: &Pointer, what: &str) -> Result<()> {
    if at.0.is_empty() {
        return Err(Error::Message(format!("can't {what} the top level")));
    }
    if at.to_string().contains('#') {
        return Err(ambiguous(&at.to_string()));
    }
    Ok(())
}

/// How a file is read: plain JSON, or JSON5 (comments, trailing commas, unquoted keys, single
/// quotes, hex numbers).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    Json,
    Json5,
}

/// The whole document in `text`, members in file order: `{}` for no text or only whitespace.
/// The top level must be an object. For providers that check a file they share with you.
pub fn parse(text: Option<&str>, syntax: Syntax) -> Result<Map<String, Value>> {
    let text = match text {
        Some(text) if !text.trim().is_empty() => text,
        _ => return Ok(Map::new()),
    };
    match value_at(text, syntax).map_err(|(line, column)| at(line, column))? {
        Value::Object(map) => Ok(map),
        _ => Err(Error::Message("should hold a JSON object".into())),
    }
}

/// The value `text` holds, whatever it is, or where it goes wrong: a 1-based line and column
/// counted in characters (M4 spec §5), never the parser's message, which quotes the file. Blank
/// text is an error here; `NaN` and `Infinity` are too, since JSON can't hold them. Members keep
/// their file order.
pub fn value_at(text: &str, syntax: Syntax) -> std::result::Result<Value, (usize, usize)> {
    if syntax == Syntax::Json {
        // serde_json checks the text is strict JSON; its own numbers can be off by one digit,
        // so the value comes from the JSON5 parser, which reads floats exactly.
        serde_json::from_str::<de::IgnoredAny>(text)
            .map_err(|e| json_position(text, e.line(), e.column()))?;
    }
    json5_value(text)
}

/// serde_json counts bytes in a line; messages count characters, as json5 does.
fn json_position(text: &str, line: usize, column: usize) -> (usize, usize) {
    let column = column.max(1);
    let chars = text
        .split('\n')
        .nth(line.saturating_sub(1))
        .map_or(column, |l| {
            l.char_indices().filter(|(i, _)| *i < column).count()
        });
    (line.max(1), chars.max(1))
}

fn at(line: usize, column: usize) -> Error {
    Error::Message(format!("line {line}, column {column}"))
}

/// JSON5 through a visitor that refuses `NaN` and `Infinity`, which JSON can't hold.
fn json5_value(text: &str) -> std::result::Result<Value, (usize, usize)> {
    json5::from_str::<Json5Value>(text)
        .map(|v| v.0)
        .map_err(|e| match e.position() {
            Some(p) => (p.line + 1, p.column + 1),
            // Every json5 error carries a position; fall back to the end of the text.
            None => {
                let lines: Vec<&str> = text.split('\n').collect();
                let last = lines.last().map_or(0, |l| l.chars().count());
                (lines.len(), last + 1)
            }
        })
}

struct Json5Value(Value);

impl<'de> serde::Deserialize<'de> for Json5Value {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> std::result::Result<Self, D::Error> {
        deserializer.deserialize_any(ValueVisitor).map(Json5Value)
    }
}

struct ValueVisitor;

impl<'de> Visitor<'de> for ValueVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_bool<E>(self, v: bool) -> std::result::Result<Value, E> {
        Ok(Value::Bool(v))
    }

    fn visit_i64<E>(self, v: i64) -> std::result::Result<Value, E> {
        Ok(Value::from(v))
    }

    fn visit_u64<E>(self, v: u64) -> std::result::Result<Value, E> {
        Ok(Value::from(v))
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> std::result::Result<Value, E> {
        serde_json::Number::from_f64(v)
            .map(Value::Number)
            .ok_or_else(|| E::custom("NaN or Infinity"))
    }

    fn visit_str<E>(self, v: &str) -> std::result::Result<Value, E> {
        Ok(Value::String(v.to_string()))
    }

    fn visit_string<E>(self, v: String) -> std::result::Result<Value, E> {
        Ok(Value::String(v))
    }

    fn visit_unit<E>(self) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_none<E>(self) -> std::result::Result<Value, E> {
        Ok(Value::Null)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> std::result::Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(Json5Value(item)) = seq.next_element()? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    /// A key given twice keeps its last value at its first position, as `JSON.parse` does.
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> std::result::Result<Value, A::Error> {
        let mut members = Map::new();
        while let Some((key, Json5Value(value))) = map.next_entry::<String, Json5Value>()? {
            members.insert(key, value);
        }
        Ok(Value::Object(members))
    }
}

/// A changed document as Escadre writes it: two-space indent, members in document order, one
/// final newline. That's the layout of OpenClaw's own writer.
fn format(doc: &Map<String, Value>) -> Result<String> {
    serde_json::to_string_pretty(doc)
        .map(|text| text + "\n")
        .map_err(|e| Error::Message(e.to_string()))
}

/// `value` with object keys sorted by code point at every depth, pretty-printed, without a final
/// newline. Key resources hold this, so a reordering of keys is neither an update nor drift.
pub fn canonical(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let mut keys: Vec<&String> = map.keys().collect();
                keys.sort();
                Value::Object(
                    keys.into_iter()
                        .map(|k| (k.clone(), sorted(&map[k])))
                        .collect(),
                )
            }
            Value::Array(items) => Value::Array(items.iter().map(sorted).collect()),
            other => other.clone(),
        }
    }
    // A `Value` always serializes.
    serde_json::to_string_pretty(&sorted(value)).unwrap_or_default()
}

/// True when `text` is plain JSON (or only whitespace, which is `{}` either way): writing it
/// back loses no comments or JSON5 syntax.
pub fn is_plain_json(text: &str) -> bool {
    text.trim().is_empty() || serde_json::from_str::<Value>(text).is_ok()
}

/// The index of the element of `items` that `member == value` selects; an error when two do.
fn select(items: &[Value], member: &str, value: &str, path: &[Segment]) -> Result<Option<usize>> {
    let mut found = items
        .iter()
        .enumerate()
        .filter(|(_, item)| item.get(member).and_then(Value::as_str) == Some(value))
        .map(|(i, _)| i);
    let first = found.next();
    if found.next().is_some() {
        return Err(Error::Message(format!(
            "two entries in {} have {member} \"{value}\"",
            dotted(path)
        )));
    }
    Ok(first)
}

/// The canonical text of the value at `at`, `None` when a member or element is missing or a
/// segment meets the wrong type.
pub fn read_key(text: Option<&str>, at: &Pointer, syntax: Syntax) -> Result<Option<String>> {
    check_pointer(at, "read")?;
    let doc = Value::Object(parse(text, syntax)?);
    let mut node = &doc;
    for (i, segment) in at.0.iter().enumerate() {
        let next = match (segment, node) {
            (Segment::Key(key), Value::Object(map)) => map.get(key),
            (Segment::Select { member, value }, Value::Array(items)) => {
                select(items, member, value, &at.0[..i])?.map(|n| &items[n])
            }
            _ => None,
        };
        let Some(next) = next else { return Ok(None) };
        node = next;
    }
    Ok(Some(canonical(node)))
}

/// The document in `text` with `value` (canonical JSON text) at `at`. Missing members are created
/// as `{}`, or `[]` before a selector. The last segment replaces the member or element in place,
/// or adds it: a member at the end of its object, an element at the start of its array (OpenClaw
/// matches bindings in order, so Escadre's come first).
pub fn write_key(text: Option<&str>, at: &Pointer, value: &str, syntax: Syntax) -> Result<String> {
    check_pointer(at, "write")?;
    let target = at.dotted();
    let value: Value = serde_json::from_str(value)
        .map_err(|_| Error::Message(format!("can't write {target}: the value isn't JSON")))?;
    let mut doc = Value::Object(parse(text, syntax)?);
    let clash = |path: &[Segment], what: &str| {
        let node = if path.is_empty() {
            "the top level".to_string()
        } else {
            dotted(path)
        };
        Error::Message(format!("can't write {target}: {node} isn't {what}"))
    };
    let segments = &at.0;
    let mut node = &mut doc;
    for (i, segment) in segments.iter().enumerate() {
        let last = i + 1 == segments.len();
        let fresh = || match segments.get(i + 1) {
            Some(Segment::Select { .. }) => Value::Array(Vec::new()),
            _ => Value::Object(Map::new()),
        };
        node = match segment {
            Segment::Key(key) => {
                let Value::Object(map) = node else {
                    return Err(clash(&segments[..i], "an object"));
                };
                if last {
                    map.insert(key.clone(), value);
                    break;
                }
                map.entry(key.clone()).or_insert_with(fresh)
            }
            Segment::Select {
                member,
                value: wanted,
            } => {
                let Value::Array(items) = node else {
                    return Err(clash(&segments[..i], "a list"));
                };
                let found = select(items, member, wanted, &segments[..i])?;
                let marker = Value::String(wanted.clone());
                if last {
                    if value.get(member) != Some(&marker) {
                        return Err(Error::Message(format!(
                            "can't write {target}: its {member} isn't \"{wanted}\""
                        )));
                    }
                    match found {
                        Some(n) => items[n] = value,
                        None => items.insert(0, value),
                    }
                    break;
                }
                let n = match found {
                    Some(n) => n,
                    None => {
                        let mut element = Map::new();
                        element.insert(member.clone(), marker);
                        items.insert(0, Value::Object(element));
                        0
                    }
                };
                &mut items[n]
            }
        };
    }
    match doc {
        Value::Object(map) => format(&map),
        // The root starts as an object and `write_key` never replaces it.
        _ => Err(Error::Message(format!("can't write {target}"))),
    }
}

/// The document in `text` without the value at `at`, then without each ancestor on the way that
/// is now an empty object or array, deepest first (never the root). A missing target gives `text`
/// back unchanged, byte for byte; `None` when there's no text or the root is then `{}`.
pub fn remove_key(text: Option<&str>, at: &Pointer, syntax: Syntax) -> Result<Option<String>> {
    check_pointer(at, "remove")?;
    let Some(original) = text else {
        return Ok(None);
    };
    let mut doc = Value::Object(parse(text, syntax)?);
    if !remove_at(&mut doc, &at.0, &at.0, 0)? {
        return Ok(Some(original.to_string()));
    }
    match doc {
        Value::Object(map) if map.is_empty() => Ok(None),
        Value::Object(map) => format(&map).map(Some),
        // The root is an object, `parse` made sure.
        _ => Ok(Some(original.to_string())),
    }
}

/// Removes `rest` below `node` and prunes what it empties. `false` when the target is missing.
fn remove_at(node: &mut Value, all: &[Segment], rest: &[Segment], depth: usize) -> Result<bool> {
    let Some((segment, below)) = rest.split_first() else {
        return Ok(false);
    };
    match (segment, node) {
        (Segment::Key(key), Value::Object(map)) => {
            if below.is_empty() {
                return Ok(map.shift_remove(key).is_some());
            }
            let Some(child) = map.get_mut(key) else {
                return Ok(false);
            };
            if !remove_at(child, all, below, depth + 1)? {
                return Ok(false);
            }
            if is_empty_container(child) {
                map.shift_remove(key);
            }
            Ok(true)
        }
        (Segment::Select { member, value }, Value::Array(items)) => {
            let Some(n) = select(items, member, value, &all[..depth])? else {
                return Ok(false);
            };
            if below.is_empty() {
                items.remove(n);
                return Ok(true);
            }
            if !remove_at(&mut items[n], all, below, depth + 1)? {
                return Ok(false);
            }
            if is_empty_container(&items[n]) {
                items.remove(n);
            }
            Ok(true)
        }
        _ => Ok(false),
    }
}

fn is_empty_container(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}
