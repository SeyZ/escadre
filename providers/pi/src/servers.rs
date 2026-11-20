//! `W/.pi/mcp.json` (M8 spec §7.5): each of the agent's tools as a server, with what its rights
//! turn off. Pi expands a variable only as a whole `env` or `headers` value, and runs a value
//! that starts with `!` as a command.

use escadre_provider::kit::diagnostics::{dotted, experimental};
use escadre_provider::kit::grammar::{first_variable, is_variable_name};
use escadre_provider::kit::import::{NAME_NOT_SHOWN, NOT_SHOWN, is_variable, looks_secret};
use escadre_provider::kit::workspace::json;
use escadre_provider::{AgentSpec, Diagnostic, PathSegment, ToolSpec};
use serde_json::{Map, Value};

use crate::rights;

/// The fix for a variable or `$` name that looks like a secret (DECISIONS 97, 108 (a)).
const SECRET_FIX: &str =
    "make the whole value ${NAME} and set its value in your environment or .env";

/// `{ "mcpServers": { ... } }`, one server per tool in agent order.
pub fn render(agent: &AgentSpec) -> String {
    let servers = agent
        .tools
        .iter()
        .map(|tool| (tool.name().to_string(), server(agent, tool)))
        .collect();
    let mut file = Map::new();
    file.insert("mcpServers".into(), Value::Object(servers));
    json(&Value::Object(file))
}

/// `command`, `args` and `env`, or `url` and `headers`, then `enabled`, `exposure` and
/// `toolExposure`. A server that is off has no `env` or `headers`. Empty fields and `type` are
/// never written.
fn server(agent: &AgentSpec, tool: &ToolSpec) -> Value {
    let exposure = rights::exposure(&agent.rights, tool.name());
    let mut entries = Map::new();
    let (key, values) = match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            entries.insert("command".into(), command.as_str().into());
            if !args.is_empty() {
                entries.insert("args".into(), args.clone().into());
            }
            ("env", env)
        }
        ToolSpec::Http { url, headers, .. } => {
            entries.insert("url".into(), url.as_str().into());
            ("headers", headers)
        }
    };
    if !values.is_empty() && !exposure.off {
        let values = values
            .iter()
            .map(|(name, value)| (name.clone(), Value::from(value.as_str())))
            .collect();
        entries.insert(key.into(), Value::Object(values));
    }
    if exposure.off {
        entries.insert("enabled".into(), false.into());
    }
    if exposure.hidden {
        entries.insert("exposure".into(), "hidden".into());
    }
    if !exposure.tools.is_empty() {
        let tools = exposure
            .tools
            .into_iter()
            .map(|(name, how)| (name, Value::from(how)))
            .collect();
        entries.insert("toolExposure".into(), Value::Object(tools));
    }
    Value::Object(entries)
}

/// §7.7's tool rows for every tool, in agent order and field order, each naming the agent. A
/// server that is off is still checked, but gets no warning for what isn't written.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let mut found = Vec::new();
    for tool in &agent.tools {
        let written = !rights::exposure(&agent.rights, tool.name()).off;
        let at = |rest: &[PathSegment]| -> Vec<PathSegment> {
            ["tools".into(), tool.name().into()]
                .into_iter()
                .chain(rest.iter().cloned())
                .collect()
        };
        match tool {
            ToolSpec::Stdio {
                command, args, env, ..
            } => {
                found.extend(literal(at(&["command".into()]), command, true));
                for (i, arg) in args.iter().enumerate() {
                    found.extend(literal(at(&["args".into(), i.into()]), arg, true));
                }
                for (key, text) in env {
                    let entry = Entry::new(at(&["env".into()]), key);
                    found.extend(value(name, entry, text, false, written));
                }
            }
            ToolSpec::Http { url, headers, .. } => {
                found.extend(literal(at(&["url".into()]), url, false));
                for (key, text) in headers {
                    let entry = Entry::new(at(&["headers".into()]), key);
                    found.extend(value(name, entry, text, true, written));
                }
            }
        }
    }
    found.into_iter().map(|d| d.with_agent(name)).collect()
}

/// `pi/variable` for a variable in `command`, an argument or `url`, which Pi passes as written.
/// A stdio server can read it from its `env` instead; the fix names the variable only when it's
/// an M1 variable name that doesn't look like a secret (DECISIONS 97).
fn literal(path: Vec<PathSegment>, text: &str, stdio: bool) -> Option<Diagnostic> {
    if !text.contains("${") {
        return None;
    }
    let found = Diagnostic::error(
        "pi/variable",
        format!("pi doesn't expand variables in {}", dotted(&path)),
    )
    .with_path(path);
    if !stdio {
        return Some(found.with_fix(
            "write the URL out in full, or send the variable in a header as its whole value",
        ));
    }
    let fix = match first_variable(text) {
        Some(var) if is_variable_name(var) && !looks_secret(var) => {
            format!("pass it through env as {var}: ${{{var}}}")
        }
        _ => "pass it through env as a variable, since pi expands variables only there".into(),
    };
    Some(found.with_fix(fix))
}

