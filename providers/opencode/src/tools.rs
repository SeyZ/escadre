//! The agent's tools as `mcp` entries (M8 spec §6.5), in 1.1.53's strict shapes, which 2.x also
//! reads. OpenCode substitutes `{env:NAME}` and `{file:path}` anywhere in its config text, so
//! `${NAME}` becomes `{env:NAME}`, and any other substitution is an error.

use escadre_provider::kit::diagnostics::{agent_path, dotted};
use escadre_provider::kit::grammar::{is_variable_name, references};
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::{AgentSpec, Diagnostic, PathSegment, ToolSpec};
use serde_json::{Map, Value, json};

use crate::rights;

/// OpenCode's own permission keys that hold a `_`, which a server's rules could match.
pub const OWN_KEYS: [&str; 8] = [
    "external_directory",
    "doom_loop",
    "plan_enter",
    "plan_exit",
    // 2.x reads it as `edit` (DECISIONS 104 (a)).
    "apply_patch",
    "experimental_image_generate",
    "opencode_list_mcp_resources",
    "opencode_read_mcp_resource",
];

/// One entry per kept tool, in agent order.
pub fn servers(agent: &AgentSpec) -> Map<String, Value> {
    agent
        .tools
        .iter()
        .filter(|tool| rights::keeps(&agent.rights, tool.name()))
        .map(|tool| (tool.name().to_string(), server(tool)))
        .collect()
}

/// `{ "type": "local", "command", "environment" }` or `{ "type": "remote", "url", "headers" }`,
/// the last key only when it isn't empty.
fn server(tool: &ToolSpec) -> Value {
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            let command: Vec<String> = std::iter::once(command)
                .chain(args)
                .map(|part| env_refs(part))
                .collect();
            let mut entry = json!({ "type": "local", "command": command });
            if !env.is_empty() {
                entry["environment"] = with_env_refs(env);
            }
            entry
        }
        ToolSpec::Http { url, headers, .. } => {
            let mut entry = json!({ "type": "remote", "url": env_refs(url) });
            if !headers.is_empty() {
                entry["headers"] = with_env_refs(headers);
            }
            entry
        }
    }
}

/// An object of `pairs`, each value through [`env_refs`].
fn with_env_refs<'a>(pairs: impl IntoIterator<Item = (&'a String, &'a String)>) -> Value {
    pairs
        .into_iter()
        .map(|(key, value)| (key.clone(), Value::from(env_refs(value))))
        .collect::<Map<String, Value>>()
        .into()
}

/// `value` with each `${NAME}` written as `{env:NAME}`, which OpenCode expands when it loads the
/// file. M1's grammar has already rejected any `${...}` whose inside isn't a name; an unclosed
/// `${` stays as it is. The kit's `references` finds each closed `${...}` in order, and each is
/// the first `${` of what's left, so it's found there.
fn env_refs(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    for name in references(value) {
        let whole = format!("${{{name}}}");
        let Some(start) = rest.find(&whole) else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push_str(&format!("{{env:{name}}}"));
        rest = &rest[start + whole.len()..];
    }
    out.push_str(rest);
    out
}

/// `opencode/tool-name` for each tool, then `opencode/substitution` for the model and each
/// tool, in agent order.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let mut found = tool_names(agent);
    found.extend(substitutions(agent));
    found
}

/// A tool whose rules Escadre writes, and whose `<tool>_` starts one of OpenCode's own keys.
fn tool_names(agent: &AgentSpec) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    for tool in &agent.tools {
        let t = tool.name();
        let prefix = format!("{t}_");
        let keys: Vec<&str> = OWN_KEYS
            .into_iter()
            .filter(|key| key.starts_with(&prefix))
            .collect();
        if keys.is_empty() || rights::server_rules(&agent.rights, t).is_empty() {
            continue;
        }
        found.push(
            Diagnostic::error(
                "opencode/tool-name",
                format!(
                    "opencode would apply rights on tools.{t} to its own {}",
                    keys.join(", ")
                ),
            )
            .with_fix("rename the tool")
            .with_agent(&agent.name)
            .with_path(vec!["tools".into(), t.into()]),
        );
    }
    found
}

/// A `{env:` or `{file:` in a string Escadre copies into `opencode.json`. OpenCode replaces them
/// in the file's text, an unclosed one up to the next `}` anywhere after it.
fn substitutions(agent: &AgentSpec) -> Vec<Diagnostic> {
    let mut strings: Vec<(Vec<PathSegment>, &str)> = Vec::new();
    if let Some(model) = &agent.model {
        strings.push((agent_path(&agent.name, &["model"]), model));
    }
    for tool in &agent.tools {
        strings.extend(copied(tool));
    }
    strings
        .into_iter()
        .filter_map(|(path, text)| Some(replaced(&agent.name, path, substitution(text)?)))
        .collect()
}

