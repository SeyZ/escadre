//! What `import` finds for `kimi` (M8 spec §8.9, §3.5, M7 §7.2 to §7.4): every agent file of
//! each `--path` directory, turned back into its agent from that file, `.kimi-code/mcp.json` and
//! `.kimi-code/skills/`, its secret values moved to variables, and why it can't be imported as it
//! is. Kimi keeps no list of its workspaces, so nothing else is a candidate. Read only. Text from
//! a file is quoted only once it doesn't look like a secret (DECISIONS 80), and what does is
//! never turned into a name, a tool, a right or a variable (DECISIONS 82, 94, 95); a file that
//! can't be read blocks its own candidate only (DECISIONS 73 R17).

use escadre_provider::kit::detect::tilde;
use escadre_provider::kit::diagnostics::{LEAVE_OUT, invalid_json, unmanaged};
use escadre_provider::kit::grammar::is_mcp_tool_name;
use escadre_provider::kit::import::{
    NOT_SHOWN, SecretSlot, agent_name, args_secret, bad_server_name, command_secret,
    command_warnings, credential_in_url, follows_value_rules, hidden_key, is_secret_name, listed,
    literal_url, literal_value, looks_secret, plain_reference, push_once, quotable, quoted,
    read_or_row, secret_rule, take_value, unusable_secret, unusable_secret_row,
};
use escadre_provider::kit::paths::join;
use escadre_provider::kit::walk::{skills, unreadable};
use escadre_provider::{
    BuiltinRight, EntryKind, ImportedAgent, ImportedRights, ListContext, Right, Rights, ToolSpec,
    Unsupported,
};
use serde_json::Value as Json;

use crate::agent_file::{DESCRIPTION, label as agent_label};
use crate::model::{self, AgentFile, Beyond, KEYS, Problem, Value};
use crate::rights::{allow_pattern, builtin_tools, deny_pattern, written};
use crate::{GITIGNORE, MCP_JSON, SKILLS};

/// Where Kimi reads a workspace's agent files.
const AGENTS: &str = ".kimi-code/agents";
const REMOVE_IT: &str = "remove it, then rerun escadre import";
const RENAME: &str =
    "rename it with lowercase letters, digits and single dashes, then rerun escadre import";

/// Each regular `*.md` file directly in `W/.kimi-code/agents/` of each absolute `--path`
/// directory, once, in the order given. Never fails: what can't be read is a row on its
/// candidate.
pub(crate) fn list(ctx: &ListContext) -> Vec<ImportedAgent> {
    let fs = ctx.host.fs;
    let mut seen: Vec<&str> = Vec::new();
    let mut agents = Vec::new();
    for path in &ctx.paths {
        let w = path.trim_end_matches('/');
        if !w.starts_with('/') || seen.contains(&w) {
            continue;
        }
        seen.push(w);
        let entries = match fs.entries(&join(w, AGENTS)) {
            Ok(entries) => entries.unwrap_or_default(),
            Err(_) => {
                agents.push(unlisted(ctx, w));
                continue;
            }
        };
        for entry in entries {
            // A symlink is never followed, so it isn't an agent file.
            if entry.kind == EntryKind::File && entry.name.len() > 3 && entry.name.ends_with(".md")
            {
                let n = agents.len() + 1;
                agents.push(agent(ctx, w, &entry.name, n));
            }
        }
    }
    agents
}

/// The candidate for a workspace whose agent folder can't be listed, named after the workspace
/// and blocked (R14).
fn unlisted(ctx: &ListContext, w: &str) -> ImportedAgent {
    ImportedAgent {
        name: agent_name(w.rsplit('/').next().unwrap_or(w)),
        identity: w.to_string(),
        native: tilde(w, &ctx.host.home),
        workspace: Some(w.to_string()),
        unsupported: vec![unreadable(AGENTS, EntryKind::Dir)],
        ..ImportedAgent::default()
    }
}

/// What `mcp.json` gives the agent file's patterns to match.
#[derive(Default)]
struct Servers {
    /// The names that pass the server name gate, in file order.
    names: Vec<String>,
    /// The names that don't: patterns that name them get no row of their own.
    refused: Vec<String>,
}

