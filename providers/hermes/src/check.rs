//! `check` (M5 spec §8.1): what Hermes can't enforce fails `validate`.

use escadre_provider::{
    AgentSpec, BuiltinRight, ChannelKind, Diagnostic, PathSegment, Right, SkillFile, SkillSpec,
    ToolSpec,
};

use crate::paths::RESERVED;
use crate::rights::{denied, kept_tools, tool_variables, toolsets_off, variables};

pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let at = |keys: &[PathSegment]| {
        let mut path: Vec<PathSegment> = vec!["agents".into(), name.into()];
        path.extend_from_slice(keys);
        path
    };
    let mut found = Vec::new();
    let mut push =
        |d: Diagnostic, path: Vec<PathSegment>| found.push(d.with_agent(name).with_path(path));
    let deny = || at(&["rights".into(), "deny".into()]);

    if agent.budget.is_some() {
        push(
            Diagnostic::error(
                "hermes/no-budget",
                "hermes has no spend limits, but budget is set",
            )
            .with_fix(format!(
                "remove budget, or move {name} to a provider that supports it"
            )),
            at(&["budget".into()]),
        );
    }
    for right in &agent.rights.ask {
        let right = show(right);
        push(
            Diagnostic::error(
                "hermes/cant-ask",
                format!("hermes can't ask before {right}"),
            )
            .with_fix(format!("move {right} to allow or deny")),
            at(&["rights".into(), "ask".into()]),
        );
    }
    // Each pair is one toolset: denying half of it can't be expressed.
    for (code, what, pair) in [
        (
            "hermes/file-toolset",
            "file reads and writes",
            [BuiltinRight::FilesRead, BuiltinRight::FilesWrite],
        ),
        (
            "hermes/web-toolset",
            "web fetch and search",
            [BuiltinRight::WebFetch, BuiltinRight::WebSearch],
        ),
    ] {
        let [a, b] = pair.map(|right| denied(agent, right));
        if a != b {
            let only = if a { pair[0] } else { pair[1] };
            push(
                Diagnostic::error(
                    code,
                    format!(
                        "hermes turns {what} off together, but only {} is denied",
                        only.as_str()
                    ),
                )
                .with_fix(format!(
                    "deny both {} and {}, or neither",
                    pair[0].as_str(),
                    pair[1].as_str()
                )),
                deny(),
            );
        }
    }
    for right in &agent.rights.deny {
        if let Right::Mcp { tool, name: one } = right
            && one != "*"
        {
            push(
                Diagnostic::error(
                    "hermes/cant-deny-tool",
                    format!("hermes can't turn off one tool of an MCP server ({tool}.{one})"),
                )
                .with_fix(format!(
                    "deny {tool}.* to drop the whole server, or move {tool}.{one} out of deny"
                )),
                deny(),
            );
        }
    }
    if !toolsets_off(agent).is_empty() {
        push(
            Diagnostic::warning(
                "hermes/experimental",
                "hermes support for turning off toolsets is experimental",
            )
            .with_fix(format!(
                "after apply, check that {name} still has the tools it needs, MCP tools included"
            )),
            deny(),
        );
    }
    for tool in kept_tools(agent) {
        for (d, path) in exposed_variables(tool) {
            push(d, path);
        }
    }
    if let Some(model) = agent.model.as_deref().filter(|m| !is_provider_model(m)) {
        push(
            Diagnostic::error(
                "hermes/model-format",
                format!("hermes needs a model like anthropic/claude-opus-4.6, not \"{model}\""),
            )
            .with_fix("use provider/model"),
            at(&["model".into()]),
        );
    }
    if name == RESERVED {
        push(reserved_name(name), at(&[]));
    }
    for kind in [ChannelKind::Slack, ChannelKind::Telegram] {
        let mut of_kind = agent
            .channels
            .iter()
            .enumerate()
            .filter(|(_, c)| c.kind() == kind);
        let Some((_, first)) = of_kind.next() else {
            continue;
        };
        for (i, other) in of_kind {
            push(
                Diagnostic::error(
                    "hermes/one-per-type",
                    format!(
                        "hermes can listen to one {} channel per agent, but {name} listens to {} and {}",
                        kind.as_str(),
                        first.name(),
                        other.name()
                    ),
                )
                .with_fix(format!("move {} to another agent", other.name())),
                at(&["listens".into(), i.into()]),
            );
        }
    }
    // Hermes's block ids split at `#`, so a skill file whose path holds one couldn't be told from
    // a block (DECISIONS 50).
    for (index, skill) in agent.skills.iter().enumerate() {
        let hashed = skill
            .files
            .iter()
            .find(|file| skill.name.contains('#') || file.path.contains('#'));
        if let Some(file) = hashed {
            found.push(skill_hash(name, index, skill, file));
        }
    }
    found
}

