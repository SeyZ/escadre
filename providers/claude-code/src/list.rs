//! What `import` finds for `claude-code` (M7 spec §7.3): each trusted workspace that holds
//! `CLAUDE.md` or `.claude/settings.json`, turned back into an agent, and every reason it
//! can't be imported as it is. Read only; no message quotes a value or text from a file
//! beyond the names, rules and paths §7.3 shows.

use escadre_provider::kit::detect::tilde;
use escadre_provider::kit::import::{
    NOT_SHOWN, SecretSlot, agent_name, instruction_body, is_literal, is_secret_name, literal_url,
    literal_value, looks_secret, secret_flag, url_has_credential, variable_candidates,
};
use escadre_provider::kit::walk::{self, skills};
use escadre_provider::{
    BuiltinRight, Diagnostic, EntryKind, ImportedAgent, ImportedRights, ListContext, Result, Right,
    ToolSpec, Unsupported,
};
use serde_json::Value;

use crate::detect::config_dir;
use crate::model::{self, Beyond, Server};
use crate::render::to_permission_rule;

const KEEP_OUT: &str = "leave this agent out of Escadre for now if they restrict it; otherwise remove them, then rerun escadre import";
const FIX_IT: &str = "fix it, then rerun escadre import";
const SETTINGS: &str = ".claude/settings.json";
const MCP: &str = ".mcp.json";

/// The keys of `projects` in `file`, in file order, and a warning when it can't be read.
fn projects(ctx: &ListContext, file: &str) -> (Vec<String>, Option<Diagnostic>) {
    let shown = tilde(file, &ctx.host.home);
    let warn = |message: String| {
        Some(Diagnostic::warning(
            "claude-code/projects-unreadable",
            message,
        ))
    };
    let text = match ctx.host.fs.read(file) {
        Ok(Some(text)) => text,
        Ok(None) => return (Vec::new(), None),
        Err(_) => return (Vec::new(), warn(format!("can't read {shown}"))),
    };
    match model::parse_json(&text) {
        Err(at) => (
            Vec::new(),
            warn(format!(
                "can't read {shown}: line {}, column {}",
                at.line, at.column
            )),
        ),
        // A file without `projects` has none yet; anything but an object is unreadable.
        Ok(value) => match value.as_object().map(|o| o.get("projects")) {
            Some(None) => (Vec::new(), None),
            Some(Some(Value::Object(projects))) => (projects.keys().cloned().collect(), None),
            _ => (Vec::new(), warn(format!("can't read {shown}"))),
        },
    }
}

/// Every candidate: the projects of `~/.claude.json`, then of `$CLAUDE_CONFIG_DIR/.claude.json`,
/// then `--path`, each directory once. Warnings about the listing as a whole ride on an agent
/// with an empty name (M7 plan Decision 20). A workspace that can't be read is still a
/// candidate, blocked by what it couldn't read.
pub fn list(ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
    let home = ctx.host.home.trim_end_matches('/');
    let mut files = vec![format!("{home}/.claude.json")];
    if ctx
        .host
        .env
        .get("CLAUDE_CONFIG_DIR")
        .is_some_and(|d| d.starts_with('/'))
    {
        let file = format!("{}/.claude.json", config_dir(home, &ctx.host.env));
        if !files.contains(&file) {
            files.push(file);
        }
    }
    let mut dirs: Vec<String> = Vec::new();
    let mut warnings = Vec::new();
    for file in &files {
        let (found, warning) = projects(ctx, file);
        warnings.extend(warning);
        dirs.extend(found);
    }
    dirs.extend(ctx.paths.iter().cloned());
    let mut seen: Vec<String> = Vec::new();
    let mut agents = Vec::new();
    for dir in dirs {
        let dir = dir.trim_end_matches('/').to_string();
        if !dir.starts_with('/') || dir == home || seen.contains(&dir) {
            continue;
        }
        seen.push(dir.clone());
        // An error means it may be there: the reads below say what they couldn't read.
        let has = |file: &str| ctx.host.fs.exists(&format!("{dir}/{file}")).unwrap_or(true);
        if has("CLAUDE.md") || has(SETTINGS) {
            agents.push(agent(ctx, &dir));
        }
    }
    if !warnings.is_empty() {
        agents.insert(
            0,
            ImportedAgent {
                warnings,
                ..ImportedAgent::default()
            },
        );
    }
    Ok(agents)
}