/// The agent of `W/.kimi-code/agents/<file>`, the `n`th the listing finds.
fn agent(ctx: &ListContext, w: &str, file: &str, n: usize) -> ImportedAgent {
    let fs = ctx.host.fs;
    let label = format!("{AGENTS}/{file}");
    let mut a = ImportedAgent {
        identity: w.to_string(),
        native: tilde(w, &ctx.host.home),
        name_is_native: true,
        workspace: Some(w.to_string()),
        ..ImportedAgent::default()
    };
    let mut rows = Vec::new();
    let parsed = match read_or_row(fs, w, &label, &mut a.files, &mut rows) {
        Some(Some(text)) => match model::agent_file(&text) {
            Ok(file) => Some(file),
            Err(at) => {
                rows.push(
                    Unsupported::new(
                        &label,
                        format!(
                            "has front matter that isn't valid YAML (line {}, column {})",
                            at.line, at.column
                        ),
                    )
                    .with_fix("fix it, then rerun escadre import"),
                );
                None
            }
        },
        _ => None,
    };
    let stem = &file[..file.len() - ".md".len()];
    let named = parsed.as_ref().and_then(|f| f.get("name"));
    let native = named.and_then(Value::text).unwrap_or(stem);
    // A name that looks like a secret never names the agent (DECISIONS 95 (c)).
    let hidden = looks_secret(native);
    a.name = match hidden {
        true => format!("agent-{n}"),
        false => agent_name(native),
    };
    a.role = parsed.as_ref().map(AgentFile::role).unwrap_or_default();

    let mcp_path = join(w, MCP_JSON);
    let shown = tilde(&mcp_path, &ctx.host.home);
    let mut mcp_rows = Vec::new();
    let found = read_or_row(fs, w, MCP_JSON, &mut a.files, &mut mcp_rows);
    let servers = found.and_then(|text| match text {
        None => Some(Vec::new()),
        Some(text) => read_servers(&text, &mut mcp_rows),
    });
    let known = servers.map(|servers| {
        let mut known = Servers::default();
        for (name, server) in servers {
            let quote = |name: &str| Json::from(name).to_string();
            if let Some(row) = bad_server_name(MCP_JSON, &name, quote) {
                mcp_rows.push(row);
                known.refused.push(name);
                continue;
            }
            match server {
                Ok(tool) => take(&mut a, tool, &shown, &mut mcp_rows),
                Err(problem) => mcp_rows.extend(problem_rows(&name, &problem)),
            }
            known.names.push(name);
        }
        known
    });

    if let Some(file) = &parsed {
        if file.keys.is_none() {
            rows.push(
                Unsupported::new(&label, "has no front matter Escadre can read as settings")
                    .with_fix(LEAVE_OUT),
            );
        } else {
            rows.extend(name_rows(named, hidden, stem, &a.name, &label));
            a.rights = rights(file, known.as_ref(), &label, &mut rows);
            rows.extend(front_matter_rows(file, &label));
            if file.get("tools").and_then(Value::items).is_some() {
                mcp_rows.extend(left_out(&a.tools, &a.rights));
            }
        }
    }
    rows.extend(mcp_rows);
    read_or_row(fs, w, GITIGNORE, &mut a.files, &mut rows);
    let found = skills(fs, &join(w, SKILLS), SKILLS);
    a.skills = found.skills;
    a.files.extend(found.ids);
    rows.extend(found.problems);
    a.unsupported = rows;
    a
}

/// The servers of `mcp.json`'s `text`, or `None` with its row when it holds no servers Escadre
/// can read.
fn read_servers(
    text: &str,
    rows: &mut Vec<Unsupported>,
) -> Option<Vec<(String, Result<ToolSpec, Problem>)>> {
    let unread = |message: &str| Unsupported::new(MCP_JSON, message).with_fix(LEAVE_OUT);
    let root = match model::parse_json(text) {
        Err(at) => {
            rows.push(invalid_json(MCP_JSON, at.line, at.column));
            return None;
        }
        Ok(Json::Object(root)) => root,
        Ok(_) => {
            rows.push(unread(
                "isn't a JSON object, so Escadre can't read its servers",
            ));
            return None;
        }
    };
    let others: Vec<&String> = root.keys().filter(|key| *key != "mcpServers").collect();
    if !others.is_empty() {
        rows.push(unmanaged(MCP_JSON, &others));
    }
    match root.get("mcpServers") {
        None => Some(Vec::new()),
        Some(Json::Object(servers)) => Some(model::servers(servers)),
        Some(_) => {
            rows.push(unread(
                "has an mcpServers that isn't an object, so Escadre can't read its servers",
            ));
            None
        }
    }
}