/// The agent is named `default`, which Hermes keeps for its main profile. `render` refuses with it
/// too.
pub fn reserved_name(name: &str) -> Diagnostic {
    Diagnostic::error(
        "hermes/reserved-name",
        format!("hermes keeps \"{RESERVED}\" for its main profile"),
    )
    .with_fix("rename this agent")
    .with_agent(name)
    .with_path(vec!["agents".into(), name.into()])
}

/// The skill's name or the path of `file` in it holds a `#`. `render` refuses with it too.
pub fn skill_hash(name: &str, index: usize, skill: &SkillSpec, file: &SkillFile) -> Diagnostic {
    Diagnostic::error(
        "hermes/skill-hash",
        format!(
            "hermes can't use a skill path that contains #: {}/{}",
            skill.name, file.path
        ),
    )
    .with_fix("rename it without #")
    .with_agent(name)
    .with_path(vec![
        "agents".into(),
        name.into(),
        "skills".into(),
        index.into(),
    ])
}

/// `hermes/shared-value` for each tool variable whose resolved value an earlier one has
/// (DECISIONS 55). They're all written into one block of `config.yaml`, where masking can't tell
/// them apart, so the host's copy would never match the placeholder render. Only `inspect` sees
/// values, so it runs there; placeholders are skipped, and no value is ever reported. A channel's
/// tokens sit in their own block of `.env`, which the core's `channel/shared-token` covers.
pub fn shared_values(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let mut names: Vec<&str> = Vec::new();
    for variable in tool_variables(agent) {
        if !names.contains(&variable) {
            names.push(variable);
        }
    }
    // Each value with the first variable holding it.
    let mut seen: Vec<(&str, &str)> = Vec::new();
    let mut found = Vec::new();
    for variable in names {
        let Some(value) = agent
            .vars
            .get(variable)
            .filter(|secret| !secret.is_placeholder())
            .map(|secret| secret.expose())
        else {
            continue;
        };
        match seen.iter().find(|(_, v)| *v == value) {
            Some((first, _)) => found.push(
                Diagnostic::error(
                    "hermes/shared-value",
                    format!(
                        "{name}'s tools use one value twice ({first} and {variable} have the same value)"
                    ),
                )
                .with_fix("give each variable its own value, or use one variable for both")
                .with_agent(name)
                .with_path(vec!["agents".into(), name.into()]),
            ),
            None => seen.push((variable, value)),
        }
    }
    found
}

/// `hermes/variable` for each value that would put a variable on the server's command line or in
/// its URL, at that value's path. Only `env` and `headers` values are written in.
fn exposed_variables(tool: &ToolSpec) -> Vec<(Diagnostic, Vec<PathSegment>)> {
    let name = tool.name();
    let path = |keys: &[PathSegment]| {
        let mut path: Vec<PathSegment> = vec!["tools".into(), name.into()];
        path.extend_from_slice(keys);
        path
    };
    // Each value with the command-line field it fills; `None` for the URL.
    let mut values: Vec<(Vec<PathSegment>, &str, Option<String>)> = Vec::new();
    match tool {
        ToolSpec::Stdio { command, args, .. } => {
            values.push((path(&["command".into()]), command, Some("command".into())));
            for (i, arg) in args.iter().enumerate() {
                values.push((
                    path(&["args".into(), i.into()]),
                    arg,
                    Some(format!("args[{i}]")),
                ));
            }
        }
        ToolSpec::Http { url, .. } => values.push((path(&["url".into()]), url, None)),
    }
    let mut found = Vec::new();
    for (at, value, field) in values {
        let Some(variable) = variables(value).first().copied() else {
            continue;
        };
        let d = match field {
            None => Diagnostic::error(
                "hermes/variable",
                format!("hermes would put ${{{variable}}} in the URL of tools.{name}"),
            )
            .with_fix("move it to a header"),
            Some(field) => Diagnostic::error(
                "hermes/variable",
                format!(
                    "hermes would put ${{{variable}}} on the command line of tools.{name} ({field})"
                ),
            )
            .with_fix(format!(
                "pass it through env instead, e.g. {variable}: ${{{variable}}}"
            )),
        };
        found.push((d, at));
    }
    found
}

/// A right as `escadre.yaml` writes it: `files.read`, `github.get_pull_request`, `github.*`.
fn show(right: &Right) -> String {
    match right {
        Right::Builtin(builtin) => builtin.as_str().to_string(),
        Right::Mcp { tool, name } => format!("{tool}.{name}"),
    }
}

/// `^[^\s/]+/\S+$`: Hermes's documented `provider/model` form.
fn is_provider_model(model: &str) -> bool {
    let Some((provider, name)) = model.split_once('/') else {
        return false;
    };
    !provider.is_empty()
        && !name.is_empty()
        && !provider.chars().any(char::is_whitespace)
        && !name.chars().any(char::is_whitespace)
}
