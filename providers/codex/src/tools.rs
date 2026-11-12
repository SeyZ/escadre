//! Each of the agent's tools as an `[mcp_servers.<tool>]` table (M3 spec §3, "Tools"). Codex
//! doesn't expand `${VAR}`, so variables become the keys Codex reads from its environment, and
//! anything else holding a variable is an error.

use escadre_provider::{AgentSpec, Diagnostic, PathSegment, Right, ToolSpec};

use crate::rights::{Level, level};
use crate::toml::{self, Table, Value};

/// One tool's keys, before its rights, and what Codex can't express of it.
struct Server {
    entries: Vec<(String, Value)>,
    problems: Vec<Diagnostic>,
}

pub fn tables(agent: &AgentSpec) -> Vec<Table> {
    agent
        .tools
        .iter()
        .flat_map(|tool| server_tables(agent, tool))
        .collect()
}

/// Diagnostics for every tool of `agent`, in agent order, each naming `agent`.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    agent
        .tools
        .iter()
        .flat_map(|tool| server(tool).problems)
        .map(|d| d.with_agent(&agent.name))
        .collect()
}

/// `NAME` when `value` is exactly `${NAME}`.
fn whole_variable(value: &str) -> Option<&str> {
    let name = value.strip_prefix("${")?.strip_suffix('}')?;
    if !name.is_empty() && !name.chars().any(|c| matches!(c, '$' | '{' | '}')) {
        Some(name)
    } else {
        None
    }
}

/// The first variable name in `value`, if any.
fn first_variable(value: &str) -> Option<&str> {
    let start = value.find("${")? + 2;
    let len = value[start..].find('}')?;
    Some(&value[start..start + len])
}

fn at(tool: &str, segments: &[PathSegment]) -> Vec<PathSegment> {
    let mut path = vec!["tools".into(), tool.into()];
    path.extend_from_slice(segments);
    path
}

/// `tools.github.args[1]`.
fn dotted(path: &[PathSegment]) -> String {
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
    out
}

/// `codex/variable` for a value Codex would read literally. Values of a stdio server can come
/// from its environment instead.
fn literal(path: Vec<PathSegment>, value: &str, stdio: bool) -> Diagnostic {
    let d = Diagnostic::error(
        "codex/variable",
        format!("codex doesn't expand variables in {}", dotted(&path)),
    )
    .with_path(path);
    match first_variable(value) {
        Some(name) if stdio => d.with_fix(format!("pass it through env as {name}: ${{{name}}}")),
        _ => d,
    }
}