/// The rows for the agent's name: none written (N1), one Escadre can't use, or a file it would
/// write under another name.
fn name_rows(
    named: Option<&Value>,
    hidden: bool,
    stem: &str,
    name: &str,
    label: &str,
) -> Vec<Unsupported> {
    let mut rows = Vec::new();
    let message = match named.map(Value::text) {
        // DECISIONS 115 (N1): Kimi takes the file's name, but render always writes `name`.
        None => {
            let fix = match hidden {
                true => "set name to the agent's name, then rerun escadre import".to_string(),
                false => format!("set name: {name}, then rerun escadre import"),
            };
            rows.push(
                Unsupported::new(label, "has no name, and Escadre always writes one").with_fix(fix),
            );
            None
        }
        _ if hidden => {
            Some("has a name that looks like it holds a secret, so it isn't shown".into())
        }
        Some(Some(text)) if agent_name(text) != text => Some(format!(
            "has a name Escadre can't use as an agent name: {}",
            Json::from(text)
        )),
        Some(None) => Some("has a name Escadre can't use as an agent name".to_string()),
        Some(Some(_)) => None,
    };
    match message {
        Some(message) => rows.push(Unsupported::new(label, message).with_fix(RENAME)),
        None if !hidden && stem != name => rows.push(
            Unsupported::new(
                label,
                format!(
                    "holds the agent {name}, and Escadre writes it to {}",
                    agent_label(name)
                ),
            )
            .with_fix(format!("rename it to {name}.md, then rerun escadre import")),
        ),
        None => {}
    }
    rows
}

