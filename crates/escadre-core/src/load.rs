use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::{Diagnostic, Location, PathSegment};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value as Json;

use crate::grammar::is_user;
use crate::schema::{CONFIG, Field, Shape};
use crate::yaml::{self, Key, Node, Pos, Value, YamlError};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawConfig {
    pub version: Option<i64>,
    /// M9: where state lives; `None` is the local backend.
    pub state: Option<RawState>,
    #[serde(default)]
    pub targets: IndexMap<String, RawTarget>,
    #[serde(default)]
    pub tools: IndexMap<String, RawTool>,
    #[serde(default)]
    pub channels: IndexMap<String, RawChannel>,
    /// M9: each person owner's channel IDs, keys as written.
    #[serde(default)]
    pub people: IndexMap<String, RawPerson>,
    pub agents: IndexMap<String, RawAgent>,
}

/// `state` as written. The shape check has already matched its keys to its `backend`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawState {
    pub backend: String,
    pub remote: Option<String>,
    pub prefix: Option<String>,
}

/// A person under `people`, as written.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawPerson {
    pub slack: Option<String>,
    pub telegram: Option<RawId>,
}

/// A channel as written. The shape check has already matched its keys to its `type`.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawChannel {
    #[serde(rename = "type")]
    pub kind: String,
    pub token: String,
    pub app_token: Option<String>,
    pub channel: Option<String>,
    pub chats: Option<Vec<RawId>>,
    pub users: Option<Vec<RawId>>,
    pub dm_only: Option<bool>,
}

/// A channel, chat or user ID: YAML integers and strings both work.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(untagged)]
pub enum RawId {
    Int(i64),
    Str(String),
}

impl RawId {
    /// The ID as text: an integer in decimal.
    pub fn text(&self) -> String {
        match self {
            RawId::Int(n) => n.to_string(),
            RawId::Str(s) => s.clone(),
        }
    }
}

