//! `state push`'s file checks (M9 spec §7.10 steps 1 to 3): a file is pushed only when it is
//! state, strictly, and holds nothing that looks like a secret. Messages name where a field is,
//! never what it holds: a key shows only when it's a plain word that doesn't look like a secret,
//! else by its position.

use escadre_provider::kit::grammar::{is_name, is_variable_name};
use escadre_provider::kit::import::looks_secret;
use escadre_provider::{Diagnostic, Error, Result};
use serde_json::{Map, Value};

use crate::git::is_printable;
use crate::grammar::is_user;
use crate::inputs::INPUT_KEYS;
use crate::rights::parse_right;
use crate::state::{State, state_value, unreadable};
use crate::targets::parse_host;
use crate::team::owner_kind;

/// Token prefixes M4 and M6 know (`secret/format`), and GitHub's.
const TOKEN_PREFIXES: [&str; 5] = ["xoxb-", "xapp-", "sk-ant-", "ghp_", "github_pat_"];

/// The shortest configured value `state push` looks for.
const SHORTEST_VALUE: usize = 6;

/// The longest label `state push` takes.
const LABEL_MAX: usize = 300;
/// The longest workspace a record holds.
const PATH_MAX: usize = 4096;

/// The longest key a message names.
const KEY_MAX: usize = 64;

/// What an object in a state file is, and the fields it may hold.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    Root,
    Agent,
    Rights,
    Resource,
    Retiring,
    Released,
}

impl Shape {
    fn fields(self) -> &'static [&'static str] {
        match self {
            Shape::Root => &["version", "agents", "released", "imported"],
            Shape::Agent => &[
                "provider",
                "target",
                "workspace",
                "owner",
                "audience",
                "rights",
                "listens",
                "inputs",
                "resources",
                "retiring",
            ],
            Shape::Rights => &["allow", "ask", "deny"],
            Shape::Resource => &[
                "label", "folder", "host", "user", "port", "account", "channel", "bot", "vars",
                "hash",
            ],
            Shape::Retiring => &["provider", "target", "resources"],
            Shape::Released => &[
                "bot", "channel", "agent", "provider", "target", "host", "files",
            ],
        }
    }
}

/// One object of the file, in document order.
struct Node<'v> {
    shape: Shape,
    /// Where it is, as messages name it (`agents.reviewer.resources[0]`); empty at the root.
    path: String,
    /// The key it's stored under, for an agent (its name) and a resource (its id).
    key: Option<&'v str>,
    fields: &'v Map<String, Value>,
}

/// §7.10 steps 1 to 3 on `bytes`, the file `file` names, in order: it's JSON, no newer Escadre
/// wrote it, it has no unknown field, every field has its grammar, every resource id agrees with
/// its record's `host` and `account`, and no string looks like a secret or holds one of `values`
/// (the configured variables' values, from the environment and `.env`). Then it is read as state,
/// which the caller saves re-serialized. A `state/invalid` tells you to fix the file and push
/// again.
pub fn read_pushed(bytes: &[u8], file: &str, values: &[(String, String)]) -> Result<State> {
    let fix = format!("fix {file}, then rerun escadre state push");
    let value = state_value(bytes, file, &fix)?;
    let check = Check { file, values };
    let mut nodes = Vec::new();
    check.collect(&value, Shape::Root, String::new(), None, &mut nodes);
    let invalid =
        |message: String| Error::from(Diagnostic::error("state/invalid", message).with_fix(&fix));
    if let Some(message) = check.unknown_field(&nodes) {
        return Err(invalid(message));
    }
    if let Some((path, what)) = check.bad_field(&nodes) {
        return Err(invalid(format!("{file}: {path} isn't {what}")));
    }
    if let Some(path) = mismatched(&nodes) {
        return Err(invalid(format!(
            "{file}: {path} has an id that doesn't match its host or account"
        )));
    }
    if let Some(path) = check.secret(&nodes) {
        return Err(Diagnostic::error(
            "state/secret-in-file",
            format!("{file} has something that looks like a secret at {path}"),
        )
        .with_fix("remove it; state never holds secrets")
        .into());
    }
    serde_json::from_slice(bytes).map_err(|e| unreadable(e, file, &fix))
}

