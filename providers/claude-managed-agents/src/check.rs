//! `check` (M6 spec §5.9): what the API refuses, or can't be expressed, fails `validate`.

use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, PathSegment, Right, ToolSpec};

use crate::normalize_url;
use crate::rights::{Setting, kept_tools, level, server_denied};
use crate::skills::{display_name, front_matter};

/// What a skill folder or file name can't hold: each goes up in a quoted `filename` parameter
/// (M6 spec §5.7), so a quote, a backslash, a control character (C0, DEL, C1) or a line or
/// paragraph separator could end it or start a header line there.
fn unsafe_in_file_names(c: char) -> bool {
    matches!(c, '"' | '\\' | '\u{2028}' | '\u{2029}') || c.is_control()
}

/// `^claude-[a-z0-9][a-z0-9.-]*$`.
fn model_id(model: &str) -> bool {
    let Some(rest) = model.strip_prefix("claude-") else {
        return false;
    };
    let ok = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    rest.bytes().next().is_some_and(ok) && rest.bytes().all(|b| ok(b) || b == b'.' || b == b'-')
}

/// `Authorization: Bearer ${NAME}`: the only header a vault can stand in for.
fn bearer(name: &str, value: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        && value
            .strip_prefix("Bearer ${")
            .and_then(|rest| rest.strip_suffix('}'))
            .is_some_and(|var| {
                let b = var.as_bytes();
                !b.is_empty()
                    && (b[0].is_ascii_uppercase() || b[0] == b'_')
                    && b.iter()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
            })
}

/// `<` followed by a letter or `/`.
fn has_xml_tag(text: &str) -> bool {
    text.as_bytes()
        .windows(2)
        .any(|w| w[0] == b'<' && (w[1].is_ascii_alphabetic() || w[1] == b'/'))
}

/// At most 64 lowercase letters, digits and hyphens, without `anthropic` or `claude`.
fn skill_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !name.contains("anthropic")
        && !name.contains("claude")
}

pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let a = agent.name.as_str();
    let at = |keys: &[PathSegment]| {
        let mut path: Vec<PathSegment> = vec!["agents".into(), a.into()];
        path.extend_from_slice(keys);
        path
    };
    let mut found = Vec::new();
    let mut push =
        |d: Diagnostic, path: Vec<PathSegment>| found.push(d.with_agent(a).with_path(path));
    let p = "claude-managed-agents";

    match &agent.model {
        None => push(
            Diagnostic::error(format!("{p}/needs-model"), format!("{p} needs a model"))
                .with_fix("add model, e.g. model: claude-opus-5-5"),
            at(&[]),
        ),
        Some(model) if !model_id(model) => push(
            Diagnostic::error(
                format!("{p}/model-format"),
                format!("{p} needs a model id like claude-opus-5-5, not \"{model}\""),
            )
            .with_fix("use a full model id"),
            at(&["model".into()]),
        ),
        Some(_) => {}
    }
    if agent.budget.is_some() {
        push(
            Diagnostic::error(
                format!("{p}/no-budget"),
                format!("{p} has no spend limits per agent, but budget is set"),
            )
            .with_fix(format!(
                "remove budget, or move {a} to a provider that supports it"
            )),
            at(&["budget".into()]),
        );
    }
    if agent.workspace.is_some() {
        push(
            Diagnostic::warning(
                format!("{p}/no-workspace"),
                format!("{p} runs agents in a cloud sandbox, so workspace isn't used"),
            )
            .with_fix(format!("remove workspace from {a}")),
            at(&["workspace".into()]),
        );
    }
    let role = agent.role.trim_end_matches('\n').chars().count();
    if role > 100_000 {
        push(
            Diagnostic::error(
                format!("{p}/role-too-long"),
                format!("the role of {a} has {role} characters, {p} accepts 100000"),
            )
            .with_fix(format!("shorten the role file of {a}")),
            at(&["role".into()]),
        );
    }

    // Tools a `<tool>.*` deny leaves out reach nothing, so nothing is checked about them.
    let checked: Vec<&ToolSpec> = agent
        .tools
        .iter()
        .filter(|t| !server_denied(agent, t.name()))
        .collect();
    let tool_at = |t: &str, keys: &[&str]| {
        let mut path: Vec<PathSegment> = vec!["tools".into(), t.into()];
        path.extend(keys.iter().map(|k| PathSegment::from(*k)));
        path
    };
    // At the tool itself: the core drops a tool an agent lists twice, so an index into the
    // agent's list could name another line.
    for tool in &checked {
        if let ToolSpec::Stdio { name, .. } = tool {
            push(
                Diagnostic::error(
                    format!("{p}/stdio-tool"),
                    format!("{p} connects to MCP servers by url, but tool {name} runs a command"),
                )
                .with_fix(format!(
                    "use a remote MCP server url, or move {a} to a provider that runs local servers"
                )),
                tool_at(name, &[]),
            );
        }
    }
    let urls: Vec<_> = checked
        .iter()
        .filter_map(|t| match t {
            ToolSpec::Http { name, url, headers } => Some((name.as_str(), url.as_str(), headers)),
            ToolSpec::Stdio { .. } => None,
        })
        .collect();
    for (t, url, _) in &urls {
        if url.contains("${") {
            push(
                Diagnostic::error(
                    format!("{p}/variable"),
                    format!("{p} doesn't expand variables in tools.{t}.url"),
                )
                .with_fix("write the url without variables"),
                tool_at(t, &["url"]),
            );
        }
    }
    for (t, url, _) in &urls {
        let length = url.chars().count();
        if length > 2048 {
            push(
                Diagnostic::error(
                    format!("{p}/url-too-long"),
                    format!("tools.{t}.url has {length} characters, {p} accepts 2048"),
                ),
                tool_at(t, &["url"]),
            );
        }
    }
    for (t, _, headers) in &urls {
        for (header, _) in headers.iter().filter(|(h, v)| !bearer(h, v)) {
            push(
                Diagnostic::error(
                    format!("{p}/tool-headers"),
                    format!("{p} can't send the {header} header of tools.{t}"),
                )
                .with_fix(format!(
                    "remove it from tools.{t}, or give {a} a tool without it"
                )),
                tool_at(t, &["headers", header]),
            );
        }
    }
    for (t, url, headers) in &urls {
        for (header, _) in headers.iter().filter(|(h, v)| bearer(h, v)) {
            push(
                Diagnostic::warning(
                    format!("{p}/vault-credential"),
                    format!(
                        "{p} takes tool credentials from a vault when a session starts, so Escadre doesn't send the {header} header of tools.{t}"
                    ),
                )
                .with_fix(format!(
                    "add a static_bearer credential for {} to the vault your sessions use",
                    normalize_url(url)
                )),
                tool_at(t, &["headers", header]),
            );
        }
    }
    let servers = kept_tools(agent).len();
    if servers > 20 {
        push(
            Diagnostic::error(
                format!("{p}/too-many-tools"),
                format!("{p} agents can connect to 20 MCP servers, {a} has {servers}"),
            )
            .with_fix(format!("remove some tools from {a}")),
            at(&["tools".into()]),
        );
    }
    for (level_name, verb, list) in [
        ("allow", "allow", &agent.rights.allow),
        ("ask", "ask before", &agent.rights.ask),
    ] {
        for right in list {
            if let Right::Mcp { tool, name } = right
                && name != "*"
                && server_denied(agent, tool)
            {
                push(
                    Diagnostic::error(
                        format!("{p}/denied-server-tool"),
                        format!("{tool}.* is denied, so {p} can't also {verb} {tool}.{name}"),
                    )
                    .with_fix(format!(
                        "remove {tool}.{name}, or move {tool}.* out of deny"
                    )),
                    at(&["rights".into(), level_name.into()]),
                );
            }
        }
    }
    let rights = &agent.rights;
    if !(rights.allow.is_empty() && rights.ask.is_empty() && rights.deny.is_empty()) {
        push(
            Diagnostic::warning(
                format!("{p}/experimental"),
                format!("{p} support for rights, which a session can override, is experimental"),
            )
            .with_fix("start sessions with the agent's id and no agent_with_overrides, so they use its latest version"),
            at(&["rights".into()]),
        );
    }

    let skill_at = |i: usize| at(&["skills".into(), i.into()]);
    let fronts: Vec<Option<(Option<String>, Option<String>)>> = agent
        .skills
        .iter()
        .map(|s| {
            s.files
                .iter()
                .find(|f| f.path == "SKILL.md")
                .and_then(|f| front_matter(&f.content))
        })
        .collect();
    for (i, skill) in agent.skills.iter().enumerate() {
        if !matches!(&fronts[i], Some((Some(_), Some(_)))) {
            push(
                Diagnostic::error(
                    format!("{p}/skill-front-matter"),
                    format!(
                        "{}/SKILL.md needs front matter with a name and a description",
                        skill.name
                    ),
                )
                .with_fix("start it with ---, then name: and description: lines, then ---"),
                skill_at(i),
            );
        }
    }
    for (i, skill) in agent.skills.iter().enumerate() {
        if let Some((Some(name), _)) = &fronts[i]
            && !skill_name(name)
        {
            push(
                Diagnostic::error(
                    format!("{p}/skill-name"),
                    format!(
                        "skill name \"{name}\" in {}/SKILL.md should use lowercase letters, digits and hyphens, at most 64, without \"anthropic\" or \"claude\"",
                        skill.name
                    ),
                )
                .with_fix("rename it in the front matter"),
                skill_at(i),
            );
        }
    }
    for (i, skill) in agent.skills.iter().enumerate() {
        if let Some((_, Some(description))) = &fronts[i] {
            let length = description.chars().count();
            if !(1..=1024).contains(&length) || has_xml_tag(description) {
                push(
                    Diagnostic::error(
                        format!("{p}/skill-description"),
                        format!(
                            "the description in {}/SKILL.md should have 1 to 1024 characters and no XML tags",
                            skill.name
                        ),
                    ),
                    skill_at(i),
                );
            }
        }
    }
    for (i, skill) in agent.skills.iter().enumerate() {
        let bytes: usize = skill.files.iter().map(|f| f.content.len()).sum();
        if bytes >= 30_000_000 {
            push(
                Diagnostic::error(
                    format!("{p}/skill-size"),
                    format!(
                        "{} holds {:.1} MB, {p} accepts skills under 30 MB",
                        skill.name,
                        bytes as f64 / 1_000_000.0
                    ),
                ),
                skill_at(i),
            );
        }
    }
    for (i, skill) in agent.skills.iter().enumerate() {
        let label = display_name(a, skill).chars().count();
        if label > 255 {
            push(
                Diagnostic::error(
                    format!("{p}/skill-label"),
                    format!(
                        "the skill folder name of {} is too long for {p} (its label would have {label} characters, 255 at most)",
                        skill.name
                    ),
                )
                .with_fix("shorten the folder name"),
                skill_at(i),
            );
        }
    }
    // Each file goes up as `<skill>/<path>`, so the folder name counts too.
    for (i, skill) in agent.skills.iter().enumerate() {
        if skill.name.contains(unsafe_in_file_names) {
            push(
                Diagnostic::error(
                    format!("{p}/skill-path"),
                    format!("{} has a folder name {p} can't upload", skill.name),
                )
                .with_fix("rename that skill's folder"),
                skill_at(i),
            );
        }
        if let Some(file) = skill
            .files
            .iter()
            .find(|f| f.path.contains(unsafe_in_file_names))
        {
            push(
                Diagnostic::error(
                    format!("{p}/skill-path"),
                    format!(
                        "{} has a file name {p} can't upload: {}",
                        skill.name, file.path
                    ),
                )
                .with_fix("rename that file"),
                skill_at(i),
            );
        }
    }
    if !agent.skills.is_empty()
        && level(agent, &Right::Builtin(BuiltinRight::FilesRead)) == Some(Setting::Off)
    {
        push(
            Diagnostic::error(
                format!("{p}/skills-need-read"),
                format!("{p} loads skills with the read tool, so {a} can't have skills while files.read is denied"),
            )
            .with_fix(format!("allow or ask before files.read, or remove skills from {a}")),
            at(&["rights".into(), "deny".into()]),
        );
    }
    if let Some(first) = agent.skills.first() {
        push(
            Diagnostic::warning(
                format!("{p}/experimental"),
                format!("{p} support for custom skills is experimental"),
            )
            .with_fix(format!(
                "after apply, check that {a} lists {} in the account",
                first.name
            )),
            at(&["skills".into()]),
        );
    }
    found
}