/// Machines (`hosts`) or a provider account (`api_key`); the resolver checks it's exactly one.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawTarget {
    pub hosts: Option<Vec<String>>,
    pub user: Option<String>,
    pub port: Option<i64>,
    pub identity: Option<String>,
    /// `${VAR}`: the variable holding the account's key.
    pub api_key: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawTool {
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub env: Option<IndexMap<String, String>>,
    pub url: Option<String>,
    pub headers: Option<IndexMap<String, String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawAgent {
    pub provider: String,
    /// M9: an email, a `@handle` or a `@org/team`.
    pub owner: Option<String>,
    /// M9: `private` or `shared`; unset means `shared`.
    pub audience: Option<String>,
    /// A target name or `local`; unset means `local`.
    pub on: Option<String>,
    pub role: String,
    pub workspace: Option<String>,
    pub model: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub rights: RawRights,
    /// Channel names, in order.
    #[serde(default)]
    pub listens: Vec<String>,
    pub budget: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawRights {
    #[serde(default)]
    pub allow: Vec<String>,
    #[serde(default)]
    pub ask: Vec<String>,
    #[serde(default)]
    pub deny: Vec<String>,
}

pub struct LoadedConfig {
    /// Absolute path of the config file.
    pub path: PathBuf,
    /// Its directory: relative paths and the state file live here.
    pub dir: PathBuf,
    /// How locations name the file, e.g. `escadre.yaml`.
    pub display_path: String,
    pub raw: RawConfig,
    root: Node,
    /// Files `import` is about to write (role files and skill files), read instead of the disk
    /// while it checks the config it would write.
    pub overlay: BTreeMap<PathBuf, String>,
}

pub struct LoadOutcome {
    pub config: Option<LoadedConfig>,
    pub diagnostics: Vec<Diagnostic>,
}

impl LoadedConfig {
    /// Where `path` points in the file: the key of the last segment (the item for an index),
    /// or the nearest ancestor that exists.
    pub fn locate(&self, path: &[PathSegment]) -> Location {
        locate(&self.root, &self.display_path, path)
    }

    /// Whether the file writes `key` at its root, even with an empty value (`people: {}`).
    pub(crate) fn has_root_key(&self, key: &str) -> bool {
        matches!(&self.root.value, Value::Map(entries) if entries.iter().any(|(k, _)| k.text == key))
    }

    /// The config file's name, e.g. `escadre.yaml`.
    pub fn file_name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }
}

fn locate(root: &Node, file: &str, path: &[PathSegment]) -> Location {
    let mut node = root;
    let mut pos = root.pos;
    for segment in path {
        let next = match (segment, &node.value) {
            (PathSegment::Key(key), Value::Map(entries)) => entries
                .iter()
                .find(|(k, _)| k.text == *key)
                .map(|(k, child)| (k.pos, child)),
            (PathSegment::Index(i), Value::Seq(items)) => {
                items.get(*i).map(|child| (child.pos, child))
            }
            _ => None,
        };
        let Some((at, child)) = next else { break };
        pos = at;
        node = child;
    }
    Location {
        file: file.to_string(),
        line: pos.line,
        col: pos.col,
    }
}

/// The nearest `escadre.yaml` in `cwd` or any of its parents.
pub fn find_config(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .map(|dir| dir.join("escadre.yaml"))
        .find(|candidate| candidate.is_file())
}

/// `config/not-found`, also used when no `escadre.yaml` is found in any parent directory.
pub fn config_not_found() -> Diagnostic {
    Diagnostic::error(
        "config/not-found",
        "can't find escadre.yaml here or in any parent directory",
    )
    .with_fix("create it, or pass --config <path>")
}

/// Reads, parses and shape-checks `path`. `display_path` is how diagnostics name the file.
pub fn load_config(path: &Path, display_path: &str) -> LoadOutcome {
    let Ok(source) = std::fs::read_to_string(path) else {
        return LoadOutcome {
            config: None,
            diagnostics: vec![config_not_found()],
        };
    };
    load_config_source(&source, path, display_path)
}

/// `load_config` on `source`, the text `path` would hold, so `import` can check the config it
/// would write before it writes it. A leading byte order mark reads like none.
pub fn load_config_source(source: &str, path: &Path, display_path: &str) -> LoadOutcome {
    let fail = |diagnostic: Diagnostic| LoadOutcome {
        config: None,
        diagnostics: vec![diagnostic],
    };
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let at = |pos: Pos| Location {
        file: display_path.to_string(),
        line: pos.line,
        col: pos.col,
    };
    let mut root = match yaml::parse(source) {
        Ok(root) => root,
        Err(YamlError::Syntax { message, pos }) => {
            let mut d = Diagnostic::error("config/syntax", message).with_location(at(pos));
            if let Some(fix) = quote_fix(source, pos) {
                d = d.with_fix(fix);
            }
            return fail(d);
        }
        Err(YamlError::DuplicateKey { key, pos }) => {
            return fail(
                Diagnostic::error("config/duplicate-key", format!("duplicate key \"{key}\""))
                    .with_location(at(pos)),
            );
        }
        Err(YamlError::MultipleDocuments { pos }) => {
            return fail(
                Diagnostic::error(
                    "config/multiple-documents",
                    "escadre.yaml must contain a single document",
                )
                .with_fix("remove the extra --- separators")
                .with_location(at(pos)),
            );
        }
        Err(YamlError::Invalid { message, pos }) => {
            return fail(Diagnostic::error("config/invalid", message).with_location(at(pos)));
        }
    };
    if root.value == Value::Null {
        root.value = Value::Map(Vec::new());
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(diagnostic) = newer_version(&root) {
        let location = locate(&root, display_path, &diagnostic.path);
        return fail(diagnostic.with_location(location));
    }
    let mut diagnostics = Vec::new();
    check(&root, &CONFIG, &mut Vec::new(), &name, &mut diagnostics);
    if !diagnostics.is_empty() {
        for d in &mut diagnostics {
            d.location = Some(locate(&root, display_path, &d.path));
            if let [PathSegment::Key(first), PathSegment::Key(agent), ..] = d.path.as_slice()
                && first == "agents"
            {
                d.agent = Some(agent.clone());
            }
        }
        return LoadOutcome {
            config: None,
            diagnostics,
        };
    }
    let raw = match serde_json::from_value::<RawConfig>(to_json(&root)) {
        Ok(raw) => raw,
        Err(error) => return fail(Diagnostic::error("config/invalid", error.to_string())),
    };
    let path = path.to_path_buf();
    let dir = path.parent().map(Path::to_path_buf).unwrap_or_default();
    LoadOutcome {
        config: Some(LoadedConfig {
            path,
            dir,
            display_path: display_path.to_string(),
            raw,
            root,
            overlay: BTreeMap::new(),
        }),
        diagnostics: Vec::new(),
    }
}

/// Whether the config at `path` keeps its state in git (`state.backend: git`), read from its
/// YAML alone, so a file that doesn't load still says where its state lives: `doctor` then never
/// reads `.escadre/state.json` for it (M9 spec §7.9). A file that isn't YAML counts as one that
/// does (review-task-17 m2).
pub fn names_git_backend(path: &Path) -> bool {
    let Ok(source) = std::fs::read_to_string(path) else {
        return false;
    };
    // A file that isn't YAML may say git, so it's taken as saying it (fails closed).
    let Ok(root) = yaml::parse(source.strip_prefix('\u{feff}').unwrap_or(&source)) else {
        return true;
    };
    fn entry<'a>(node: &'a Node, key: &str) -> Option<&'a Node> {
        match &node.value {
            Value::Map(entries) => entries.iter().find(|(k, _)| k.text == key).map(|(_, v)| v),
            _ => None,
        }
    }
    entry(&root, "state")
        .and_then(|state| entry(state, "backend"))
        .is_some_and(|backend| backend.value == Value::Str("git".into()))
}