/// The rights the agent file's lists give (§8.9's mapping), and a row for each name or pattern
/// Escadre doesn't write. A built-in right is allowed when all its tools are in `tools` and none
/// in `disallowedTools`, denied the other way round, else unlisted with a row (§8.4's order). MCP
/// rights follow the lists' order, so the agent renders them back in place. A pattern that looks
/// like a secret never becomes a right (DECISIONS 82).
fn rights(
    file: &AgentFile,
    servers: Option<&Servers>,
    label: &str,
    rows: &mut Vec<Unsupported>,
) -> ImportedRights {
    if file.get("description").and_then(Value::text) != Some(DESCRIPTION) {
        rows.push(
            Unsupported::new(label, "has a description Escadre doesn't write").with_fix(format!(
                "set description: \"{DESCRIPTION}\", then rerun escadre import"
            )),
        );
    }
    let tools = file.get("tools").and_then(Value::items);
    if tools.is_none() {
        rows.push(
            Unsupported::new(
                label,
                "has no tools list, so kimi gives it its default tools, and Escadre always writes one",
            )
            .with_fix(LEAVE_OUT),
        );
    }
    let disallowed = file
        .get("disallowedTools")
        .and_then(Value::items)
        .unwrap_or_default();
    let mut rights = ImportedRights::default();
    let (mut neither, mut both) = (Vec::new(), Vec::new());
    for right in BuiltinRight::ALL {
        let names = builtin_tools(right);
        let denied = |n: &&str| disallowed.iter().any(|i| i == n);
        let Some(tools) = &tools else {
            if names.iter().all(&denied) {
                rights.deny.push(right.as_str().into());
            }
            continue;
        };
        let allowed = |n: &&str| tools.iter().any(|i| i == n);
        let on: Vec<&str> = names
            .iter()
            .copied()
            .filter(|n| allowed(n) && !denied(n))
            .collect();
        if on.len() == names.len() {
            rights.allow.push(right.as_str().into());
            continue;
        }
        if names.iter().all(|n| denied(n) && !allowed(n)) {
            rights.deny.push(right.as_str().into());
            continue;
        }
        if !on.is_empty() {
            rows.push(
                Unsupported::new(
                    label,
                    format!(
                        "turns on only some of the tools of {} ({}), and Escadre turns on all of them or none",
                        right.as_str(),
                        on.join(", ")
                    ),
                )
                .with_fix(LEAVE_OUT),
            );
        }
        neither.extend(names.iter().filter(|n| !allowed(n) && !denied(n)));
        both.extend(names.iter().filter(|n| allowed(n) && denied(n)));
    }
    let them = |names: &[&str]| match names.len() {
        1 => "it",
        _ => "them",
    };
    if !neither.is_empty() {
        rows.push(
            Unsupported::new(
                label,
                format!(
                    "leaves {} out of both tools and disallowedTools, and Escadre writes every built-in tool in one of them",
                    neither.join(", ")
                ),
            )
            .with_fix(format!(
                "add {} to disallowedTools, then rerun escadre import",
                them(&neither)
            )),
        );
    }
    if !both.is_empty() {
        rows.push(
            Unsupported::new(
                label,
                format!(
                    "lists {} in both tools and disallowedTools, so kimi turns {} off",
                    both.join(", "),
                    them(&both)
                ),
            )
            .with_fix(format!(
                "remove {} from tools, then rerun escadre import",
                them(&both)
            )),
        );
    }
    let builtin = |item: &str| {
        BuiltinRight::ALL
            .iter()
            .any(|r| builtin_tools(*r).contains(&item))
    };
    // A pattern that names a server mcp.json doesn't let Escadre read says nothing: that
    // server's row, or mcp.json's, says enough.
    let unread = |item: &str| match servers {
        None => item.starts_with("mcp__"),
        Some(servers) => servers.refused.iter().any(|name| {
            item.starts_with(&allow_pattern(name, "")) || item.starts_with(&deny_pattern(name, ""))
        }),
    };
    let names = servers.map(|s| s.names.as_slice()).unwrap_or_default();
    for item in tools.iter().flatten().filter(|item| !builtin(item)) {
        if looks_secret(item) {
            push_once(rows, secret_rule(label));
        } else if let Some(right) = allowed(item, names) {
            push_unique(&mut rights.allow, right);
        } else if !unread(item) {
            // DECISIONS 103's allow side (K23): a pattern Escadre writes, for no server here.
            let message = match allowed(item, &[server_of(item)]) {
                Some(_) => format!(
                    "lists {item} in tools, but .kimi-code/mcp.json has no server it matches"
                ),
                None => format!("lists {item} in tools, which no right covers"),
            };
            rows.push(
                Unsupported::new(label, message)
                    .with_fix("remove it from tools, then rerun escadre import"),
            );
        }
    }
    for item in disallowed.iter().filter(|item| !builtin(item)) {
        if looks_secret(item) {
            push_once(rows, secret_rule(label));
            continue;
        }
        if unread(item) {
            continue;
        }
        match denied(item, names) {
            Denied::Right(right) => push_unique(&mut rights.deny, right),
            // DECISIONS 103: dropping the deny would widen, since another mcp.json may define
            // the server, and escadre.yaml can't deny a tool it doesn't define.
            Denied::Undefined => rows.push(
                Unsupported::new(
                    label,
                    format!("removes {item}, but .kimi-code/mcp.json has no server it matches"),
                )
                .with_fix(LEAVE_OUT),
            ),
            Denied::Inexpressible => rows.push(
                Unsupported::new(
                    label,
                    format!("removes {item}, which Escadre can't express"),
                )
                .with_fix(LEAVE_OUT),
            ),
        }
    }
    rights
}

