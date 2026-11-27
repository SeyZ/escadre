//! The diagnostics every M8 provider shares (M8 spec §2.7), and the import rows every §x.9 table
//! repeats. Messages and fixes are the spec's. Each diagnostic names the agent and sits at its
//! §2.7 path. Text taken from a tool's file (a key, a server name, a field) is quoted only when
//! it doesn't look like a secret (DECISIONS 80); file and folder paths are DECISIONS 74's
//! documented limit.

use crate::kit::import::{NOT_SHOWN, listed, looks_secret};
use crate::kit::rights::{Level, text};
use crate::{Diagnostic, PathSegment, Right, Unsupported};

/// `["agents", <agent>, ...rest]`.
pub fn agent_path(agent: &str, rest: &[&str]) -> Vec<PathSegment> {
    ["agents", agent]
        .iter()
        .chain(rest)
        .map(|key| PathSegment::from(*key))
        .collect()
}

/// A value's path as `escadre.yaml` writes it: `tools.github.args[1]`.
pub fn dotted(path: &[PathSegment]) -> String {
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

fn error(code: String, message: String, fix: String, agent: &str, rest: &[&str]) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent(agent)
        .with_path(agent_path(agent, rest))
}

fn warning(code: String, message: String, fix: String, agent: &str, rest: &[&str]) -> Diagnostic {
    Diagnostic::warning(code, message)
        .with_fix(fix)
        .with_agent(agent)
        .with_path(agent_path(agent, rest))
}

/// `a, b, c`.
fn joined(rights: &[Right]) -> String {
    rights.iter().map(text).collect::<Vec<_>>().join(", ")
}

/// `allowed`, `asked`, `denied`.
fn done(level: Level) -> &'static str {
    match level {
        Level::Allow => "allowed",
        Level::Ask => "asked",
        Level::Deny => "denied",
        Level::Unlisted => "unlisted",
    }
}

/// `<p>/needs-workspace`.
pub fn needs_workspace(provider: &str, agent: &str) -> Diagnostic {
    error(
        format!("{provider}/needs-workspace"),
        format!("{provider} needs a workspace"),
        format!("add workspace: ./agents/{agent}"),
        agent,
        &[],
    )
}

/// `<p>/no-budget`.
pub fn no_budget(provider: &str, agent: &str) -> Diagnostic {
    error(
        format!("{provider}/no-budget"),
        format!("{provider} has no spend limits Escadre can set, but budget is set"),
        format!("remove budget, or move {agent} to a provider that supports it"),
        agent,
        &["budget"],
    )
}

/// `<p>/no-model`: the fix names `binary`, then `, for example <example>` when there is one.
pub fn no_model(provider: &str, agent: &str, binary: &str, example: Option<&str>) -> Diagnostic {
    let example = example
        .map(|e| format!(", for example {e}"))
        .unwrap_or_default();
    error(
        format!("{provider}/no-model"),
        format!(
            "{provider} reads its model from your own settings, so Escadre can't set one for {agent}"
        ),
        format!("remove model, and pick it when you start {binary}{example}"),
        agent,
        &["model"],
    )
}

/// What a tool does with a right `escadre.yaml` doesn't list, as `<p>/unlisted` says it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolDefault {
    /// `and <p> would run it without asking`.
    RunsWithoutAsking,
    /// `and Escadre can't confirm what <p> does with it`.
    Unknown,
}

/// `<p>/unlisted`, for one right; the fix names the levels that work on the provider.
pub fn unlisted(
    provider: &str,
    agent: &str,
    right: &Right,
    default: ToolDefault,
    fix: &str,
) -> Diagnostic {
    let ending = match default {
        ToolDefault::RunsWithoutAsking => format!("{provider} would run it without asking"),
        ToolDefault::Unknown => format!("Escadre can't confirm what {provider} does with it"),
    };
    error(
        format!("{provider}/unlisted"),
        format!(
            "escadre.yaml doesn't list {} for {agent}, and {ending}",
            text(right)
        ),
        fix.to_string(),
        agent,
        &["rights"],
    )
}

/// `<p>/unlisted-unverified`, the rights in `kit::rights::unlisted` order.
pub fn unlisted_unverified(provider: &str, agent: &str, rights: &[Right]) -> Diagnostic {
    warning(
        format!("{provider}/unlisted-unverified"),
        format!(
            "{provider} may not ask before {} when escadre.yaml doesn't list them",
            joined(rights)
        ),
        format!("list them where {provider} can enforce them, or check its behavior after apply"),
        agent,
        &["rights"],
    )
}