/// `load_config_source` as `import` reads `escadre.yaml` (DECISIONS 91 (a)): a file without an
/// `agents` key (only `targets:`, only `version: 1`) loads as if it ended with `agents: {}`, since
/// import adds the section itself. The text import edits stays as it is. Where that can't be
/// appended (a flow map), M1's error says how to add it.
pub fn load_import_config(source: &str, path: &Path, display_path: &str) -> LoadOutcome {
    let mut loaded = load_config_source(source, path, display_path);
    let missing = |d: &Diagnostic| {
        d.code == "config/missing-key" && d.path.is_empty() && d.message.ends_with("\"agents\"")
    };
    if !loaded.diagnostics.iter().any(missing) {
        return loaded;
    }
    let newline = match source.is_empty() || source.ends_with('\n') {
        true => "",
        false => "\n",
    };
    let appended = load_config_source(
        &format!("{source}{newline}agents: {{}}\n"),
        path,
        display_path,
    );
    if appended.config.is_some() {
        return appended;
    }
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    for d in loaded.diagnostics.iter_mut().filter(|d| missing(d)) {
        d.fix = Some(format!("write agents: {{}} in {name}"));
    }
    loaded
}

/// M9 spec §3.1's fix for an `owner` written with a bare `@`.
const QUOTE_OWNER: &str = "put values that start with @ in quotes, for example owner: \"@alice\"";

/// The fix when the error points at a plain scalar starting with `@`, which YAML reserves: M9 spec
/// §3.1's for an `owner` value, `quote it: "@alice":` for a key (hidden when it looks like a
/// secret), and M3's `quote it: provider: "@escadre/codex"` for any other value (inside a flow
/// list or map, just the quoted value).
fn quote_fix(source: &str, pos: Pos) -> Option<String> {
    let line = source.lines().nth(pos.line.checked_sub(1)?)?;
    let start = line.char_indices().nth(pos.col.checked_sub(1)?)?.0;
    let rest = &line[start..];
    if !rest.starts_with('@') {
        return None;
    }
    // What comes before the value's `:`: `provider`, `- owner`, `reviewer: { owner`.
    let before = line[..start]
        .trim_end()
        .strip_suffix(':')
        .map(str::trim_end);
    let parent = before.and_then(|key| key.rsplit([' ', '\t', '{', '[', ',']).next());
    if parent.map(|key| key.trim_matches(['"', '\''])) == Some("owner") {
        return Some(QUOTE_OWNER.into());
    }
    let value = &rest[..rest.find([',', ']', '}']).unwrap_or(rest.len())];
    let value = value.find(" #").map_or(value, |i| &value[..i]).trim_end();
    let quote = |value: &str| format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
    if let Some(key) = value
        .strip_suffix(':')
        .or_else(|| value.split_once(": ").map(|(key, _)| key))
    {
        // DECISIONS 130 (d): a key that looks like a secret is never shown.
        return Some(if looks_secret(key) {
            format!("quote the key {NOT_SHOWN}")
        } else {
            format!("quote it: {}:", quote(key))
        });
    }
    let quoted = quote(value);
    let key = before
        .map(|key| key.trim().trim_start_matches("- ").trim())
        .filter(|key| !key.is_empty() && !key.contains([' ', '{', '[', ',']));
    Some(match key {
        Some(key) => format!("quote it: {key}: {quoted}"),
        None => format!("quote it: {quoted}"),
    })
}

