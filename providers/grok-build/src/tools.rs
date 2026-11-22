//! Each of the agent's tools as an `[mcp_servers.<tool>]` table (M8 spec §9.3, §9.5). Grok Build
//! expands `${VAR}` in every field Escadre writes, so values stay as written. It also fills
//! `{{…}}` templates, so a literal `{{` in a tool value is an error, and how it reads a `$` outside
//! `${VAR}` isn't verified, so that is an error too.

use escadre_provider::kit::diagnostics::dotted;
use escadre_provider::kit::grammar::is_variable_name;
use escadre_provider::kit::import::{NAME_NOT_SHOWN, NOT_SHOWN, looks_secret};
use escadre_provider::kit::rights::Level;
use escadre_provider::kit::toml_write::{self as toml, Table, Value};
use escadre_provider::{AgentSpec, Diagnostic, PathSegment, ToolSpec};

use crate::NAME;
use crate::rights::server_level;

/// One table per tool, in agent order.
pub fn tables(agent: &AgentSpec) -> Vec<Table> {
    agent.tools.iter().map(|tool| table(agent, tool)).collect()
}

/// Stdio `command`, `args`, `env`; http `url`, `headers`; each only when it isn't empty. A server
/// its `<tool>.*` deny turns off ends with `enabled = false` instead of `env` or `headers`, so
/// Grok Build has no variable to expand for it.
fn table(agent: &AgentSpec, tool: &ToolSpec) -> Table {
    let off = server_level(&agent.rights, tool.name()) == Level::Deny;
    let mut entries: Vec<(String, Value)> = Vec::new();
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            entries.push(("command".into(), toml::str(command)));
            if !args.is_empty() {
                entries.push(("args".into(), Value::List(args.clone())));
            }
            if !off && !env.is_empty() {
                entries.push(("env".into(), inline(env)));
            }
        }
        ToolSpec::Http { url, headers, .. } => {
            entries.push(("url".into(), toml::str(url)));
            if !off && !headers.is_empty() {
                entries.push(("headers".into(), inline(headers)));
            }
        }
    }
    if off {
        entries.push(("enabled".into(), Value::Bool(false)));
    }
    Table {
        path: vec!["mcp_servers".into(), tool.name().into()],
        entries,
    }
}

/// An inline table of strings, keys in their order.
fn inline<'a>(pairs: impl IntoIterator<Item = (&'a String, &'a String)>) -> Value {
    Value::Map(
        pairs
            .into_iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect(),
    )
}

/// For each tool value, in agent order then field order: `grok-build/substitution` when it holds
/// `{{`, then `grok-build/variable` when it holds a `$` outside a closed `${…}`. A server its deny
/// turns off is checked too.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for tool in &agent.tools {
        for value in values(tool) {
            found.extend(substitution(&value));
            found.extend(dollar(&value));
        }
    }
    found
        .into_iter()
        .map(|d| d.with_agent(&agent.name))
        .collect()
}

/// A tool value and where `escadre.yaml` holds it.
struct Field<'a> {
    /// `["tools", "github", "args", 1]`, or up to `env` or `headers` when its key looks like a
    /// secret.
    path: Vec<PathSegment>,
    /// `tools.github.args[1]`, or `an entry of tools.github.env` when its key looks like a
    /// secret.
    shown: String,
    /// ` ` and [`NAME_NOT_SHOWN`] when its key looks like a secret, empty otherwise.
    marker: String,
    text: &'a str,
}

/// Every value of `tool`: stdio `command`, `args`, `env`; http `url`, `headers`.
fn values(tool: &ToolSpec) -> Vec<Field<'_>> {
    let base: Vec<PathSegment> = vec!["tools".into(), tool.name().into()];
    let plain = |rest: &[PathSegment], text| {
        let mut path = base.clone();
        path.extend_from_slice(rest);
        Field {
            shown: dotted(&path),
            path,
            marker: String::new(),
            text,
        }
    };
    // DECISIONS 80, 99: a key that looks like a secret is never quoted.
    let keyed = |field: &str, key: &str, text| {
        let mut path = base.clone();
        path.push(field.into());
        if looks_secret(key) {
            Field {
                shown: format!("an entry of {}", dotted(&path)),
                path,
                marker: format!(" {NAME_NOT_SHOWN}"),
                text,
            }
        } else {
            plain(&[field.into(), key.into()], text)
        }
    };
    let mut found = Vec::new();
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            found.push(plain(&["command".into()], command.as_str()));
            for (i, arg) in args.iter().enumerate() {
                found.push(plain(&["args".into(), i.into()], arg.as_str()));
            }
            for (key, value) in env {
                found.push(keyed("env", key, value.as_str()));
            }
        }
        ToolSpec::Http { url, headers, .. } => {
            found.push(plain(&["url".into()], url.as_str()));
            for (header, value) in headers {
                found.push(keyed("headers", header, value.as_str()));
            }
        }
    }
    found
}

/// The error for a value holding `{{`, naming its first template (up to the next `}}`, or to the
/// end of the value) unless it looks like a secret.
fn substitution(field: &Field) -> Option<Diagnostic> {
    let value = field.text;
    let rest = &value[value.find("{{")?..];
    let template = match rest[2..].find("}}") {
        Some(end) => &rest[..end + 4],
        None => rest,
    };
    let message = match looks_secret(template) {
        true => format!(
            "{NAME} would fill a template in {} {NOT_SHOWN}{}",
            field.shown, field.marker
        ),
        false => format!(
            "{NAME} would fill {template} in {}{}",
            field.shown, field.marker
        ),
    };
    Some(
        Diagnostic::error(format!("{NAME}/substitution"), message)
            .with_fix("remove the braces")
            .with_path(field.path.clone()),
    )
}

/// The text after the first `$` of `value` that doesn't start a closed `${…}`.
fn bare_dollar(value: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(found) = value[from..].find('$') {
        let at = from + found;
        let after = &value[at + 1..];
        match after.strip_prefix('{').and_then(|rest| rest.find('}')) {
            Some(end) => from = at + end + 3,
            None => return Some(after),
        }
    }
    None
}

/// `grok-build/variable` for a `$` outside a closed `${…}`: Grok Build expands `${VAR}` in every
/// field Escadre writes, but how it reads any other `$` isn't verified (DECISIONS 108 (a), 112
/// (c)). The name after it is quoted only when it's an M1 variable name that doesn't look like a
/// secret, which is checked first (DECISIONS 97).
fn dollar(field: &Field) -> Option<Diagnostic> {
    let after = bare_dollar(field.text)?;
    let (shown, marker) = (&field.shown, &field.marker);
    let end = after
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(after.len());
    let name = &after[..end];
    let (message, fix) = if looks_secret(name) {
        (
            format!("{NAME} may expand a $ in {shown} {NOT_SHOWN}{marker}"),
            "write ${NAME} and export that variable where you run grok".to_string(),
        )
    } else if is_variable_name(name) {
        (
            format!(
                "{NAME} may expand ${name} in {shown}, and Escadre can't confirm how it reads a $ outside ${{NAME}}{marker}"
            ),
            format!("write ${{{name}}} if it's a variable, or remove the $"),
        )
    } else {
        (
            format!("{NAME} may expand a $ in {shown}{marker}"),
            "write ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $".to_string(),
        )
    };
    Some(
        Diagnostic::error(format!("{NAME}/variable"), message)
            .with_fix(fix)
            .with_path(field.path.clone()),
    )
}