/// The rows for the agent file's other keys, its subagents and the lists Escadre always writes.
fn front_matter_rows(file: &AgentFile, label: &str) -> Vec<Unsupported> {
    let mut rows = Vec::new();
    let mut other: Vec<&str> = Vec::new();
    for (key, _) in file.keys.iter().flatten() {
        if !KEYS.contains(&key.as_str()) && !other.contains(&key.as_str()) {
            other.push(key);
        }
    }
    if !other.is_empty() {
        rows.push(unmanaged(label, &other));
    }
    // Which of two values Kimi reads isn't verified, so neither can be dropped (m6).
    let keys: Vec<&str> = file
        .keys
        .iter()
        .flatten()
        .map(|(k, _)| k.as_str())
        .collect();
    for (i, key) in keys.iter().enumerate() {
        if keys[..i].iter().filter(|k| *k == key).count() == 1 {
            let message = match quoted(key) {
                Some(key) => format!("has {key} twice"),
                None => format!("has a key twice {NOT_SHOWN}"),
            };
            push_once(
                &mut rows,
                Unsupported::new(label, message).with_fix(LEAVE_OUT),
            );
        }
    }
    let subagents = "set subagents: [], then rerun escadre import";
    match file.get("subagents").and_then(Value::items) {
        None => rows.push(
            Unsupported::new(
                label,
                "has no subagents list, and Escadre always writes subagents: []",
            )
            .with_fix(subagents),
        ),
        Some(names) if !names.is_empty() => {
            let (shown, hidden) = quotable(&names);
            let named = match shown.is_empty() {
                true => String::new(),
                false => format!(" ({shown})"),
            };
            rows.push(
                Unsupported::new(
                    label,
                    format!(
                        "lets the agent spawn subagents{named}, and Escadre writes none{hidden}"
                    ),
                )
                .with_fix(subagents),
            );
        }
        Some(_) => {}
    }
    if file.get("disallowedTools").and_then(Value::items).is_none() {
        rows.push(
            Unsupported::new(
                label,
                "has no disallowedTools list, and Escadre always writes one",
            )
            .with_fix("add disallowedTools: [], then rerun escadre import"),
        );
    }
    rows
}

/// The right whose allow pattern is `item`, for a server of `mcp.json`: `<server>.*`, or
/// `<server>.<tool>` with the tool's name as the pattern holds it, since Escadre writes allow
/// patterns verbatim (DECISIONS 113).
fn allowed(item: &str, servers: &[String]) -> Option<String> {
    let (server, tool) = item.strip_prefix("mcp__")?.split_once("__")?;
    let fits = tool == "*" || is_mcp_tool_name(tool);
    (fits && servers.iter().any(|s| s == server) && allow_pattern(server, tool) == item)
        .then(|| format!("{server}.{tool}"))
}

/// The server part of an MCP pattern `mcp__<server>__…`, or nothing.
fn server_of(item: &str) -> String {
    item.strip_prefix("mcp__")
        .and_then(|rest| rest.split_once("__"))
        .map_or(String::new(), |(server, _)| server.to_string())
}

/// What a deny pattern reads back as.
enum Denied {
    /// The right that renders it.
    Right(String),
    /// A pattern Escadre writes, for a server `mcp.json` doesn't define.
    Undefined,
    /// A pattern Escadre never writes.
    Inexpressible,
}

/// The right whose deny pattern is `item`: each part runs of letters and digits joined by single
/// `*`s, or a tool part of `*` alone, for the server of `mcp.json` whose part it is. The tool's
/// `*` reads as `_`, which renders the same pattern.
fn denied(item: &str, servers: &[String]) -> Denied {
    let Some((server, tool)) = item.strip_prefix("mcp__").and_then(|p| p.split_once("__")) else {
        return Denied::Inexpressible;
    };
    let name = match tool {
        "*" => "*".to_string(),
        tool if runs(tool) => tool.replace('*', "_"),
        _ => return Denied::Inexpressible,
    };
    if !runs(server) {
        return Denied::Inexpressible;
    }
    let all = format!("mcp__{server}__*");
    match servers.iter().find(|s| deny_pattern(s, "*") == all) {
        Some(found) => Denied::Right(format!("{found}.{name}")),
        None => Denied::Undefined,
    }
}