/// `Bash` → `shell` (the inverse of M1's `to_permission_rule`), `mcp__github__x` → `github.x`,
/// `mcp__github` → `github.*`; `None` for a rule Escadre can't express (a pattern, another tool).
fn right_of(rule: &str) -> Option<String> {
    if let Some(builtin) = BuiltinRight::ALL
        .into_iter()
        .find(|b| to_permission_rule(&Right::Builtin(*b)) == rule)
    {
        return Some(builtin.as_str().into());
    }
    let rest = rule.strip_prefix("mcp__")?;
    match rest.split_once("__") {
        None if is_tool_name(rest) => Some(format!("{rest}.*")),
        Some((server, tool))
            if is_tool_name(server)
                && !tool.is_empty()
                && tool
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') =>
        {
            Some(format!("{server}.{tool}"))
        }
        _ => None,
    }
}

/// The server an MCP rule names.
fn server_of(rule: &str) -> Option<&str> {
    let rest = rule.strip_prefix("mcp__")?;
    let server = rest.split_once("__").map_or(rest, |(server, _)| server);
    (!server.is_empty()).then_some(server)
}

/// A tool name M1 accepts (`[a-z][a-z0-9-]{0,62}`, not a built-in right's prefix).
fn is_tool_name(name: &str) -> bool {
    (1..=63).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !matches!(name, "shell" | "files" | "web")
}

/// The text of `label` in the workspace, its id added to `a.files` when it may exist; a read
/// that fails is a row.
fn read(
    ctx: &ListContext,
    dir: &str,
    label: &str,
    a: &mut ImportedAgent,
    rows: &mut Vec<Unsupported>,
) -> Option<Option<String>> {
    match ctx.host.fs.read(&format!("{dir}/{label}")) {
        Ok(text) => {
            if text.is_some() {
                a.files.push(format!("file:{dir}/{label}"));
            }
            Some(text)
        }
        Err(_) => {
            a.files.push(format!("file:{dir}/{label}"));
            rows.push(walk::unreadable(label, EntryKind::File));
            None
        }
    }
}

fn invalid_json(label: &str, at: model::Invalid) -> Unsupported {
    Unsupported::new(
        label,
        format!("isn't valid JSON (line {}, column {})", at.line, at.column),
    )
    .with_fix(FIX_IT)
}

fn agent(ctx: &ListContext, dir: &str) -> ImportedAgent {
    let base = dir.rsplit('/').next().unwrap_or(dir);
    let shown = tilde(dir, &ctx.host.home);
    let mut a = ImportedAgent {
        name: agent_name(base),
        identity: dir.to_string(),
        native: shown.clone(),
        name_is_native: false,
        workspace: Some(dir.to_string()),
        ..ImportedAgent::default()
    };
    let mut rows: Vec<Unsupported> = Vec::new();
    match read(ctx, dir, "CLAUDE.md", &mut a, &mut rows) {
        Some(Some(text)) => a.role = instruction_body(&text).to_string(),
        Some(None) => rows.push(
            Unsupported::new("CLAUDE.md", "is missing, and Escadre writes the role there")
                .with_fix("create it with the agent's instructions"),
        ),
        None => {}
    }
    // `.mcp.json` first: the rules check the servers it defines. `None` when it exists but can't
    // be modeled, so no row guesses them.
    let servers: Option<Vec<String>> = match read(ctx, dir, MCP, &mut a, &mut rows) {
        Some(None) => Some(Vec::new()),
        Some(Some(text)) => match model::parse_json(&text) {
            Err(at) => {
                rows.push(invalid_json(MCP, at));
                None
            }
            Ok(value) => tools(&value, &mut a, &mut rows),
        },
        None => None,
    };
    match read(ctx, dir, SETTINGS, &mut a, &mut rows) {
        Some(None) => rows.push(
            Unsupported::new(
                SETTINGS,
                "is missing, and Escadre writes permissions.defaultMode there",
            )
            .with_fix("create it with {\"permissions\": {\"defaultMode\": \"default\"}}"),
        ),
        Some(Some(text)) => match model::parse_json(&text) {
            Err(at) => rows.push(invalid_json(SETTINGS, at)),
            Ok(value) => settings(&value, servers.as_deref(), &mut a, &mut rows),
        },
        None => {}
    }
    let found = skills(
        ctx.host.fs,
        &format!("{dir}/.claude/skills"),
        ".claude/skills",
    );
    a.skills = found.skills;
    a.files.extend(found.ids);
    rows.extend(found.problems);
    // Subagents only warn, so a folder that can't be listed is left to Claude Code.
    let subagents: Vec<String> = ctx
        .host
        .fs
        .entries(&format!("{dir}/.claude/agents"))
        .ok()
        .flatten()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|e| e.name.strip_suffix(".md").map(String::from))
        .collect();
    if !subagents.is_empty() {
        a.warnings.push(
            Diagnostic::warning(
                "claude-code/subagents",
                format!(
                    "{shown}/.claude/agents has subagents escadre.yaml doesn't describe: {}",
                    subagents.join(", ")
                ),
            )
            .with_fix("they keep working as they are"),
        );
    }
    a.unsupported = rows;
    a
}