/// An `env` key or header name and where its rows point: at the key, or, when the key looks like
/// a secret, at `env` or `headers` with the key left out.
struct Entry {
    path: Vec<PathSegment>,
    /// `tools.github.env.GITHUB_TOKEN`, or `an entry of tools.github.env`.
    shown: String,
    /// What ends the message: nothing, or ` (its name looks like …)`.
    marker: String,
}

impl Entry {
    fn new(mut path: Vec<PathSegment>, key: &str) -> Entry {
        if looks_secret(key) {
            let shown = format!("an entry of {}", dotted(&path));
            return Entry {
                path,
                shown,
                marker: format!(" {NAME_NOT_SHOWN}"),
            };
        }
        path.push(key.into());
        Entry {
            shown: dotted(&path),
            path,
            marker: String::new(),
        }
    }
}

/// An `env` or `headers` value: a whole `${NAME}` stays; `Bearer ${NAME}` in a header stays,
/// with `pi/experimental` when the server is written; any other `${` is `pi/variable`, as is a
/// bare `$` outside a command value, since how Pi reads one isn't verified (DECISIONS 108 (a)).
/// A leading `!`, after any whitespace, is `pi/command-value` (108 (b)).
fn value(agent: &str, entry: Entry, text: &str, header: bool, written: bool) -> Vec<Diagnostic> {
    let Entry {
        path,
        shown,
        marker,
    } = entry;
    let mut found = Vec::new();
    let command = text.trim_start().starts_with('!');
    let bearer = header && text.strip_prefix("Bearer ").is_some_and(is_variable);
    if bearer {
        if written {
            let mut warning = experimental(
                "pi",
                agent,
                &format!("a variable after Bearer in a header ({shown})"),
                &format!("check that the server accepts {agent}'s calls after apply"),
                path.clone(),
            );
            warning.message.push_str(&marker);
            found.push(warning);
        }
    } else if text.contains("${") && !is_variable(text) {
        // DECISIONS 97: the variable is named only when it's an M1 variable name that doesn't
        // look like a secret, since the text may be part of a password.
        let fix = match first_variable(text) {
            Some(var) if looks_secret(var) => {
                SECRET_FIX.into()
            }
            Some(var) if is_variable_name(var) => format!("make the whole value ${{{var}}}"),
            _ => "make the whole value ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the ${".into(),
        };
        found.push(
            Diagnostic::error(
                "pi/variable",
                format!("pi reads a variable in {shown} only as the whole value{marker}"),
            )
            .with_fix(fix)
            .with_path(path.clone()),
        );
    } else if !command
        && !text.contains("${")
        && let Some(dollar) = text.find('$')
    {
        found.push(bare_dollar(&text[dollar + 1..], &shown, &marker).with_path(path.clone()));
    }
    if command {
        found.push(
            Diagnostic::error(
                "pi/command-value",
                format!("pi would run {shown} as a command, since it starts with !{marker}"),
            )
            .with_fix("remove the leading !")
            .with_path(path),
        );
    }
    found
}

/// `pi/variable` for a bare `$` (DECISIONS 108 (a), the review's P9): the name after it is
/// quoted only when it's an M1 variable name that doesn't look like a secret, which is checked
/// first; otherwise the row names the field only, since the text may be part of a password.
fn bare_dollar(after: &str, shown: &str, marker: &str) -> Diagnostic {
    let end = after
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(after.len());
    let name = &after[..end];
    let (message, fix) = if looks_secret(name) {
        (
            format!("pi may expand a $ in {shown} {NOT_SHOWN}{marker}"),
            SECRET_FIX.into(),
        )
    } else if is_variable_name(name) {
        (
            format!(
                "pi may expand ${name} in {shown}, and Escadre can't confirm how it reads a $ outside ${{NAME}}{marker}"
            ),
            format!("make the whole value ${{{name}}} if it's a variable, or remove the $"),
        )
    } else {
        (
            format!("pi may expand a $ in {shown}{marker}"),
            "make the whole value ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $".into(),
        )
    };
    Diagnostic::error("pi/variable", message).with_fix(fix)
}
