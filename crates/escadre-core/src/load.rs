use std::path::{Path, PathBuf};

use escadre_provider::{Diagnostic, Location, PathSegment};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::Value as Json;

use crate::grammar::is_user;
use crate::schema::{CONFIG, Shape};
use crate::yaml::{self, Node, Pos, Value, YamlError};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawConfig {
    pub version: Option<i64>,
    #[serde(default)]
    pub targets: IndexMap<String, RawTarget>,
    #[serde(default)]
    pub tools: IndexMap<String, RawTool>,
    pub agents: IndexMap<String, RawAgent>,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct RawTarget {
    pub hosts: Vec<String>,
    pub user: Option<String>,
    pub port: Option<i64>,
    pub identity: Option<String>,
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
    let fail = |diagnostic: Diagnostic| LoadOutcome {
        config: None,
        diagnostics: vec![diagnostic],
    };
    let Ok(source) = std::fs::read_to_string(path) else {
        return fail(config_not_found());
    };
    let at = |pos: Pos| Location {
        file: display_path.to_string(),
        line: pos.line,
        col: pos.col,
    };
    let mut root = match yaml::parse(&source) {
        Ok(root) => root,
        Err(YamlError::Syntax { message, pos }) => {
            let mut d = Diagnostic::error("config/syntax", message).with_location(at(pos));
            if let Some(fix) = quote_fix(&source, pos) {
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
            if let [PathSegment::Key(first), PathSegment::Key(agent), ..] = d.path.as_slice() {
                if first == "agents" {
                    d.agent = Some(agent.clone());
                }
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
        }),
        diagnostics: Vec::new(),
    }
}

/// `quote it: provider: "@escadre/codex"` when the error points at a plain value starting with `@`,
/// which YAML reserves. Inside a flow list or map, just the quoted value.
fn quote_fix(source: &str, pos: Pos) -> Option<String> {
    let line = source.lines().nth(pos.line.checked_sub(1)?)?;
    let start = line.char_indices().nth(pos.col.checked_sub(1)?)?.0;
    let rest = &line[start..];
    if !rest.starts_with('@') {
        return None;
    }
    let value = &rest[..rest.find([',', ']', '}']).unwrap_or(rest.len())];
    let value = value.find(" #").map_or(value, |i| &value[..i]).trim_end();
    let quoted = format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""));
    let key = line[..start]
        .trim_end()
        .strip_suffix(':')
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
        (Shape::Int, Value::Int(_)) | (Shape::Str, Value::Str(_)) => {}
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
        (Shape::Int, Value::Float(_)) => out.push(
            Diagnostic::error(
                "config/invalid",
                format!("{} should be a whole number", dotted(path, file)),
            )
            .with_path(path.clone()),
        ),
        (Shape::Int, _) => out.push(wrong("a number", path)),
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
        (Shape::Object(fields), Value::Map(entries)) => {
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
        (Shape::MapOf(_) | Shape::Object(_), _) => out.push(wrong("a map", path)),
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