/// `.mcp.json`'s servers as tools, in file order, `${VAR}` kept as written. Returns the names
/// of the servers it defines, or `None` when the file holds more than `mcpServers`.
fn tools(value: &Value, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) -> Option<Vec<String>> {
    let Some(servers) = model::servers(value) else {
        let other: Vec<String> = match value.as_object() {
            Some(o) => o
                .iter()
                .filter(|(k, v)| *k != "mcpServers" || !v.is_object())
                .map(|(k, _)| k.clone())
                .collect(),
            None => vec!["the whole file".into()],
        };
        rows.push(
            Unsupported::new(
                MCP,
                format!(
                    "holds settings Escadre doesn't manage: {}",
                    other.join(", ")
                ),
            )
            .with_fix(KEEP_OUT),
        );
        return None;
    };
    let mut names = Vec::new();
    for (name, server) in servers {
        names.push(name.clone());
        if !is_tool_name(&name) {
            rows.push(
                Unsupported::new(
                    MCP,
                    format!(
                        "has a server name Escadre can't use: {}",
                        Value::from(name.as_str())
                    ),
                )
                .with_fix(
                    "rename it with lowercase letters, digits and dashes (not shell, files or web)",
                ),
            );
            continue;
        }
        match server {
            Ok(server) => tool(&name, server, a, rows),
            Err(beyond) => {
                let what = match beyond {
                    Beyond::Keys(keys) if keys.is_empty() => "the whole entry".into(),
                    Beyond::Keys(keys) => keys.join(", "),
                    Beyond::Type(kind) if looks_secret(&kind) => format!("type {NOT_SHOWN}"),
                    Beyond::Type(kind) => format!("type {}", Value::from(kind)),
                };
                rows.push(
                    Unsupported::new(
                        MCP,
                        format!("server {name} uses settings Escadre doesn't manage: {what}"),
                    )
                    .with_fix("remove them, then rerun escadre import"),
                );
            }
        }
    }
    Some(names)
}

/// A secret in `.mcp.json` the fix moves to `${variable}`.
fn secret_row(server: &str, what: String, replacement: String) -> Unsupported {
    Unsupported::new(
        MCP,
        format!("server {server} keeps a secret in the file: {what}"),
    )
    .with_fix(format!(
        "replace it with {replacement}, then export that variable where you run claude"
    ))
}