/// `opencode/substitution` for `found` at `path` (DECISIONS 97's three forms, 104 (c) and (d)):
/// the substitution is quoted when it's an M1 variable name in `{env:…}`, or a closed `{file:…}`
/// whose path starts with `./`, `../`, `/` or `~/`, and doesn't look like a secret; one that looks
/// like a secret takes the hidden form; anything else names the field only, since it may be part
/// of a password. An `env` key or header name that looks like a secret is left out of the path:
/// that's every key holding a substitution that does, since `looks_secret` reads the `:` after
/// `{env` or `{file` as a separator.
fn replaced(agent: &str, mut path: Vec<PathSegment>, found: Substitution) -> Diagnostic {
    let hidden = matches!(
        path.as_slice(),
        [_, _, PathSegment::Key(field), PathSegment::Key(key)]
            if matches!(field.as_str(), "env" | "headers") && looks_secret(key)
    );
    if hidden {
        path.pop();
    }
    let at = dotted(&path);
    let elided = format!("{{{}:…}}", found.kind);
    let (message, fix) = if looks_secret(found.inner) {
        (
            format!("opencode would replace {elided} in {at} {NOT_SHOWN}"),
            "use ${NAME} here and set its value in your environment or .env",
        )
    } else {
        let quotable = match found.kind {
            "env" => is_variable_name(found.inner),
            _ => found.closed && FILE_FORMS.iter().any(|form| found.inner.starts_with(form)),
        };
        let shown = if quotable { found.text } else { &elided };
        let message = if hidden {
            format!(
                "opencode would replace {shown} in an entry of {at} (its name looks like it holds a secret, so it isn't shown)"
            )
        } else {
            format!("opencode would replace {shown} in {at}")
        };
        let fix = if quotable || hidden || found.kind == "file" {
            "remove the braces, or pass the value through env"
        } else {
            "use ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the {"
        };
        (message, fix)
    };
    Diagnostic::error("opencode/substitution", message)
        .with_fix(fix)
        .with_agent(agent)
        .with_path(path)
}

/// Every string `tool` copies into `opencode.json`, at its path in `escadre.yaml`: `command`,
/// `args`, then each `env` name and value, or `url`, then each header's name and value.
fn copied(tool: &ToolSpec) -> Vec<(Vec<PathSegment>, &str)> {
    let at = |rest: &[PathSegment]| {
        let mut path: Vec<PathSegment> = vec!["tools".into(), tool.name().into()];
        path.extend_from_slice(rest);
        path
    };
    let mut strings = Vec::new();
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            strings.push((at(&["command".into()]), command.as_str()));
            for (i, arg) in args.iter().enumerate() {
                strings.push((at(&["args".into(), i.into()]), arg.as_str()));
            }
            for (key, value) in env {
                let path = at(&["env".into(), key.as_str().into()]);
                strings.push((path.clone(), key.as_str()));
                strings.push((path, value.as_str()));
            }
        }
        ToolSpec::Http { url, headers, .. } => {
            strings.push((at(&["url".into()]), url.as_str()));
            for (key, value) in headers {
                let path = at(&["headers".into(), key.as_str().into()]);
                strings.push((path.clone(), key.as_str()));
                strings.push((path, value.as_str()));
            }
        }
    }
    strings
}

/// The starts of a `{file:…}` path (relative, absolute, or under the home) a row may quote.
const FILE_FORMS: [&str; 4] = ["./", "../", "/", "~/"];

/// A `{env:…}` or `{file:…}` found in a string.
struct Substitution<'a> {
    /// `env` or `file`.
    kind: &'static str,
    /// From its `{` to its `}`, or to the end of the string without one.
    text: &'a str,
    /// What's between the `:` and the `}` (or the end).
    inner: &'a str,
    closed: bool,
}

/// The first `{env:…}` or `{file:…}` in `text`.
fn substitution(text: &str) -> Option<Substitution<'_>> {
    let (start, kind) = ["env", "file"]
        .into_iter()
        .filter_map(|kind| Some((text.find(&format!("{{{kind}:"))?, kind)))
        .min()?;
    let rest = &text[start..];
    let after = kind.len() + 2;
    let (text, closed) = match rest.find('}') {
        Some(end) => (&rest[..=end], true),
        None => (rest, false),
    };
    let inner = &text[after..text.len() - usize::from(closed)];
    Some(Substitution {
        kind,
        text,
        inner,
        closed,
    })
}