fn server(tool: &ToolSpec) -> Server {
    let mut entries: Vec<(String, Value)> = Vec::new();
    let mut problems = Vec::new();
    match tool {
        ToolSpec::Stdio {
            name,
            command,
            args,
            env,
        } => {
            if command.contains("${") {
                problems.push(literal(at(name, &["command".into()]), command, true));
            }
            for (i, arg) in args.iter().enumerate() {
                if arg.contains("${") {
                    problems.push(literal(at(name, &["args".into(), i.into()]), arg, true));
                }
            }
            let (mut values, mut passed) = (Vec::new(), Vec::new());
            for (key, value) in env {
                let here = || at(name, &["env".into(), key.as_str().into()]);
                match whole_variable(value) {
                    _ if !value.contains("${") => values.push((key.clone(), value.clone())),
                    Some(variable) if variable == key => passed.push(key.clone()),
                    Some(variable) => problems.push(
                        Diagnostic::error(
                            "codex/env-rename",
                            format!("codex can't pass ${{{variable}}} as {key}"),
                        )
                        .with_fix(format!(
                            "use the same name on both sides, e.g. {variable}: ${{{variable}}}"
                        ))
                        .with_path(here()),
                    ),
                    None => problems.push(literal(here(), value, true)),
                }
            }
            entries.push(("command".into(), toml::str(command)));
            if !args.is_empty() {
                entries.push(("args".into(), Value::List(args.clone())));
            }
            if !values.is_empty() {
                entries.push(("env".into(), Value::Map(values)));
            }
            if !passed.is_empty() {
                entries.push(("env_vars".into(), Value::List(passed)));
            }
        }
        ToolSpec::Http { name, url, headers } => {
            if url.contains("${") {
                problems.push(literal(at(name, &["url".into()]), url, false));
            }
            let (mut bearer, mut from_env, mut plain) = (None, Vec::new(), Vec::new());
            let mut seen_headers: Vec<String> = Vec::new();
            for (header, value) in headers {
                // Check for duplicate headers (case-insensitive)
                if let Some(first) = seen_headers.iter().find(|h| h.eq_ignore_ascii_case(header)) {
                    problems.push(
                        Diagnostic::error(
                            "codex/duplicate-header",
                            format!("tool \"{}\" sets the {} header twice", name, first),
                        )
                        .with_fix("keep one of them")
                        .with_path(at(name, &["headers".into(), header.as_str().into()])),
                    );
                    continue;
                }
                seen_headers.push(header.clone());
                let token = value.strip_prefix("Bearer ").and_then(whole_variable);
                match (whole_variable(value), token) {
                    _ if !value.contains("${") => plain.push((header.clone(), value.clone())),
                    (_, Some(variable)) if header.eq_ignore_ascii_case("authorization") => {
                        bearer = Some(variable.to_string())
                    }
                    (Some(variable), _) => from_env.push((header.clone(), variable.to_string())),
                    _ => problems.push(
                        Diagnostic::error(
                            "codex/header-variable",
                            "codex can only read a header from a variable when it's ${NAME} or Bearer ${NAME}",
                        )
                        .with_path(at(name, &["headers".into(), header.as_str().into()])),
                    ),
                }
            }
            entries.push(("url".into(), toml::str(url)));
            if let Some(variable) = bearer {
                entries.push(("bearer_token_env_var".into(), Value::Str(variable)));
            }
            if !from_env.is_empty() {
                entries.push(("env_http_headers".into(), Value::Map(from_env)));
            }
            if !plain.is_empty() {
                entries.push(("http_headers".into(), Value::Map(plain)));
            }
        }
    }
    Server { entries, problems }
}

/// `[mcp_servers.<tool>]` with its rights keys, then one `[mcp_servers.<tool>.tools.<name>]` per
/// allowed tool, then per asked tool, in rights order.
fn server_tables(agent: &AgentSpec, tool: &ToolSpec) -> Vec<Table> {
    let name = tool.name();
    let rights = &agent.rights;
    let mut entries = server(tool).entries;
    let path = vec!["mcp_servers".to_string(), name.to_string()];
    let all = level(
        rights,
        &Right::Mcp {
            tool: name.into(),
            name: "*".into(),
        },
    );
    if all == Level::Deny {
        entries.push(("enabled".into(), Value::Bool(false)));
        return vec![Table { path, entries }];
    }
    let default = if all == Level::Allow {
        "approve"
    } else {
        "prompt"
    };
    entries.push(("default_tools_approval_mode".into(), toml::str(default)));
    // This tool's own rights in `list`, `*` aside.
    let own = |list: &[Right]| -> Vec<String> {
        list.iter()
            .filter_map(|right| match right {
                Right::Mcp { tool, name: each } if tool == name && each != "*" => {
                    Some(each.clone())
                }
                _ => None,
            })
            .collect()
    };
    let denied = own(&rights.deny);
    if !denied.is_empty() {
        entries.push(("disabled_tools".into(), Value::List(denied)));
    }
    let mut tables = vec![Table {
        path: path.clone(),
        entries,
    }];
    for (list, mode) in [(&rights.allow, "approve"), (&rights.ask, "prompt")] {
        for each in own(list) {
            let mut path = path.clone();
            path.extend(["tools".to_string(), each]);
            tables.push(Table {
                path,
                entries: vec![("approval_mode".into(), toml::str(mode))],
            });
        }
    }
    tables
}
