//! The agent's MCP servers in `W/.kimi-code/mcp.json` (M8 spec §8.5). Kimi takes literal
//! strings and expands no `${VAR}`, so Escadre writes the values of `env` and `headers` in, and a
//! variable anywhere else is `kimi/variable`, as is a `$` outside `${NAME}` in those values, since
//! that Kimi expands nothing is verified only from its schema.

use std::collections::BTreeMap;

use escadre_provider::kit::grammar::{fill, first_variable, is_variable_name, references};
use escadre_provider::kit::import::{NAME_NOT_SHOWN, NOT_SHOWN, looks_secret};
use escadre_provider::kit::workspace::json;
use escadre_provider::{AgentSpec, Diagnostic, PathSegment, Secret, ToolSpec};
use serde_json::{Map, Value};

use crate::rights::written;

/// The tools whose server `mcp.json` starts, in agent order.
fn servers(agent: &AgentSpec) -> impl Iterator<Item = &ToolSpec> {
    agent
        .tools
        .iter()
        .filter(|tool| written(&agent.rights, tool.name()))
}

/// `{ "mcpServers": { ... } }`, or `None` without a server to start.
pub(crate) fn mcp_json(agent: &AgentSpec) -> Option<String> {
    let mut servers = servers(agent).peekable();
    servers.peek()?;
    Some(document(servers, &agent.vars))
}

/// `{ "mcpServers": { ... } }` for `servers`, in their order, with the values of `vars` written
/// in.
pub(crate) fn document<'a>(
    servers: impl IntoIterator<Item = &'a ToolSpec>,
    vars: &BTreeMap<String, Secret>,
) -> String {
    let servers: Map<String, Value> = servers
        .into_iter()
        .map(|tool| (tool.name().to_string(), server(tool, vars)))
        .collect();
    let mut root = Map::new();
    root.insert("mcpServers".into(), Value::Object(servers));
    json(&Value::Object(root))
}

/// stdio: `command`, `args` and `env` when not empty; http: `url`, `headers` when not empty. No
/// `transport`: Kimi infers it from `command` or `url`.
fn server(tool: &ToolSpec, vars: &BTreeMap<String, Secret>) -> Value {
    let mut entries = Map::new();
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            entries.insert("command".into(), Value::String(command.clone()));
            if !args.is_empty() {
                let args = args.iter().cloned().map(Value::String).collect();
                entries.insert("args".into(), Value::Array(args));
            }
            if !env.is_empty() {
                entries.insert("env".into(), filled(env, vars));
            }
        }
        ToolSpec::Http { url, headers, .. } => {
            entries.insert("url".into(), Value::String(url.clone()));
            if !headers.is_empty() {
                entries.insert("headers".into(), filled(headers, vars));
            }
        }
    }
    Value::Object(entries)
}

/// `values` as an object, with their variables written in.
fn filled<'a>(
    values: impl IntoIterator<Item = (&'a String, &'a String)>,
    vars: &BTreeMap<String, Secret>,
) -> Value {
    let entries = values
        .into_iter()
        .map(|(key, value)| (key.clone(), Value::String(fill(value, vars))));
    Value::Object(entries.collect())
}

/// The variables of the `env` and `headers` values of each server `mcp.json` starts, in agent
/// order, each name once: what `apply` writes in.
pub(crate) fn materialized(agent: &AgentSpec) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    for tool in servers(agent) {
        let values = match tool {
            ToolSpec::Stdio { env, .. } => env.values(),
            ToolSpec::Http { headers, .. } => headers.values(),
        };
        for name in values.flat_map(|value| references(value)) {
            if !names.iter().any(|n| n == name) {
                names.push(name.to_string());
            }
        }
    }
    names
}