/// Runs of ASCII letters and digits joined by single `*`s: a part of a deny pattern Escadre
/// writes for a name that starts and ends with a letter or digit.
fn runs(part: &str) -> bool {
    part.split('*')
        .all(|run| !run.is_empty() && run.chars().all(|c| c.is_ascii_alphanumeric()))
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// The rows for a server Escadre can't write as it is.
fn problem_rows(server: &str, problem: &Problem) -> Vec<Unsupported> {
    let row = |message: String, fix: &str| vec![Unsupported::new(MCP_JSON, message).with_fix(fix)];
    let beyond = match problem {
        Problem::NotObject => {
            return row(
                format!("server {server} isn't an object, so Escadre can't read it"),
                REMOVE_IT,
            );
        }
        Problem::Neither => {
            return row(
                format!("server {server} sets neither command nor url, so Escadre can't read it"),
                LEAVE_OUT,
            );
        }
        Problem::Both => {
            return row(
                format!("server {server} sets both command and url"),
                "keep the one the server uses, then rerun escadre import",
            );
        }
        Problem::Beyond(beyond) => beyond,
    };
    beyond_rows(server, beyond)
}

fn beyond_rows(server: &str, beyond: &Beyond) -> Vec<Unsupported> {
    if let Some(transport) = &beyond.transport {
        let message = match quoted(transport) {
            Some(transport) => format!(
                "server {server} uses transport {}, which Escadre doesn't write",
                Json::from(transport)
            ),
            None => format!("server {server} uses a transport Escadre doesn't write {NOT_SHOWN}"),
        };
        return vec![Unsupported::new(MCP_JSON, message)];
    }
    let mut rows: Vec<Unsupported> = beyond
        .filters
        .iter()
        .map(|key| {
            Unsupported::new(
                MCP_JSON,
                format!("server {server} sets {key}, which Escadre can't write"),
            )
            .with_fix(LEAVE_OUT)
        })
        .collect();
    if !beyond.other.is_empty() {
        let fix = match beyond.restricts {
            true => LEAVE_OUT,
            false => "remove them, then rerun escadre import",
        };
        rows.push(
            Unsupported::new(
                MCP_JSON,
                format!(
                    "server {server} uses settings Escadre doesn't manage{}",
                    listed(&beyond.other)
                ),
            )
            .with_fix(fix),
        );
    }
    rows
}

/// A row for each server of `tools` that `rights` don't let `render` write, so `mcp.json` would
/// lose it.
fn left_out(tools: &[ToolSpec], rights: &ImportedRights) -> Vec<Unsupported> {
    let parse = |list: &[String]| list.iter().filter_map(|r| right_of(r)).collect();
    let rights = Rights {
        allow: parse(&rights.allow),
        ask: Vec::new(),
        deny: parse(&rights.deny),
    };
    tools
        .iter()
        .filter(|tool| !written(&rights, tool.name()))
        .map(|tool| {
            Unsupported::new(
                MCP_JSON,
                format!(
                    "server {} has no tool the agent file allows, so Escadre wouldn't write it",
                    tool.name()
                ),
            )
            .with_fix(REMOVE_IT)
        })
        .collect()
}

/// A right as `escadre.yaml` writes it.
fn right_of(text: &str) -> Option<Right> {
    if let Some(builtin) = BuiltinRight::from_name(text) {
        return Some(Right::Builtin(builtin));
    }
    let (tool, name) = text.split_once('.')?;
    Some(Right::Mcp {
        tool: tool.into(),
        name: name.into(),
    })
}

/// A value `take` moves to a variable once it knows the server has no row (m9).
struct Pending {
    slot: SecretSlot,
    value: String,
    from: String,
    /// What the field holds around the variable: `Bearer ` or nothing.
    prefix: &'static str,
}

/// Adds `tool` to the agent with its secret `env` and header values moved to variables, their
/// values in `vars` (M7 §7.4, DECISIONS 87 (b), 115, R23, R24: hermes's rules, since kimi writes
/// the values itself too). A server with a row of its own isn't added, and none of its values
/// is kept.
fn take(a: &mut ImportedAgent, tool: ToolSpec, shown: &str, rows: &mut Vec<Unsupported>) {
    let before = rows.len();
    let name = tool.name().to_string();
    let holder = format!("server {name}");
    let from = |what: &str, key: &str| format!("{shown} (mcpServers.{name}.{what}.{key})");
    // Kimi expands no `${VAR}` (kimi-verified §7), so a reference is text Escadre would replace.
    let reads = |value: &str| {
        let what = plain_reference(value).unwrap_or("a variable");
        Unsupported::new(
            MCP_JSON,
            format!("{holder} reads {what} as text, since kimi doesn't expand it"),
        )
        .with_fix(
            "write the value itself there, then rerun escadre import, which moves it to a variable",
        )
    };
    // Each entry of `env` or `headers`: kept as it is, or a variable to take.
    let mut kept: Vec<(String, Result<String, Pending>)> = Vec::new();
    let mut literals = Vec::new();
    let (field, kind, entries, place) = match &tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            for value in std::iter::once(command).chain(args) {
                if value.contains("${") {
                    push_once(rows, reads(value));
                }
            }
            rows.extend(command_secret(MCP_JSON, &holder, command));
            rows.extend(args_secret(MCP_JSON, &holder, command, args));
            ("env", "env", env, "an env key")
        }
        ToolSpec::Http { url, headers, .. } => {
            if url.contains("${") {
                rows.push(reads(url));
            }
            // A credential in the url would end up in escadre.yaml.
            rows.extend(credential_in_url(
                MCP_JSON,
                &holder,
                url,
                "move it to a header, then rerun escadre import",
            ));
            ("headers", "header", headers, "a header name")
        }
    };
    for (key, value) in entries {
        if looks_secret(key) {
            push_once(rows, hidden_key(MCP_JSON, &holder, place));
            continue;
        }
        if value.contains("${") {
            rows.push(reads(value));
            continue;
        }
        if value.is_empty() {
            kept.push((key.clone(), Ok(String::new())));
            continue;
        }
        // Bearer only under `Authorization`, as hermes reads it.
        let token = value.strip_prefix("Bearer ").filter(|t| {
            field == "headers" && !t.is_empty() && key.eq_ignore_ascii_case("authorization")
        });
        // DECISIONS 115: it can't be a variable, and never stays as text.
        if unusable_secret(token.unwrap_or(value)) {
            rows.push(unusable_secret_row(MCP_JSON, &holder, kind, key));
            continue;
        }
        if !is_secret_name(key) && !follows_value_rules(value) {
            literals.push(literal_value(&format!("tools.{name}.{field}.{key}")));
            kept.push((key.clone(), Ok(value.clone())));
            continue;
        }
        let pending = match (field, token) {
            ("env", _) => Pending {
                slot: SecretSlot::Env {
                    tool: name.clone(),
                    key: key.clone(),
                },
                value: value.clone(),
                from: from("env", key),
                prefix: "",
            },
            (_, Some(token)) => Pending {
                slot: SecretSlot::Bearer { tool: name.clone() },
                value: token.to_string(),
                from: from("headers", key),
                prefix: "Bearer ",
            },
            (_, None) => Pending {
                slot: SecretSlot::Header {
                    tool: name.clone(),
                    header: key.clone(),
                },
                value: value.clone(),
                from: from("headers", key),
                prefix: "",
            },
        };
        kept.push((key.clone(), Err(pending)));
    }
    if rows.len() > before {
        return;
    }
    let mut written = Vec::new();
    for (key, entry) in kept {
        let value = match entry {
            Ok(value) => value,
            Err(p) => format!(
                "{}${{{}}}",
                p.prefix,
                take_value(a, &p.slot, &p.value, p.from)
            ),
        };
        written.push((key, value));
    }
    a.warnings.extend(literals);
    match tool {
        ToolSpec::Stdio { command, args, .. } => {
            a.warnings.extend(command_warnings(&name, &command, &args));
            a.tools.push(ToolSpec::Stdio {
                name,
                command,
                args,
                env: written.into_iter().collect(),
            });
        }
        ToolSpec::Http { url, .. } => {
            a.warnings.extend(literal_url(&name, &url));
            a.tools.push(ToolSpec::Http {
                name,
                url,
                headers: written.into_iter().collect(),
            });
        }
    }
}