/// `<p>/unlisted-off`, naming what is off.
pub fn unlisted_off(provider: &str, agent: &str, rights: &[Right]) -> Diagnostic {
    warning(
        format!("{provider}/unlisted-off"),
        format!(
            "{provider} can't ask, so Escadre turns off what escadre.yaml doesn't allow: {}",
            joined(rights)
        ),
        format!("allow the tools {agent} needs"),
        agent,
        &["rights"],
    )
}

/// `<p>/tool-override`: the per-tool `right`, at `level`, is less strict than its server's
/// `<tool>.*` at `server`. The path ends with `level`'s list.
pub fn tool_override(
    provider: &str,
    agent: &str,
    right: &Right,
    level: Level,
    server: Level,
) -> Diagnostic {
    let tool = match right {
        Right::Mcp { tool, .. } => tool.clone(),
        Right::Builtin(_) => text(right),
    };
    let list: Vec<&str> = std::iter::once("rights").chain(level.list()).collect();
    error(
        format!("{provider}/tool-override"),
        format!(
            "{provider} applies the strictest rule, so {} can't be {} while {tool}.* is {}",
            text(right),
            done(level),
            done(server)
        ),
        format!("list {tool}'s tools one by one instead of {tool}.*"),
        agent,
        &list,
    )
}

/// `<p>/shell-bypass`, the rights `kit::rights::bypassed` gives (or the provider's own); the
/// fix names the levels of `shell` that work on the provider.
pub fn shell_bypass(provider: &str, agent: &str, rights: &[Right], fix: &str) -> Diagnostic {
    warning(
        format!("{provider}/shell-bypass"),
        format!(
            "{agent} can get around its {} rules through shell commands, which run without asking",
            joined(rights)
        ),
        fix.to_string(),
        agent,
        &["rights"],
    )
}

/// `<p>/tool-defined-twice`: `file` (as `kit::paths::shown` gives it) also defines `tool`. A
/// `tool` that looks like a secret is never quoted: the row says `a server <agent> restricts`.
pub fn tool_defined_twice(provider: &str, agent: &str, file: &str, tool: &str) -> Diagnostic {
    let (message, fix) = if looks_secret(tool) {
        (
            format!(
                "{file} also defines a server {agent} restricts, and Escadre can't tell how {provider} combines it with {agent}'s, so {agent}'s rules on that server may not hold {NOT_SHOWN}"
            ),
            format!("remove or rename that server in {file}"),
        )
    } else {
        (
            format!(
                "{file} also defines {tool}, and Escadre can't tell how {provider} combines it with {agent}'s, so its rules on {tool} may not hold"
            ),
            format!("remove or rename {tool} in {file}"),
        )
    };
    error(
        format!("{provider}/tool-defined-twice"),
        message,
        fix,
        agent,
        &[],
    )
}

/// `<p>/experimental`, with the row's fix and path.
pub fn experimental(
    provider: &str,
    agent: &str,
    feature: &str,
    fix: &str,
    path: Vec<PathSegment>,
) -> Diagnostic {
    Diagnostic::warning(
        format!("{provider}/experimental"),
        format!("Escadre's {provider} support for {feature} is experimental"),
    )
    .with_fix(fix)
    .with_agent(agent)
    .with_path(path)
}

/// `<p>/unreadable`: `inspect` skipped `file` (as `kit::paths::shown` gives it), which doesn't
/// parse at `line` and `column`.
pub fn unreadable(
    provider: &str,
    agent: &str,
    file: &str,
    line: usize,
    column: usize,
) -> Diagnostic {
    warning(
        format!("{provider}/unreadable"),
        format!("can't read {file}: line {line}, column {column}, so Escadre skipped its checks"),
        "fix that line, then rerun".into(),
        agent,
        &[],
    )
}

/// `<p>/relative-home` as `detect` gives it (M7 spec "Implementation resolutions", R12): the
/// home variable `var` isn't an absolute path on the host, so its directory isn't looked at.
pub fn relative_home_var(provider: &str, var: &str) -> Diagnostic {
    Diagnostic::warning(
        format!("{provider}/relative-home"),
        format!("{var} on this host isn't an absolute path"),
    )
    .with_fix("set it to an absolute path")
}