fn newer_version(root: &Node) -> Option<Diagnostic> {
    let Value::Map(entries) = &root.value else {
        return None;
    };
    let (_, node) = entries.iter().find(|(k, _)| k.text == "version")?;
    match node.value {
        Value::Int(version) if version > 1 => Some(
            Diagnostic::error(
                "config/version",
                format!("escadre.yaml uses format version {version}, this escadre supports 1"),
            )
            .with_fix("upgrade escadre")
            .with_path(vec!["version".into()]),
        ),
        _ => None,
    }
}

/// `agents.reviewer.skills[0]`; the file name for the root.
pub(crate) fn dotted(path: &[PathSegment], file_name: &str) -> String {
    let mut out = String::new();
    for segment in path {
        match segment {
            PathSegment::Key(key) if out.is_empty() => out.push_str(key),
            PathSegment::Key(key) => {
                out.push('.');
                out.push_str(key);
            }
            PathSegment::Index(i) => out.push_str(&format!("[{i}]")),
        }
    }
    if out.is_empty() {
        file_name.to_string()
    } else {
        out
    }
}

fn check(
    node: &Node,
    shape: &Shape,
    path: &mut Vec<PathSegment>,
    file: &str,
    out: &mut Vec<Diagnostic>,
) {
    let wrong = |expected: &str, path: &[PathSegment]| {
        Diagnostic::error(
            "config/wrong-type",
            format!("{} should be {expected}", dotted(path, file)),
        )
        .with_path(path.to_vec())
    };
    match (shape, &node.value) {
        (Shape::Int, Value::Int(_))
        | (Shape::Str, Value::Str(_))
        | (Shape::Bool, Value::Bool(_))
        | (Shape::Id, Value::Int(_) | Value::Str(_)) => {}
        (Shape::User, Value::Str(user)) if !is_user(user) => out.push(
            Diagnostic::error(
                "config/invalid",
                format!("\"{user}\" isn't a valid user name"),
            )
            .with_fix(
                "start with a lowercase letter or _, then use lowercase letters, digits, _, . or -",
            )
            .with_path(path.clone()),
        ),
        (Shape::User, Value::Str(_)) => {}
        (Shape::Int | Shape::Id, Value::Float(_)) => out.push(
            Diagnostic::error(
                "config/invalid",
                format!("{} should be a whole number", dotted(path, file)),
            )
            .with_path(path.clone()),
        ),
        (Shape::Int, _) => out.push(wrong("a number", path)),
        (Shape::Bool, _) => out.push(wrong("true or false", path)),
        (Shape::Id, _) => out.push(wrong("a string or a number", path)),
        (Shape::Str | Shape::User, _) => out.push(wrong("a string", path)),
        (Shape::List(item), Value::Seq(items)) => {
            for (i, child) in items.iter().enumerate() {
                path.push(PathSegment::Index(i));
                check(child, item, path, file, out);
                path.pop();
            }
        }
        (Shape::List(_), _) => out.push(wrong("a list", path)),
        (Shape::MapOf(value), Value::Map(entries)) => {
            for (key, child) in entries {
                path.push(PathSegment::Key(key.text.clone()));
                check(child, value, path, file, out);
                path.pop();
            }
        }
        (Shape::Union(union), Value::Map(entries)) => {
            let tag = entries.iter().find(|(k, _)| k.text == union.tag);
            let fields: &[Field] = match tag.map(|(_, node)| &node.value) {
                None => {
                    out.push(
                        Diagnostic::error(
                            "config/missing-key",
                            format!("{} is missing \"{}\"", dotted(path, file), union.tag),
                        )
                        .with_path(path.clone()),
                    );
                    return;
                }
                Some(Value::Str(kind)) => {
                    match union.branches.iter().find(|(name, _)| name == kind) {
                        Some((_, fields)) => fields,
                        None => {
                            let mut tag_path = path.clone();
                            tag_path.push(PathSegment::Key(union.tag.into()));
                            out.push((union.unknown)(kind).with_path(tag_path));
                            return;
                        }
                    }
                }
                Some(_) => {
                    let mut tag_path = path.clone();
                    tag_path.push(PathSegment::Key(union.tag.into()));
                    out.push(wrong("a string", &tag_path));
                    return;
                }
            };
            check_fields(entries, fields, path, file, out);
        }
        (Shape::Object(fields), Value::Map(entries)) => {
            check_fields(entries, fields, path, file, out)
        }
        (Shape::OneOf(branches), Value::Map(entries)) => {
            let has = |key: &str| entries.iter().any(|(k, _)| k.text == key);
            let chosen: Vec<&&[Field]> = branches
                .iter()
                .filter(|fields| fields.first().is_some_and(|f| has(f.key)))
                .collect();
            match chosen.as_slice() {
                [only] => check_fields(entries, only, path, file, out),
                // Both kinds or neither: the keys of every branch, none required. The resolver
                // says which kind is wanted.
                _ => {
                    let all: Vec<Field> = branches
                        .iter()
                        .flat_map(|fields| fields.iter())
                        .map(|f| Field {
                            key: f.key,
                            shape: f.shape.clone(),
                            required: false,
                        })
                        .collect();
                    check_fields(entries, &all, path, file, out)
                }
            }
        }
        (Shape::MapOf(_) | Shape::Object(_) | Shape::Union(_) | Shape::OneOf(_), _) => {
            out.push(wrong("a map", path))
        }
    }
}

