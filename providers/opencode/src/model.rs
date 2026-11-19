//! The normal form of `W/opencode.json` (M8 spec §6.9, M7 spec §4's model rule): the file read
//! with JSON5 into §6.3's keys with the values Escadre writes, then written back in Escadre's key
//! order and layout. A file holding anything else normalizes to itself.
//!
//! OpenCode applies the last `permission` rule that matches, so only rule orders that change
//! nothing are normalized: the built-in keys, which match nothing else, go first in §6.4's order;
//! each server's rules stay together, servers in the order the file first names them, its
//! `<tool>_*` first and then its own tools by level. A server's tool written before its
//! `<tool>_*` loses to it, so such a file keeps its order and normalizes to itself.

use escadre_provider::kit::json_keys::Syntax;
use escadre_provider::kit::workspace;
use serde_json::{Map, Value};

use crate::config::{SCHEMA, description};
use crate::json;
use crate::rights::{self, BUILTIN_KEYS, Key};

pub fn normalize(text: &str) -> String {
    json::parse(text, Syntax::Json5)
        .ok()
        .and_then(|doc| render(&doc))
        .unwrap_or_else(|| text.to_string())
}

/// `doc` as Escadre writes it; `None` when it holds anything Escadre never writes.
fn render(doc: &Map<String, Value>) -> Option<String> {
    let top = ["$schema", "default_agent", "agent", "permission", "mcp"];
    if doc.keys().any(|key| !top.contains(&key.as_str())) {
        return None;
    }
    let mut out = Map::new();
    if let Some(schema) = doc.get("$schema") {
        if schema != SCHEMA {
            return None;
        }
        out.insert("$schema".into(), schema.clone());
    }
    if let Some(name) = doc.get("default_agent") {
        name.as_str()?;
        out.insert("default_agent".into(), name.clone());
    }
    if let Some(agents) = doc.get("agent") {
        let entries = agents
            .as_object()?
            .iter()
            .map(|(name, entry)| Some((name.clone(), agent(entry)?)))
            .collect::<Option<Map<String, Value>>>()?;
        insert_unless_empty(&mut out, "agent", entries);
    }
    if let Some(rules) = doc.get("permission") {
        insert_unless_empty(&mut out, "permission", permission(rules.as_object()?)?);
    }
    if let Some(servers) = doc.get("mcp") {
        let servers = servers
            .as_object()?
            .iter()
            .map(|(name, entry)| Some((name.clone(), server(entry.as_object()?)?)))
            .collect::<Option<Map<String, Value>>>()?;
        insert_unless_empty(&mut out, "mcp", servers);
    }
    Some(workspace::json(&Value::Object(out)))
}

/// Escadre omits empty objects.
fn insert_unless_empty(out: &mut Map<String, Value>, key: &str, value: Map<String, Value>) {
    if !value.is_empty() {
        out.insert(key.into(), Value::Object(value));
    }
}

/// An `agent` entry: `description` (one of the two Escadre writes), `mode` `primary`, `model`.
fn agent(entry: &Value) -> Option<Value> {
    let entry = entry.as_object()?;
    let valid = |key: &str, value: &Value| match key {
        "description" => [false, true]
            .into_iter()
            .any(|off| *value == *description(off)),
        "mode" => value == "primary",
        "model" => value.is_string(),
        _ => false,
    };
    in_order(entry, &["description", "mode", "model"], valid).map(Value::Object)
}

/// The members of `entry` in `order`, when every member is one of them and `valid`.
fn in_order(
    entry: &Map<String, Value>,
    order: &[&str],
    valid: impl Fn(&str, &Value) -> bool,
) -> Option<Map<String, Value>> {
    if entry.iter().any(|(key, value)| !valid(key, value)) {
        return None;
    }
    Some(
        order
            .iter()
            .filter_map(|key| Some((key.to_string(), entry.get(*key)?.clone())))
            .collect(),
    )
}

/// The rules in the order above, each at `allow`, `ask` or `deny`.
fn permission(rules: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut builtins: Vec<(usize, &str)> = Vec::new();
    // Each server's rules, ranked as Escadre writes them: its `<tool>_*`, then its tools by level.
    let mut servers: Vec<(&str, Vec<(u8, &str)>)> = Vec::new();
    for (name, value) in rules {
        let rank = match value.as_str()? {
            "allow" => 1,
            "ask" => 2,
            "deny" => 3,
            _ => return None,
        };
        match rights::key(name) {
            Key::Builtin => builtins.push((BUILTIN_KEYS.iter().position(|k| k == name)?, name)),
            Key::Server { tool, name: own } => {
                let at = match servers.iter().position(|(t, _)| *t == tool) {
                    Some(at) => at,
                    None => {
                        servers.push((tool, Vec::new()));
                        servers.len() - 1
                    }
                };
                let ranked = &mut servers[at].1;
                match own {
                    "*" if ranked.is_empty() => ranked.push((0, name)),
                    // A tool's rule before its `<tool>_*`: moving it would change what applies.
                    "*" => return None,
                    _ => ranked.push((rank, name)),
                }
            }
            Key::Other => return None,
        }
    }
    builtins.sort();
    let mut order: Vec<&str> = builtins.into_iter().map(|(_, name)| name).collect();
    for (_, mut ranked) in servers {
        ranked.sort_by_key(|(rank, _)| *rank);
        order.extend(ranked.into_iter().map(|(_, name)| name));
    }
    Some(
        order
            .into_iter()
            .map(|name| (name.to_string(), rules[name].clone()))
            .collect(),
    )
}

/// An `mcp` entry in §6.5's shapes, `environment` and `headers` omitted when empty.
fn server(entry: &Map<String, Value>) -> Option<Value> {
    let kind = entry.get("type")?.as_str()?;
    let keys = match kind {
        "local" => ["type", "command", "environment"],
        "remote" => ["type", "url", "headers"],
        _ => return None,
    };
    let mut normal = in_order(entry, &keys, |key, value| fits(kind, key, value))?;
    normal.retain(|_, value| value.as_object().is_none_or(|map| !map.is_empty()));
    Some(Value::Object(normal))
}

/// Whether `key` of an `mcp` entry of `kind` (`local` or `remote`) has the shape §6.5 gives it:
/// `command` a list of strings that isn't empty, `environment` and `headers` objects of strings,
/// `url` a string. Any other key doesn't fit, `type` aside.
pub fn fits(kind: &str, key: &str, value: &Value) -> bool {
    let strings = |value: &Value| {
        value
            .as_object()
            .is_some_and(|map| map.values().all(Value::is_string))
    };
    match (kind, key) {
        (_, "type") => true,
        ("local", "command") => value
            .as_array()
            .is_some_and(|parts| !parts.is_empty() && parts.iter().all(Value::is_string)),
        ("local", "environment") | ("remote", "headers") => strings(value),
        ("remote", "url") => value.is_string(),
        _ => false,
    }
}