/// Where the first resource `user` is that isn't a user name, in `value`, a state read from
/// anywhere: a recorded user reaches `ssh -l` (DECISIONS 153 (f)), so every read checks it, not
/// only `state push`.
pub(crate) fn bad_user(value: &Value, file: &str) -> Option<String> {
    let check = Check { file, values: &[] };
    let mut nodes = Vec::new();
    check.collect(value, Shape::Root, String::new(), None, &mut nodes);
    nodes
        .iter()
        .filter(|node| node.shape == Shape::Resource)
        .find_map(|node| {
            let user = node.fields.get("user")?;
            check.bad_value(node.shape, "user", user, &join(&node.path, "user"))
        })
        .map(|(path, _)| path)
}

struct Check<'a> {
    file: &'a str,
    values: &'a [(String, String)],
}

impl Check<'_> {
    /// Every object of `value` whose shape is known, `value` first, in document order. A field
    /// of the wrong type is left to the state's own reading.
    fn collect<'v>(
        &self,
        value: &'v Value,
        shape: Shape,
        path: String,
        key: Option<&'v str>,
        nodes: &mut Vec<Node<'v>>,
    ) {
        let Some(fields) = value.as_object() else {
            return;
        };
        nodes.push(Node {
            shape,
            path: path.clone(),
            key,
            fields,
        });
        for (field, child) in fields {
            let at = join(&path, field);
            match (shape, field.as_str()) {
                (Shape::Root, "agents" | "imported") => {
                    for (i, (name, agent)) in child.as_object().into_iter().flatten().enumerate() {
                        let at = format!("{at}{}", self.segment(name, i));
                        self.collect(agent, Shape::Agent, at, Some(name), nodes);
                    }
                }
                (Shape::Root, "released") => {
                    for (i, item) in child.as_array().into_iter().flatten().enumerate() {
                        self.collect(item, Shape::Released, format!("{at}[{i}]"), None, nodes);
                    }
                }
                (Shape::Agent, "rights") => self.collect(child, Shape::Rights, at, None, nodes),
                (Shape::Agent, "retiring") => self.collect(child, Shape::Retiring, at, None, nodes),
                (Shape::Agent | Shape::Retiring, "resources") => {
                    for (i, (id, resource)) in child.as_object().into_iter().flatten().enumerate() {
                        let at = format!("{at}[{i}]");
                        self.collect(resource, Shape::Resource, at, Some(id), nodes);
                    }
                }
                _ => {}
            }
        }
    }

    /// The first field a node may not hold, as `state/invalid` says it.
    fn unknown_field(&self, nodes: &[Node]) -> Option<String> {
        let file = self.file;
        nodes.iter().find_map(|node| {
            let field = node
                .fields
                .keys()
                .find(|f| !node.shape.fields().contains(&f.as_str()))?;
            let name = match self.shown(field) {
                true => format!(" \"{field}\""),
                false => String::new(),
            };
            let at = match node.path.is_empty() {
                true => String::new(),
                false => format!(" at {}", node.path),
            };
            Some(format!("{file} has an unknown field{name}{at}"))
        })
    }

    /// The first field whose grammar doesn't hold: where it is, and what it isn't.
    fn bad_field(&self, nodes: &[Node]) -> Option<(String, &'static str)> {
        nodes.iter().find_map(|node| {
            let key = match (node.shape, node.key) {
                (Shape::Agent, Some(name)) if !is_name(name) => Some("an agent name"),
                (Shape::Resource, Some(id)) if !is_resource_id(id) => Some("a resource id"),
                _ => None,
            };
            if let Some(what) = key {
                return Some((node.path.clone(), what));
            }
            node.fields.iter().find_map(|(field, value)| {
                self.bad_value(node.shape, field, value, &join(&node.path, field))
            })
        })
    }

    /// `value`'s grammar as `field` of a `shape`, at `path`.
    fn bad_value(
        &self,
        shape: Shape,
        field: &str,
        value: &Value,
        path: &str,
    ) -> Option<(String, &'static str)> {
        let one = |ok: fn(&str) -> bool, what: &'static str| {
            (!value.as_str().is_some_and(ok)).then(|| (path.to_string(), what))
        };
        let each = |ok: fn(&str) -> bool, what: &'static str| {
            value
                .as_array()
                .into_iter()
                .flatten()
                .enumerate()
                .find_map(|(i, item)| {
                    (!item.as_str().is_some_and(ok)).then(|| (format!("{path}[{i}]"), what))
                })
        };
        match (shape, field) {
            (Shape::Agent | Shape::Retiring | Shape::Released, "provider") => {
                one(is_name, "a provider name")
            }
            (Shape::Agent | Shape::Retiring | Shape::Released, "target") => {
                one(is_name, "a target name")
            }
            (Shape::Agent, "owner") => one(
                |owner| owner_kind(owner).is_some(),
                "an email, a @handle or a @org/team",
            ),
            (Shape::Agent, "audience") => one(
                |audience| audience == "private",
                "private (a shared agent's record has no audience)",
            ),
            (Shape::Agent, "listens") => each(is_name, "a channel name"),
            (Shape::Agent, "inputs") => {
                let inputs = value.as_object().into_iter().flatten().enumerate();
                inputs.into_iter().find_map(|(i, (key, digest))| {
                    let at = format!("{path}{}", self.segment(key, i));
                    if !INPUT_KEYS.contains(&key.as_str()) {
                        return Some((at, "an input key"));
                    }
                    (!digest.as_str().is_some_and(is_hash)).then_some((at, "a sha256 hash"))
                })
            }
            (Shape::Rights, _) => each(is_right, "a right"),
            (Shape::Agent, "workspace") | (Shape::Resource, "folder") => one(
                |w| w.starts_with('/') && is_printable(w) && w.chars().count() <= PATH_MAX,
                "an absolute path of at most 4096 characters",
            ),
            (Shape::Resource, "label") => one(
                |label| is_printable(label) && label.chars().count() <= LABEL_MAX,
                "a printable label of at most 300 characters",
            ),
            (Shape::Resource | Shape::Released, "host") => {
                one(|host| parse_host(host).is_ok(), "a host")
            }
            (Shape::Resource, "user") => one(is_user, "a user name"),
            (Shape::Resource, "port") => (!value
                .as_u64()
                .is_some_and(|port| (1..=u64::from(u16::MAX)).contains(&port)))
            .then(|| (path.to_string(), "a port")),
            (Shape::Resource, "account") | (Shape::Resource | Shape::Released, "bot") => {
                one(is_variable_name, "a variable name")
            }
            (Shape::Resource, "vars") => each(is_variable_name, "a variable name"),
            (Shape::Resource | Shape::Released, "channel") => one(is_name, "a channel name"),
            (Shape::Resource, "hash") => one(is_hash, "a sha256 hash"),
            (Shape::Released, "agent") => one(is_name, "an agent name"),
            (Shape::Released, "files") => each(is_resource_id, "a resource id"),
            _ => None,
        }
    }

    /// Where the first string, a key included, that looks like a secret is. `hash` and `inputs`
    /// values aren't looked at: their grammar holds them to a digest.
    fn secret(&self, nodes: &[Node]) -> Option<String> {
        nodes.iter().find_map(|node| {
            if node.key.is_some_and(|key| self.looks_secret(key)) {
                return Some(node.path.clone());
            }
            node.fields.iter().find_map(|(field, value)| {
                let at = join(&node.path, field);
                match (node.shape, field.as_str()) {
                    // Their own nodes.
                    (Shape::Root, "agents" | "imported" | "released")
                    | (Shape::Agent, "rights" | "retiring")
                    | (Shape::Agent | Shape::Retiring, "resources")
                    | (Shape::Resource, "hash") => None,
                    (Shape::Agent, "inputs") => {
                        let mut keys = value.as_object().into_iter().flatten().map(|(k, _)| k);
                        keys.position(|key| self.looks_secret(key))
                            .map(|i| format!("{at}[{i}]"))
                    }
                    _ => self.secret_in(value, at),
                }
            })
        })
    }

    /// Where in `value`, at `path`, the first string that looks like a secret is.
    fn secret_in(&self, value: &Value, path: String) -> Option<String> {
        match value {
            Value::String(text) => self.looks_secret(text).then_some(path),
            Value::Array(items) => items
                .iter()
                .enumerate()
                .find_map(|(i, item)| self.secret_in(item, format!("{path}[{i}]"))),
            Value::Object(fields) => fields.iter().enumerate().find_map(|(i, (key, item))| {
                if self.looks_secret(key) {
                    return Some(format!("{path}[{i}]"));
                }
                self.secret_in(item, format!("{path}{}", self.segment(key, i)))
            }),
            _ => None,
        }
    }

    /// The kit's rule (DECISIONS 107), M4's and GitHub's token shapes, or a configured value.
    fn looks_secret(&self, text: &str) -> bool {
        looks_secret(text)
            || TOKEN_PREFIXES.iter().any(|prefix| text.contains(prefix))
            || has_telegram_token(text)
            || self.values.iter().any(|(_, value)| {
                value.chars().count() >= SHORTEST_VALUE && text.contains(value.as_str())
            })
    }

    /// Whether a message may name `key`: a plain word that doesn't look like a secret.
    fn shown(&self, key: &str) -> bool {
        (1..=KEY_MAX).contains(&key.len())
            && key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
            && !self.looks_secret(key)
    }

    /// How a path names the map entry `key`, the `i`th: `.key` when it may be shown, else `[i]`.
    fn segment(&self, key: &str, i: usize) -> String {
        match self.shown(key) {
            true => format!(".{key}"),
            false => format!("[{i}]"),
        }
    }
}