/// Each entry against its field (unknown keys get M1's "did you mean"), then the missing required keys.
fn check_fields(
    entries: &[(Key, Node)],
    fields: &[Field],
    path: &mut Vec<PathSegment>,
    file: &str,
    out: &mut Vec<Diagnostic>,
) {
    for (key, child) in entries {
        path.push(PathSegment::Key(key.text.clone()));
        match fields.iter().find(|f| f.key == key.text) {
            Some(field) => check(child, &field.shape, path, file, out),
            None => {
                let mut d = Diagnostic::error(
                    "config/unknown-key",
                    format!("unknown key \"{}\"", key.text),
                )
                .with_path(path.clone());
                if let Some(known) = closest(&key.text, fields.iter().map(|f| f.key)) {
                    d = d.with_fix(format!("did you mean \"{known}\"?"));
                }
                out.push(d);
            }
        }
        path.pop();
    }
    for field in fields.iter().filter(|f| f.required) {
        if !entries.iter().any(|(k, _)| k.text == field.key) {
            out.push(
                Diagnostic::error(
                    "config/missing-key",
                    format!("{} is missing \"{}\"", dotted(path, file), field.key),
                )
                .with_path(path.clone()),
            );
        }
    }
}

/// The known key closest to `unknown` at Levenshtein distance 2 or less; the first one wins a tie.
fn closest<'a>(unknown: &str, known: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    known
        .map(|candidate| (strsim::levenshtein(unknown, candidate), candidate))
        .filter(|(distance, _)| *distance <= 2)
        .min_by_key(|(distance, _)| *distance)
        .map(|(_, candidate)| candidate)
}

/// `source` read as the config is (YAML 1.2, so `on` is a string, never `true`), as JSON; `None`
/// when it doesn't parse. The example's tests read its GitHub workflow with it (M9 spec §11).
pub fn parse_yaml(source: &str) -> Option<Json> {
    yaml::parse(source).ok().map(|root| to_json(&root))
}

fn to_json(node: &Node) -> Json {
    match &node.value {
        Value::Null => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(n) => Json::from(*n),
        Value::Float(f) => serde_json::Number::from_f64(*f).map_or(Json::Null, Json::Number),
        Value::Str(s) => Json::String(s.clone()),
        Value::Seq(items) => Json::Array(items.iter().map(to_json).collect()),
        Value::Map(entries) => Json::Object(
            entries
                .iter()
                .map(|(k, v)| (k.text.clone(), to_json(v)))
                .collect(),
        ),
    }
}