/// `kimi/variable` for each `command`, `args` or `url` value holding a variable, every tool in
/// agent order (a server left out included), at that value's path; then for each `env` or
/// `headers` value holding a bare `$`.
pub(crate) fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for tool in &agent.tools {
        let name = tool.name();
        let path = |keys: &[PathSegment]| {
            let mut path: Vec<PathSegment> = vec!["tools".into(), name.into()];
            path.extend_from_slice(keys);
            path
        };
        // Each value, its path, and the command-line field it fills; `None` for the URL.
        let mut values: Vec<(&str, Vec<PathSegment>, Option<String>)> = Vec::new();
        match tool {
            ToolSpec::Stdio { command, args, .. } => {
                values.push((command, path(&["command".into()]), Some("command".into())));
                for (i, arg) in args.iter().enumerate() {
                    let at = path(&["args".into(), i.into()]);
                    values.push((arg, at, Some(format!("args[{i}]"))));
                }
            }
            ToolSpec::Http { url, .. } => values.push((url, path(&["url".into()]), None)),
        }
        for (value, at, field) in values {
            let Some(variable) = first_variable(value) else {
                continue;
            };
            // DECISIONS 97: a name that looks like a secret is never quoted, in the message or
            // in the fix.
            let hidden = looks_secret(variable);
            let (shown, marker) = match hidden {
                true => ("a variable".to_string(), format!(" {NOT_SHOWN}")),
                false => (format!("${{{variable}}}"), String::new()),
            };
            let d = match field {
                Some(field) => Diagnostic::error(
                    "kimi/variable",
                    format!(
                        "kimi would put {shown} on the command line of tools.{name} ({field}){marker}"
                    ),
                )
                .with_fix(match hidden {
                    true => "pass it through env instead, where Escadre writes its value in".to_string(),
                    false => format!(
                        "pass it through env instead, for example {variable}: ${{{variable}}}"
                    ),
                }),
                None => Diagnostic::error(
                    "kimi/variable",
                    format!("kimi would put {shown} in the URL of tools.{name}{marker}"),
                )
                .with_fix("move it to a header"),
            };
            found.push(d.with_agent(&agent.name).with_path(at));
        }
        let (field, entries) = match tool {
            ToolSpec::Stdio { env, .. } => ("env", env),
            ToolSpec::Http { headers, .. } => ("headers", headers),
        };
        for (key, value) in entries {
            if let Some(after) = bare_dollar(value) {
                let d = dollar(&format!("tools.{name}.{field}"), key, after);
                let mut at = path(&[field.into()]);
                if !looks_secret(key) {
                    at.push(key.as_str().into());
                }
                found.push(d.with_agent(&agent.name).with_path(at));
            }
        }
    }
    found
}

/// The text after the first `$` of `value` that doesn't start a closed `${...}`: Kimi's schema
/// takes values literally, but that it expands nothing is verified only there (DECISIONS 112 (c)).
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

/// `kimi/variable` for a bare `$` in the `env` or `headers` value `key` of `field`
/// (`tools.github.env`): the name after it is quoted only when it's an M1 variable name that
/// doesn't look like a secret, which is checked first (DECISIONS 97, 108 (a)); a key that looks
/// like a secret is left out.
fn dollar(field: &str, key: &str, after: &str) -> Diagnostic {
    let (shown, marker) = match looks_secret(key) {
        true => (format!("an entry of {field}"), format!(" {NAME_NOT_SHOWN}")),
        false => (format!("{field}.{key}"), String::new()),
    };
    let end = after
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(after.len());
    let name = &after[..end];
    let (message, fix) = if looks_secret(name) {
        (
            format!("kimi may expand a $ in {shown} {NOT_SHOWN}{marker}"),
            "write ${NAME} and set its value in your environment or .env".to_string(),
        )
    } else if is_variable_name(name) {
        (
            format!(
                "kimi may expand ${name} in {shown}, and Escadre can't confirm how it reads a $ outside ${{NAME}}{marker}"
            ),
            format!(
                "write ${{{name}}} if it's a variable, so Escadre writes its value in, or remove the $"
            ),
        )
    } else {
        (
            format!("kimi may expand a $ in {shown}{marker}"),
            "write ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $".to_string(),
        )
    };
    Diagnostic::error("kimi/variable", message).with_fix(fix)
}