/// Where the first resource is whose id doesn't name where its record says it is.
fn mismatched(nodes: &[Node]) -> Option<String> {
    nodes
        .iter()
        .find(|node| {
            node.shape == Shape::Resource && node.key.is_some_and(|id| !agrees(id, node.fields))
        })
        .map(|node| node.path.clone())
}

/// Whether the resource id `id` agrees with its record, as only an apply writes them: `ssh://K/`
/// on host `K`, `api://V/` in account `V`, `file:` on this machine (DECISIONS 156 (c)).
fn agrees(id: &str, fields: &Map<String, Value>) -> bool {
    let named = |field: &str| fields.get(field).and_then(Value::as_str);
    let under = |scheme: &str, name: &str| {
        id.strip_prefix(scheme)
            .and_then(|rest| rest.strip_prefix(name))
            .is_some_and(|rest| rest.starts_with('/'))
    };
    match (named("host"), named("account")) {
        (Some(host), None) => under("ssh://", host),
        (None, Some(account)) => under("api://", account),
        (None, None) => id.starts_with("file:"),
        (Some(_), Some(_)) => false,
    }
}

/// `path.field`, or `field` at the root.
fn join(path: &str, field: &str) -> String {
    match path.is_empty() {
        true => field.to_string(),
        false => format!("{path}.{field}"),
    }
}

/// `/^sha256-[0-9a-f]{64}$/`.
fn is_hash(text: &str) -> bool {
    text.strip_prefix("sha256-").is_some_and(|hex| {
        hex.len() == 64
            && hex
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    })
}

/// A right as M1 writes it: only its canonical form parses.
fn is_right(text: &str) -> bool {
    parse_right(text).is_some()
}

/// `file:`, `ssh://` or `api://`, then printable characters.
fn is_resource_id(id: &str) -> bool {
    ["file:", "ssh://", "api://"]
        .iter()
        .any(|scheme| id.strip_prefix(scheme).is_some_and(|rest| !rest.is_empty()))
        && is_printable(id)
}

/// M4's Telegram token shape somewhere in `text`: digits, `:`, then 20 or more of
/// `A-Za-z0-9_-`.
fn has_telegram_token(text: &str) -> bool {
    let token = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-';
    let bytes = text.as_bytes();
    bytes.iter().enumerate().any(|(at, b)| {
        *b == b':'
            && at > 0
            && bytes[at - 1].is_ascii_digit()
            && bytes[at + 1..].iter().take_while(|b| token(b)).count() >= 20
    })
}