/// `<p>/relative-home` as `inspect` gives it: [`relative_home_var`], and what it can't check.
pub fn relative_home(provider: &str, agent: &str, var: &str) -> Diagnostic {
    let skipped = relative_home_var(provider, var);
    Diagnostic {
        message: format!(
            "{}, so Escadre can't check {provider}'s own settings",
            skipped.message
        ),
        ..skipped
    }
    .with_agent(agent)
    .with_path(agent_path(agent, &[]))
}

/// `<p>/relative-home` as `inspect` gives it for a provider that opens a relative home in the
/// agent's workspace, as Escadre then reads it (DECISIONS 122): pi, opencode, kimi, grok-build.
pub fn relative_home_read(provider: &str, agent: &str, var: &str) -> Diagnostic {
    let skipped = relative_home(provider, agent, var);
    Diagnostic {
        message: format!(
            "{var} on this host isn't an absolute path, so Escadre reads it in {agent}'s workspace, where {provider} opens it"
        ),
        ..skipped
    }
}

/// The fix of every import row where importing would drop a restriction (M8 spec §3.5).
pub const LEAVE_OUT: &str = "leave this agent out of Escadre for now";

const RERUN: &str = "fix it, then rerun escadre import";

/// `<label> is missing, and Escadre writes <what> there`.
pub fn missing(label: &str, what: &str, fix: &str) -> Unsupported {
    Unsupported::new(
        label,
        format!("is missing, and Escadre writes {what} there"),
    )
    .with_fix(fix)
}

/// `<label> is missing, and Escadre writes the role there`.
pub fn missing_role(label: &str) -> Unsupported {
    missing(label, "the role", "create it with the agent's instructions")
}

/// `<label> isn't valid JSON (line 3, column 5)`.
pub fn invalid_json(label: &str, line: usize, column: usize) -> Unsupported {
    Unsupported::new(
        label,
        format!("isn't valid JSON (line {line}, column {column})"),
    )
    .with_fix(RERUN)
}

/// `<label> isn't valid TOML (line 3, column 5)`.
pub fn invalid_toml(label: &str, line: usize, column: usize) -> Unsupported {
    Unsupported::new(
        label,
        format!("isn't valid TOML (line {line}, column {column})"),
    )
    .with_fix(RERUN)
}

/// `<label> holds settings Escadre doesn't manage: a, b`, leaving out the keys that look like a
/// secret, with [`NOT_SHOWN`] at the end when it left one out. When one of them restricts the
/// agent, replace the fix with [`LEAVE_OUT`].
pub fn unmanaged<S: AsRef<str>>(label: &str, keys: &[S]) -> Unsupported {
    Unsupported::new(
        label,
        format!("holds settings Escadre doesn't manage{}", listed(keys)),
    )
    .with_fix("remove them, then rerun escadre import")
}

/// `<label> has no SKILL.md`, for a skill folder.
pub fn no_skill_md(label: &str) -> Unsupported {
    Unsupported::new(label, "has no SKILL.md").with_fix("add one, or remove the folder")
}

/// M7 §7.4's literal secret: `<label> <holder> keeps a secret in the file: <field>`
/// (`server github`, `env GITHUB_PERSONAL_ACCESS_TOKEN`). No fix: add [`export_fix`] where the
/// tool expands a reference there. When `holder` or `field` looks like a secret (DECISIONS 94),
/// the field is named by its kind only (`env`, and nothing when that looks secret too), a hidden
/// holder reads `has a server that`, and [`NOT_SHOWN`] ends the row; never give such a row an
/// [`export_fix`] built from the hidden text.
pub fn literal_secret(label: &str, holder: &str, field: &str) -> Unsupported {
    let hidden_holder = looks_secret(holder);
    if !hidden_holder && !looks_secret(field) {
        return Unsupported::new(
            label,
            format!("{holder} keeps a secret in the file: {field}"),
        );
    }
    let subject = match hidden_holder {
        true => "has a server that".to_string(),
        false => holder.to_string(),
    };
    let kind = field
        .split_once(' ')
        .map(|(kind, _)| kind)
        .filter(|kind| !kind.is_empty() && !looks_secret(kind));
    let message = match kind {
        Some(kind) => format!("{subject} keeps a secret in the file: {kind} {NOT_SHOWN}"),
        None => format!("{subject} keeps a secret in the file {NOT_SHOWN}"),
    };
    Unsupported::new(label, message)
}

/// `replace it with <reference>, then export that variable where you run <binary>`.
pub fn export_fix(reference: &str, binary: &str) -> String {
    format!("replace it with {reference}, then export that variable where you run {binary}")
}