/// The first variable name §7.4 proposes for `slot`, which never involves the agent's name.
fn variable(slot: SecretSlot) -> String {
    variable_candidates("", &slot)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// One server that fits the model, as a tool: its secrets are rows, its literal values and
/// absolute command warnings (§7.4, DECISIONS 73 R5, R9).
fn tool(name: &str, server: Server, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) {
    let values: Vec<&str> = match &server {
        Server::Stdio { command, args, env } => std::iter::once(command.as_str())
            .chain(args.iter().map(String::as_str))
            .chain(env.iter().map(|(_, v)| v.as_str()))
            .collect(),
        Server::Http { url, headers } => std::iter::once(url.as_str())
            .chain(headers.iter().map(|(_, v)| v.as_str()))
            .collect(),
    };
    if let Some(default) = values.iter().find_map(|v| with_default(v)) {
        rows.push(
            Unsupported::new(
                MCP,
                format!("server {name} uses a default Escadre can't express: {default}"),
            )
            .with_fix("drop the :- part"),
        );
    }
    match server {
        Server::Stdio { command, args, env } => {
            let line: Vec<String> = std::iter::once(command.clone())
                .chain(args.iter().cloned())
                .collect();
            if let Some(flag) = secret_flag(&line) {
                rows.push(
                    Unsupported::new(
                        MCP,
                        format!("server {name} keeps a secret in its args: {flag}"),
                    )
                    .with_fix("pass it through an environment variable, then rerun escadre import"),
                );
            }
            for (key, value) in &env {
                if !is_literal(value) {
                    continue;
                }
                if is_secret_name(key) {
                    let slot = SecretSlot::Env {
                        tool: name.into(),
                        key: key.clone(),
                    };
                    rows.push(secret_row(
                        name,
                        format!("env {key}"),
                        format!("${{{}}}", variable(slot)),
                    ));
                } else {
                    a.warnings
                        .push(literal_value(&format!("tools.{name}.env.{key}")));
                }
            }
            if args.iter().any(|arg| is_literal(arg)) {
                a.warnings
                    .push(literal_value(&format!("tools.{name}.args")));
            }
            if command.starts_with('/') {
                let message = if looks_secret(&command) {
                    format!("tools.{name}.command runs a command by absolute path {NOT_SHOWN}")
                } else {
                    format!(
                        "tools.{name}.command is an absolute path ({command}), so it only works where that file exists"
                    )
                };
                a.warnings.push(
                    Diagnostic::warning("import/absolute-command", message)
                        .with_fix("use the command's name if it's on PATH"),
                );
            }
            a.tools.push(ToolSpec::Stdio {
                name: name.into(),
                command,
                args,
                env: env.into_iter().collect(),
            });
        }
        Server::Http { url, headers } => {
            let bearer = || variable(SecretSlot::Bearer { tool: name.into() });
            if url_has_credential(&url) {
                rows.push(
                    Unsupported::new(MCP, format!("server {name} has a credential in its url"))
                        .with_fix(format!(
                            "move it to a header that reads ${{{}}}, then rerun escadre import",
                            bearer()
                        )),
                );
            } else {
                a.warnings.extend(literal_url(name, &url));
            }
            for (header, value) in &headers {
                if !is_literal(value) {
                    continue;
                }
                let replacement = if header.eq_ignore_ascii_case("authorization")
                    && value.starts_with("Bearer ")
                {
                    format!("Bearer ${{{}}}", bearer())
                } else {
                    let slot = SecretSlot::Header {
                        tool: name.into(),
                        header: header.clone(),
                    };
                    format!("${{{}}}", variable(slot))
                };
                rows.push(secret_row(name, format!("header {header}"), replacement));
            }
            a.tools.push(ToolSpec::Http {
                name: name.into(),
                url,
                headers: headers.into_iter().collect(),
            });
        }
    }
}

/// The first `${NAME:-default}` in `value`, shown as `${NAME:-…}`: a default is often a literal
/// token no masker knows, so it never prints (DECISIONS 73, R6).
fn with_default(value: &str) -> Option<String> {
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let inner = &rest[start + 2..];
        let end = inner.find('}')?;
        if let Some((name, _)) = inner[..end].split_once(":-") {
            let plain =
                !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_');
            return Some(format!("${{{}:-…}}", if plain { name } else { "…" }));
        }
        rest = &inner[end + 1..];
    }
    None
}

/// `<label>: <text>`, or `<label> (it looks like … isn't shown)` when `text` looks like it holds a
/// secret (DECISIONS 80).
fn quoted(label: &str, text: &str) -> String {
    if looks_secret(text) {
        format!("{label} {NOT_SHOWN}")
    } else {
        format!("{label}: {text}")
    }
}

