//! Each tool the agent keeps as an `mcpServers` entry (M8 spec §4.5). Gemini CLI expands `$VAR`
//! and `${VAR}` in `env` values only, so `${NAME}` stays as written there and is an error in any
//! other field, as is a literal `$` in `env` that Gemini CLI would expand.

use escadre_provider::kit::diagnostics::dotted;
use escadre_provider::kit::grammar::{first_variable, is_variable_name};
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::{AgentSpec, Diagnostic, PathSegment, Rights, ToolSpec};
use serde_json::{Map, Value};

use crate::NAME;
use crate::rights::{excluded, kept};

/// `mcpServers`: one entry per kept tool, in agent order. `None` when no tool is kept.
pub fn servers(agent: &AgentSpec) -> Option<Value> {
    let servers: Map<String, Value> = agent
        .tools
        .iter()
        .filter(|tool| kept(&agent.rights, tool.name()))
        .map(|tool| (tool.name().to_string(), server(tool, &agent.rights)))
        .collect();
    (!servers.is_empty()).then_some(Value::Object(servers))
}

/// stdio: `command`, `args`, `env`; http: `httpUrl`, `headers`; then `excludeTools`. Each only
/// when it isn't empty.
fn server(tool: &ToolSpec, rights: &Rights) -> Value {
    let mut entry = Map::new();
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            entry.insert("command".into(), command.as_str().into());
            if !args.is_empty() {
                entry.insert("args".into(), args.clone().into());
            }
            if !env.is_empty() {
                entry.insert("env".into(), object(env));
            }
        }
        ToolSpec::Http { url, headers, .. } => {
            entry.insert("httpUrl".into(), url.as_str().into());
            if !headers.is_empty() {
                entry.insert("headers".into(), object(headers));
            }
        }
    }
    let denied = excluded(rights, tool.name());
    if !denied.is_empty() {
        entry.insert("excludeTools".into(), denied.into());
    }
    Value::Object(entry)
}

/// A JSON object of strings, in the map's order.
fn object<'a>(entries: impl IntoIterator<Item = (&'a String, &'a String)>) -> Value {
    Value::Object(
        entries
            .into_iter()
            .map(|(key, value)| (key.clone(), value.as_str().into()))
            .collect(),
    )
}

/// `gemini-cli/variable` and `gemini-cli/dollar` for every tool of `agent`, a server left out
/// by a `<tool>.*` deny included, in agent order, then field order.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for tool in &agent.tools {
        let field = |segments: &[PathSegment]| {
            let mut path = vec!["tools".into(), tool.name().into()];
            path.extend_from_slice(segments);
            path
        };
        match tool {
            ToolSpec::Stdio {
                command, args, env, ..
            } => {
                found.extend(variable(field(&["command".into()]), command, true));
                for (i, arg) in args.iter().enumerate() {
                    found.extend(variable(field(&["args".into(), i.into()]), arg, true));
                }
                for (key, value) in env {
                    found.extend(dollar(field(&["env".into(), key.as_str().into()]), value));
                }
            }
            ToolSpec::Http { url, headers, .. } => {
                found.extend(variable(field(&["url".into()]), url, false));
                for (key, value) in headers {
                    let at = field(&["headers".into(), key.as_str().into()]);
                    found.extend(variable(at, value, false));
                }
            }
        }
    }
    found
        .into_iter()
        .map(|d| d.with_agent(&agent.name))
        .collect()
}

/// `gemini-cli/variable` for a `${` outside `env`. A stdio server can read the value from its
/// environment instead, when there is a whole `${NAME}` to pass.
fn variable(path: Vec<PathSegment>, value: &str, stdio: bool) -> Option<Diagnostic> {
    if !value.contains("${") {
        return None;
    }
    let name = first_variable(value).filter(|name| is_variable_name(name));
    let fix = match name {
        Some(name) if stdio && looks_secret(name) => {
            "pass it through env as a variable, since gemini-cli expands variables only there"
                .into()
        }
        Some(name) if stdio => format!("pass it through env as {name}: ${{{name}}}"),
        _ => "remove the variable, since gemini-cli can't read it from your environment".into(),
    };
    Some(
        Diagnostic::error(
            format!("{NAME}/variable"),
            format!(
                "gemini-cli expands variables only in env, not in {}",
                dotted(&path)
            ),
        )
        .with_fix(fix)
        .with_path(path),
    )
}

/// `gemini-cli/dollar` for the first `$` in an `env` value that Gemini CLI would expand and that
/// isn't a whole `${NAME}`: one followed by a letter, `_` or `{` (DECISIONS 97). The text after
/// it is quoted only when it's an M1 variable name that doesn't look like a secret; otherwise
/// the row names the field only, since that text may be part of a password (DECISIONS 61).
fn dollar(path: Vec<PathSegment>, value: &str) -> Option<Diagnostic> {
    let (shown, name) = literal_dollar(value)?;
    let at = dotted(&path);
    let (message, fix) = if looks_secret(name) {
        (
            format!("gemini-cli would expand a $ in {at} {NOT_SHOWN}"),
            "use ${NAME} here and set its value in your environment or .env".to_string(),
        )
    } else if is_variable_name(name) {
        (
            format!("gemini-cli would expand {shown} in {at}"),
            format!("write it as ${{{name}}} if it's a variable, or remove the $"),
        )
    } else {
        (
            format!("gemini-cli would expand a $ in {at}"),
            "use ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $"
                .to_string(),
        )
    };
    Some(
        Diagnostic::error(format!("{NAME}/dollar"), message)
            .with_fix(fix)
            .with_path(path),
    )
}

/// The first literal `$` Gemini CLI would expand in `value`, as it's written (`$HOME`,
/// `${HOME` without its `}`), and the name that follows it.
fn literal_dollar(value: &str) -> Option<(String, &str)> {
    let mut from = 0;
    while let Some(found) = value[from..].find('$') {
        let at = from + found;
        let rest = &value[at + 1..];
        if let Some(inner) = rest.strip_prefix('{') {
            match inner.find('}') {
                // A whole `${NAME}`, which Gemini CLI expands as Escadre means it to.
                Some(end) if is_variable_name(&inner[..end]) => {
                    from = at + 2 + end + 1;
                    continue;
                }
                _ => {
                    let name = name_at(inner);
                    return Some((format!("${{{name}"), name));
                }
            }
        }
        if rest.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') {
            let name = name_at(rest);
            return Some((format!("${name}"), name));
        }
        from = at + 1;
    }
    None
}

/// The letters, digits and `_` that start `text`.
fn name_at(text: &str) -> &str {
    let end = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    &text[..end]
}