/// `.claude/settings.json`: the model, the rights, and what Escadre can't write.
/// `servers` is `None` when `.mcp.json` couldn't be modeled: the checks against it are skipped.
fn settings(
    value: &Value,
    servers: Option<&[String]>,
    a: &mut ImportedAgent,
    rows: &mut Vec<Unsupported>,
) {
    let Some(found) = model::settings(value) else {
        rows.push(
            Unsupported::new(
                SETTINGS,
                "holds settings Escadre doesn't manage: the whole file",
            )
            .with_fix(KEEP_OUT),
        );
        return;
    };
    if !found.other.is_empty() {
        rows.push(
            Unsupported::new(
                SETTINGS,
                format!(
                    "holds settings Escadre doesn't manage: {}",
                    found.other.join(", ")
                ),
            )
            .with_fix(KEEP_OUT),
        );
    }
    a.model = found.model.clone();
    let permissions = found.permissions.clone().unwrap_or_default();
    let mode_fix = "set permissions.defaultMode to \"default\"";
    match permissions.default_mode.as_deref() {
        Some("default") => {}
        None => rows.push(
            Unsupported::new(
                SETTINGS,
                "has no permissions.defaultMode, and Escadre always writes \"default\"",
            )
            .with_fix(mode_fix),
        ),
        Some(mode) if looks_secret(mode) => rows.push(
            Unsupported::new(
                SETTINGS,
                format!("sets permissions.defaultMode {NOT_SHOWN}"),
            )
            .with_fix(mode_fix),
        ),
        Some(mode) => rows.push(
            Unsupported::new(
                SETTINGS,
                format!(
                    "sets permissions.defaultMode to {}, and Escadre always writes \"default\"",
                    Value::from(mode)
                ),
            )
            .with_fix(mode_fix),
        ),
    }
    let mut rights = ImportedRights::default();
    let mut seen: Vec<(String, &str)> = Vec::new();
    for (level, list) in [
        ("allow", &permissions.allow),
        ("ask", &permissions.ask),
        ("deny", &permissions.deny),
    ] {
        for rule in list {
            let undefined = server_of(rule)
                .filter(|s| servers.is_some_and(|names| !names.iter().any(|n| n == s)));
            if let Some(server) = undefined {
                let label = "has a rule for a server .mcp.json doesn't define";
                // The fix quotes the server too, so both are checked.
                let row = if looks_secret(rule) || looks_secret(server) {
                    Unsupported::new(SETTINGS, format!("{label} {NOT_SHOWN}"))
                        .with_fix("remove it, or add its server to .mcp.json")
                } else {
                    Unsupported::new(SETTINGS, format!("{label}: {rule}"))
                        .with_fix(format!("remove it, or add {server} to .mcp.json"))
                };
                rows.push(row);
                continue;
            }
            let Some(right) = right_of(rule) else {
                rows.push(match level {
                    "deny" => Unsupported::new(
                        SETTINGS,
                        quoted("has a deny rule Escadre can't express", rule),
                    )
                    .with_fix(
                        "leave this agent out of Escadre for now: removing the rule would let it do more",
                    ),
                    _ => Unsupported::new(
                        SETTINGS,
                        quoted("has a rule Escadre can't express", rule),
                    )
                    .with_fix(
                        "remove it (Claude Code then asks before those calls), then rerun escadre import",
                    ),
                });
                continue;
            };
            match seen.iter().find(|(r, _)| *r == right) {
                Some((_, earlier)) if *earlier == level => continue,
                Some((_, earlier)) => {
                    rows.push(
                        Unsupported::new(
                            SETTINGS,
                            if looks_secret(rule) {
                                format!("lists a rule in both {earlier} and {level} {NOT_SHOWN}")
                            } else {
                                format!("lists {rule} in both {earlier} and {level}")
                            },
                        )
                        .with_fix(format!(
                            "keep it in {level} only, then rerun escadre import"
                        )),
                    );
                    continue;
                }
                None => seen.push((right.clone(), level)),
            }
            match level {
                "allow" => rights.allow.push(right),
                "ask" => rights.ask.push(right),
                _ => rights.deny.push(right),
            }
        }
    }
    a.rights = rights;
    let Some(servers) = servers else {
        return;
    };
    let enabled = found.enabled.clone().unwrap_or_default();
    if enabled != servers {
        let list: Vec<String> = servers
            .iter()
            .map(|s| Value::from(s.as_str()).to_string())
            .collect();
        rows.push(
            Unsupported::new(
                SETTINGS,
                format!(
                    "should set enabledMcpjsonServers to [{}], the servers of .mcp.json in order",
                    list.join(", ")
                ),
            )
            .with_fix("set it to that list"),
        );
    }
}
