//! What `import` finds for `opencode` (M8 spec §6.9, M7 spec §7.2 to §7.4): each `--path`
//! directory holding `opencode.json` or `AGENTS.md`, turned back into its agent through the
//! inverse of §6.3 to §6.5, and every reason it can't be imported as it is. OpenCode keeps no
//! list of its workspaces, so nothing else is a candidate. Read only. Text from a file is quoted
//! only once it doesn't look like a secret (DECISIONS 80), and what does is never turned into a
//! name, a tool, a right or a fix (DECISIONS 82, 94, 95); a file that can't be read blocks its
//! own workspace only (DECISIONS 73 R17).

use escadre_provider::kit::diagnostics::{
    LEAVE_OUT, export_fix, invalid_json, literal_secret, missing_role, unmanaged,
};
use escadre_provider::kit::grammar::{is_name, is_variable_name};
use escadre_provider::kit::import::{
    NOT_SHOWN, SecretSlot, agent_name, args_secret, bad_server_name, command_secret,
    command_warnings, credential_in_url, instruction_body, is_literal, is_secret_name, listed,
    literal_url, literal_value, looks_secret, push_once, read_or_row, secret_beside_references,
    secret_rule, variable_candidates,
};
use escadre_provider::kit::json_keys::Syntax;
use escadre_provider::kit::paths::{join, tilde};
use escadre_provider::kit::rights::Level;
use escadre_provider::kit::walk::skills;
use escadre_provider::{
    Diagnostic, ImportedAgent, ImportedRights, ListContext, ToolSpec, Unsupported,
};
use serde_json::{Map, Value};

use crate::config::description;
use crate::inspect::RIGHTS_KEYS;
use crate::rights::{self, Key, READ_KEYS};
use crate::{json, model};

const LABEL: &str = "opencode.json";
const REMOVE_THEM: &str = "remove them, then rerun escadre import";
const REMOVE_IT: &str = "remove it, then rerun escadre import";
const STRICTER: &str = "give them the stricter level, then rerun escadre import";
/// What an agent entry holds when Escadre writes it.
const ENTRY_KEYS: [&str; 3] = ["description", "mode", "model"];

/// Only `--path` directories, each once; relative ones are skipped, as are those holding neither
/// file. Never fails: what can't be read is a row on its workspace.
pub fn list(ctx: &ListContext) -> Vec<ImportedAgent> {
    let fs = ctx.host.fs;
    let mut seen: Vec<&str> = Vec::new();
    let mut agents = Vec::new();
    for path in &ctx.paths {
        let w = path.trim_end_matches('/');
        if !w.starts_with('/') || seen.contains(&w) {
            continue;
        }
        seen.push(w);
        // An error means it may be there: the reads below say what they couldn't read.
        let has = |file: &str| fs.exists(&join(w, file)).unwrap_or(true);
        if has(LABEL) || has("AGENTS.md") {
            agents.push(agent(ctx, w));
        }
    }
    agents
}

fn agent(ctx: &ListContext, w: &str) -> ImportedAgent {
    let fs = ctx.host.fs;
    let mut a = ImportedAgent {
        name: agent_name(w.rsplit('/').next().unwrap_or(w)),
        identity: w.to_string(),
        native: tilde(w, &ctx.host.home),
        workspace: Some(w.to_string()),
        ..ImportedAgent::default()
    };
    let mut rows = Vec::new();
    match read_or_row(fs, w, "AGENTS.md", &mut a.files, &mut rows) {
        Some(Some(text)) => a.role = instruction_body(&text).to_string(),
        Some(None) => rows.push(missing_role("AGENTS.md")),
        None => {}
    }
    match read_or_row(fs, w, LABEL, &mut a.files, &mut rows) {
        // A workspace without opencode.json has no default agent.
        Some(None) => rows.push(no_default_agent()),
        Some(Some(text)) => match json::parse(&text, Syntax::Json5) {
            Err((line, column)) => rows.push(invalid_json(LABEL, line, column)),
            Ok(doc) => settings(&doc, &mut a, &mut rows),
        },
        None => {}
    }
    let found = skills(fs, &join(w, ".opencode/skills"), ".opencode/skills");
    a.skills = found.skills;
    a.files.extend(found.ids);
    rows.extend(found.problems);
    a.unsupported = rows;
    a
}

fn row(message: impl Into<String>, fix: &str) -> Unsupported {
    Unsupported::new(LABEL, message).with_fix(fix)
}

fn no_default_agent() -> Unsupported {
    row(
        "has no default_agent, and Escadre writes one named after the agent",
        "add an agent entry with \"mode\": \"primary\" and set default_agent to its name",
    )
}

/// `opencode.json`: the agent's name and model, its rights and tools, and the rows of §6.9's
/// table it gives, in the table's order.
fn settings(doc: &Map<String, Value>, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) {
    let entries = doc.get("agent").and_then(Value::as_object);
    let named = doc
        .get("default_agent")
        .and_then(Value::as_str)
        .filter(|name| is_name(name) && entries.is_some_and(|e| e.contains_key(*name)));
    // A name that looks like a secret is never the agent's, nor shown (DECISIONS 95).
    let default = named.filter(|name| !looks_secret(name));
    match (named, default) {
        // Render writes that name back, so it is the agent's.
        (_, Some(name)) => {
            a.name = name.to_string();
            a.name_is_native = true;
        }
        (Some(_), None) => rows.push(row(
            format!("has a default_agent Escadre can't use as an agent name {NOT_SHOWN}"),
            "rename it and its agent entry with lowercase letters, digits and dashes, then rerun escadre import",
        )),
        (None, None) => rows.push(no_default_agent()),
    }
    rows.extend(other_keys(doc, default));
    let permission = doc.get("permission");
    // Escadre writes `task` and the longer description for an agent with rules.
    let has_rules = match permission {
        Some(Value::Object(rules)) => rules
            .iter()
            .any(|(key, value)| key != "task" && restricts(value)),
        other => other.is_some_and(restricts),
    };
    if let (Some(name), Some(entries)) = (default, entries) {
        let entry = &entries[name];
        let description = description(has_rules);
        let fits = entry.as_object().is_some_and(|e| {
            e.get("description").and_then(Value::as_str) == Some(description.as_str())
                && e.get("mode").and_then(Value::as_str) == Some("primary")
                && e.get("model").is_none_or(Value::is_string)
        });
        if !fits {
            rows.push(row(
                format!("describes agent {name} differently from what Escadre writes"),
                "set its description and mode to what escadre plan shows",
            ));
        }
        a.model = entry.get("model").and_then(Value::as_str).map(String::from);
    }
    let servers = doc.get("mcp").and_then(Value::as_object);
    let defined: Vec<&str> = servers
        .into_iter()
        .flat_map(Map::keys)
        .map(String::as_str)
        .collect();
    let mut server_rows = Vec::new();
    for (name, entry) in servers.into_iter().flatten() {
        if let Some(found) = bad_server_name(LABEL, name, |n| Value::from(n).to_string()) {
            server_rows.push(found);
            continue;
        }
        a.tools
            .extend(tool(name, entry, &mut server_rows, &mut a.warnings));
    }
    let empty = Map::new();
    let rules = permission.and_then(Value::as_object).unwrap_or(&empty);
    a.rights = mapped(rules, has_rules, &a.tools, &defined, rows);
    rows.extend(server_rows);
}

/// Whether `value` holds an `ask` or a `deny` anywhere: a rule that restricts the agent.
fn restricts(value: &Value) -> bool {
    match value {
        Value::String(level) => level == "ask" || level == "deny",
        Value::Array(items) => items.iter().any(restricts),
        Value::Object(map) => map.values().any(restricts),
        _ => false,
    }
}

/// The "other keys" row: every key outside §6.3's, in file order, the agent's own as
/// `agent.<name>.<key>` and other agents as `agent.<name>`, each left out when it looks like a
/// secret (the kit's `unmanaged`). Removing a key that sets permission rules would let an agent
/// do more, so then the fix is to leave the agent out.
fn other_keys(doc: &Map<String, Value>, default: Option<&str>) -> Option<Unsupported> {
    let mut others: Vec<String> = Vec::new();
    let mut restricting = false;
    for (key, value) in doc {
        match (key.as_str(), value) {
            ("$schema" | "default_agent", _) => {}
            ("agent", Value::Object(entries)) => {
                // Without a default agent, no entry is the agent's: its own row says so.
                let Some(own) = default else { continue };
                for (name, entry) in entries {
                    if name != own {
                        others.push(format!("agent.{name}"));
                        restricting |= entry
                            .as_object()
                            .is_some_and(|e| RIGHTS_KEYS.iter().any(|k| e.contains_key(*k)));
                        continue;
                    }
                    for inner in entry.as_object().into_iter().flat_map(Map::keys) {
                        if !ENTRY_KEYS.contains(&inner.as_str()) {
                            others.push(format!("agent.{name}.{inner}"));
                            restricting |= RIGHTS_KEYS.contains(&inner.as_str());
                        }
                    }
                }
            }
            ("agent", _) => {}
            ("permission" | "mcp", Value::Object(_)) => {}
            _ => {
                others.push(key.clone());
                restricting |= RIGHTS_KEYS.contains(&key.as_str());
            }
        }
    }
    if others.is_empty() {
        return None;
    }
    let found = unmanaged(LABEL, &others);
    Some(match restricting {
        true => found.with_fix(LEAVE_OUT),
        false => found,
    })
}

fn level(value: &Value) -> Option<Level> {
    match value.as_str()? {
        "allow" => Some(Level::Allow),
        "ask" => Some(Level::Ask),
        "deny" => Some(Level::Deny),
        _ => None,
    }
}

/// `value` as a message shows it: JSON with a space after each `:` and `,`.
fn shown(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let members: Vec<String> = map
                .iter()
                .map(|(key, value)| format!("{}: {}", Value::from(key.as_str()), shown(value)))
                .collect();
            format!("{{{}}}", members.join(", "))
        }
        Value::Array(items) => {
            let items: Vec<String> = items.iter().map(shown).collect();
            format!("[{}]", items.join(", "))
        }
        other => other.to_string(),
    }
}

/// Every key and string inside `value`.
fn texts(value: &Value) -> Vec<&str> {
    match value {
        Value::String(text) => vec![text],
        Value::Array(items) => items.iter().flat_map(texts).collect(),
        Value::Object(map) => map
            .iter()
            .flat_map(|(key, value)| std::iter::once(key.as_str()).chain(texts(value)))
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether the rule `key: value` may hold a secret (DECISIONS 80, 82): its key, any text inside
/// its value, or the two as the row would show them.
fn secret_rule_text(key: &str, value: &Value) -> bool {
    looks_secret(key)
        || texts(value).into_iter().any(looks_secret)
        || looks_secret(&format!("{key} {}", shown(value)))
}

/// `a`, `a and b`, `a, b and c`.
fn and_list(items: &[&str]) -> String {
    match items.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    }
}

/// The stricter of two levels Escadre writes.
fn stricter(a: Option<Level>, b: Option<Level>) -> Option<Level> {
    match (a, b) {
        (Some(a), Some(b)) => Some(if b > a { b } else { a }),
        (one, other) => one.or(other),
    }
}

fn push(rights: &mut ImportedRights, level: Level, right: String) {
    match level {
        Level::Allow => rights.allow.push(right),
        Level::Ask => rights.ask.push(right),
        Level::Deny => rights.deny.push(right),
        Level::Unlisted => {}
    }
}

fn written_differently(message: impl Into<String>) -> Unsupported {
    row(message, STRICTER)
}

/// `<keys> explicitly`: Escadre never writes an `allow` but a server's tool after a stricter
/// `<tool>_*`. Every key here is a built-in or passed the secret check and M1's grammar.
fn allowed_explicitly(keys: &[&str], right: &str) -> Unsupported {
    written_differently(format!(
        "allows {} explicitly, and Escadre writes nothing for an allowed {right}",
        and_list(keys)
    ))
}

/// One rule of `permission` that render writes for a server: its key, tool, name and level.
type ServerRule<'a> = (&'a str, &'a str, &'a str, Level);

/// The rights `permission` holds (§6.9's mapping, built-ins in the order `shell`, `files.read`,
/// `files.write`, `web.fetch`, `web.search`, then each server's), and the pattern and "written
/// differently" rows. A level that renders like "not listed" isn't listed: `files.read`
/// allowed, `<tool>_*` asked, `websearch` denied without `webfetch`. A rule that looks like it
/// holds a secret is one row and never a right (DECISIONS 82); a rule for a server `mcp` doesn't
/// define is a row too, since import couldn't give its tool back (DECISIONS 103).
fn mapped(
    rules: &Map<String, Value>,
    has_rules: bool,
    tools: &[ToolSpec],
    defined: &[&str],
    rows: &mut Vec<Unsupported>,
) -> ImportedRights {
    let mut builtins: Vec<(&str, Level)> = Vec::new();
    let mut servers: Vec<ServerRule> = Vec::new();
    for (key, value) in rules {
        if secret_rule_text(key, value) {
            push_once(rows, secret_rule(LABEL));
            continue;
        }
        match (level(value), rights::key(key)) {
            (Some(at), Key::Builtin) => builtins.push((key, at)),
            (Some(at), Key::Server { tool, .. }) if !defined.contains(&tool) => {
                let (verb, fix) = match at {
                    Level::Allow => ("allows", REMOVE_IT),
                    Level::Ask => ("asks before", LEAVE_OUT),
                    _ => ("denies", LEAVE_OUT),
                };
                rows.push(row(
                    format!("{verb} {key}, but mcp defines no server {tool}"),
                    fix,
                ));
            }
            (Some(at), Key::Server { tool, name }) => servers.push((key, tool, name, at)),
            _ => {
                let fix = match restricts(value) {
                    true => LEAVE_OUT,
                    false => REMOVE_IT,
                };
                rows.push(row(
                    format!("has a rule Escadre can't express: {key} {}", shown(value)),
                    fix,
                ));
            }
        }
    }
    let at = |key: &str| builtins.iter().find(|(k, _)| *k == key).map(|(_, l)| *l);
    let mut rights = ImportedRights::default();
    // One key each: absent is allowed, since Escadre writes the unlisted level.
    let single =
        |key: &str, right: &str, rights: &mut ImportedRights, rows: &mut Vec<_>| match at(key) {
            None => push(rights, Level::Allow, right.into()),
            Some(Level::Allow) => rows.push(allowed_explicitly(&[key], right)),
            Some(listed) => push(rights, listed, right.into()),
        };
    single("bash", "shell", &mut rights, rows);
    let read: Vec<(&str, Level)> = READ_KEYS
        .iter()
        .filter_map(|key| Some((*key, at(key)?)))
        .collect();
    let all_at = |wanted: Level| read.iter().all(|(_, l)| *l == wanted);
    if let Some(&(_, first)) = read.first() {
        if read.len() == READ_KEYS.len() && first != Level::Allow && all_at(first) {
            push(&mut rights, first, "files.read".into());
        } else if all_at(Level::Allow) {
            let keys: Vec<&str> = read.iter().map(|(k, _)| *k).collect();
            rows.push(allowed_explicitly(&keys, "files.read"));
        } else {
            rows.push(written_differently(
                "sets read, glob, grep, list and lsp to different levels, and Escadre writes one level for files.read",
            ));
        }
    }
    single("edit", "files.write", &mut rights, rows);
    single("webfetch", "web.fetch", &mut rights, rows);
    match at("websearch") {
        Some(Level::Deny) if !rules.contains_key("webfetch") => {}
        _ => single("websearch", "web.search", &mut rights, rows),
    }
    // `codesearch` follows the stricter of what `files.read` and `web.search` write.
    let written = |level: Option<Level>| level.filter(|l| *l != Level::Allow);
    let read_level = read
        .iter()
        .fold(None, |top, (_, l)| stricter(top, written(Some(*l))));
    let codesearch = stricter(read_level, written(at("websearch")));
    match (codesearch, at("codesearch")) {
        (Some(expected), found) if found != Some(expected) => rows.push(written_differently(
            format!(
                "has no codesearch {}, and Escadre writes the stricter of files.read's and web.search's levels there",
                expected.list().unwrap_or_default()
            ),
        )),
        (None, Some(found)) => rows.push(written_differently(format!(
            "sets codesearch to {}, and Escadre writes nothing there while files.read and web.search are allowed",
            found.list().unwrap_or_default()
        ))),
        _ => {}
    }
    match (has_rules, at("task")) {
        (true, found) if found != Some(Level::Deny) => rows.push(written_differently(
            "has no task deny, and Escadre writes one for an agent with rules",
        )),
        (false, Some(found)) => rows.push(written_differently(format!(
            "sets task to {}, and Escadre writes it only for an agent with rules",
            found.list().unwrap_or_default()
        ))),
        _ => {}
    }
    server_rights(&servers, tools, &mut rights, rows);
    rights
}

/// Each server's rights: its `<tool>.*` (allowed when `mcp` gives its tool and `permission` has
/// no `<tool>_*`), then its own tools in `permission` order. Servers in `mcp` order.
fn server_rights(
    servers: &[ServerRule],
    tools: &[ToolSpec],
    rights: &mut ImportedRights,
    rows: &mut Vec<Unsupported>,
) {
    let mut order: Vec<&str> = tools.iter().map(ToolSpec::name).collect();
    for (_, tool, _, _) in servers {
        if !order.contains(tool) {
            order.push(tool);
        }
    }
    for tool in order {
        let own: Vec<(&str, &str, Level)> = servers
            .iter()
            .filter(|(_, t, _, _)| *t == tool)
            .map(|(key, _, name, at)| (*key, *name, *at))
            .collect();
        let wildcard = own.iter().find(|(_, n, _)| *n == "*").map(|(_, _, at)| *at);
        let kept = tools.iter().any(|t| t.name() == tool);
        match wildcard {
            None if kept => push(rights, Level::Allow, format!("{tool}.*")),
            Some(Level::Allow) => rows.push(allowed_explicitly(
                &[&format!("{tool}_*")],
                &format!("{tool}.*"),
            )),
            Some(Level::Deny) => push(rights, Level::Deny, format!("{tool}.*")),
            _ => {}
        }
        for (key, name, at) in own.into_iter().filter(|(_, n, _)| *n != "*") {
            let right = format!("{tool}.{name}");
            match at {
                Level::Allow if !matches!(wildcard, Some(Level::Ask | Level::Deny)) => {
                    rows.push(allowed_explicitly(&[key], &right))
                }
                _ => push(rights, at, right),
            }
        }
    }
}

/// The variable name §7.4 proposes first for `slot`, which never involves the agent's name.
fn variable(slot: SecretSlot) -> String {
    variable_candidates("", &slot)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// The tool an `mcp` entry, `t`, defines (§6.5's shapes, `{env:NAME}` read back as `${NAME}`),
/// or `None` when it gives a row: settings Escadre doesn't manage, a `{file:…}`, a substitution
/// or `${` Escadre can't express, a literal secret. Other literal values and an absolute command
/// are warnings (M7 §7.4).
fn tool(
    t: &str,
    entry: &Value,
    rows: &mut Vec<Unsupported>,
    warnings: &mut Vec<Diagnostic>,
) -> Option<ToolSpec> {
    let holder = format!("server {t}");
    if !entry.is_object() {
        rows.push(row(
            format!("{holder} isn't an object, so Escadre can't read it"),
            REMOVE_IT,
        ));
        return None;
    }
    let beyond = beyond(entry);
    if !beyond.is_empty() {
        let fix = match entry.get("enabled") {
            Some(Value::Bool(false)) => LEAVE_OUT,
            _ => REMOVE_THEM,
        };
        rows.push(row(
            format!(
                "{holder} uses settings Escadre doesn't manage{}",
                listed(&beyond)
            ),
            fix,
        ));
        return None;
    }
    let before = rows.len();
    let text = |key: &str| entry.get(key).and_then(Value::as_str).unwrap_or_default();
    let local = text("type") == "local";
    let parts: Vec<&str> = entry
        .get("command")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let pairs: Vec<(&str, &str)> = entry
        .get(if local { "environment" } else { "headers" })
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .map(|(k, v)| (k.as_str(), v.as_str().unwrap_or_default()))
        .collect();
    let strings: Vec<&str> = parts
        .iter()
        .copied()
        .chain((!local).then(|| text("url")))
        .chain(pairs.iter().flat_map(|(key, value)| [*key, *value]))
        .collect();
    for found in strings.iter().filter_map(|s| unexpressed(&holder, s)) {
        push_once(rows, found);
    }
    if rows.len() > before {
        return None;
    }
    // Every value as `escadre.yaml` would write it, which the kit's checks read.
    let pairs: Vec<(&str, String)> = pairs
        .into_iter()
        .map(|(key, value)| (key, variables(value)))
        .collect();
    let tool = if local {
        let command = variables(parts.first().copied().unwrap_or_default());
        let args: Vec<String> = parts.iter().skip(1).map(|part| variables(part)).collect();
        // R9: a secret in the args is refused, naming only what `secret_flag` names.
        rows.extend(command_secret(LABEL, &holder, &command));
        rows.extend(args_secret(LABEL, &holder, &command, &args));
        for (key, value) in &pairs {
            env_value(t, &holder, key, value, rows, warnings);
        }
        warnings.extend(command_warnings(t, &command, &args));
        ToolSpec::Stdio {
            name: t.to_string(),
            command,
            args,
            env: pairs
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        }
    } else {
        let url = variables(text("url"));
        let bearer = variable(SecretSlot::Bearer { tool: t.into() });
        let fix =
            format!("move it to a header that reads {{env:{bearer}}}, then rerun escadre import");
        match credential_in_url(LABEL, &holder, &url, &fix) {
            Some(found) => rows.push(found),
            None => warnings.extend(literal_url(t, &url)),
        }
        for (header, value) in &pairs {
            header_value(t, &holder, header, value, rows);
        }
        ToolSpec::Http {
            name: t.to_string(),
            url,
            headers: pairs
                .into_iter()
                .map(|(key, value)| (key.to_string(), value))
                .collect(),
        }
    };
    (rows.len() == before).then_some(tool)
}

/// The rows and warnings of one `environment` value of server `t`, in Escadre's `${NAME}`
/// syntax: a key that looks like a secret alone (never quoted, never in `escadre.yaml`,
/// DECISIONS 94); otherwise a literal secret (a secret key's literal value, or one beside or
/// inside a reference, DECISIONS 85), or text that stays text (`import/literal-value`).
fn env_value(
    t: &str,
    holder: &str,
    key: &str,
    value: &str,
    rows: &mut Vec<Unsupported>,
    warnings: &mut Vec<Diagnostic>,
) {
    let field = format!("environment {key}");
    if looks_secret(key) {
        let fix = "rename that env key, then rerun escadre import";
        push_once(rows, literal_secret(LABEL, holder, &field).with_fix(fix));
    } else if secret_beside_references(value) || (is_secret_name(key) && is_literal(value)) {
        let var = variable(SecretSlot::Env {
            tool: t.into(),
            key: key.into(),
        });
        rows.push(
            literal_secret(LABEL, holder, &field)
                .with_fix(export_fix(&format!("{{env:{var}}}"), "opencode")),
        );
    } else if is_literal(value) {
        warnings.push(literal_value(&format!("tools.{t}.env.{key}")));
    }
}

/// The row of one header of server `t`, in Escadre's `${NAME}` syntax: a name that looks like a
/// secret alone, else any literal value, since every literal header value is a secret (M7 spec
/// §7.4). Only an `Authorization` value starting `Bearer ` keeps `Bearer ` in its fix.
fn header_value(t: &str, holder: &str, header: &str, value: &str, rows: &mut Vec<Unsupported>) {
    let field = format!("header {header}");
    if looks_secret(header) {
        let fix = "rename that header, then rerun escadre import";
        push_once(rows, literal_secret(LABEL, holder, &field).with_fix(fix));
    } else if is_literal(value) || secret_beside_references(value) {
        let reference =
            match header.eq_ignore_ascii_case("authorization") && value.starts_with("Bearer ") {
                true => format!(
                    "Bearer {{env:{}}}",
                    variable(SecretSlot::Bearer { tool: t.into() })
                ),
                false => {
                    let slot = SecretSlot::Header {
                        tool: t.into(),
                        header: header.into(),
                    };
                    format!("{{env:{}}}", variable(slot))
                }
            };
        rows.push(
            literal_secret(LABEL, holder, &field).with_fix(export_fix(&reference, "opencode")),
        );
    }
}

/// The settings of an `mcp` entry outside §6.5's shapes: a `type` other than `local` or
/// `remote` (shown with its value), or the keys its type doesn't have or whose value has
/// another shape. Without a `type`, every key. Each is quoted only when it doesn't look like a
/// secret (the kit's `listed`). An entry that isn't an object has none.
fn beyond(entry: &Value) -> Vec<String> {
    let Some(entry) = entry.as_object() else {
        return Vec::new();
    };
    match entry.get("type") {
        Some(kind) if kind != "local" && kind != "remote" => vec![format!("type {kind}")],
        kind => {
            let kind = kind.and_then(Value::as_str).unwrap_or_default();
            entry
                .iter()
                .filter(|(key, value)| !model::fits(kind, key, value))
                .map(|(key, _)| key.clone())
                .collect()
        }
    }
}

/// The row for a string of server `holder` that OpenCode substitutes and Escadre can't express,
/// or that Escadre would read differently: a `{file:…}` (quoted only when it's a closed path
/// that doesn't look like a secret, DECISIONS 104 (c)), an `{env:…}` whose inside isn't a
/// variable name or that isn't closed, and a `${`, which OpenCode leaves as text and Escadre
/// would read as a variable.
fn unexpressed(holder: &str, text: &str) -> Option<Unsupported> {
    let mut rest = text;
    loop {
        let at = |kind: &'static str| rest.find(&format!("{{{kind}:")).map(|start| (start, kind));
        let Some((start, kind)) = [at("file"), at("env")].into_iter().flatten().min() else {
            break;
        };
        let after = &rest[start + kind.len() + 2..];
        let (inner, closed) = match after.find('}') {
            Some(end) => (&after[..end], true),
            None => (after, false),
        };
        let secret = looks_secret(inner);
        // A variable's name reaches `escadre.yaml`, so one that looks like a secret doesn't.
        if kind == "env" && closed && is_variable_name(inner) && !secret {
            rest = &after[inner.len() + 1..];
            continue;
        }
        let hidden = match secret {
            true => format!(" {NOT_SHOWN}"),
            false => String::new(),
        };
        if kind == "env" {
            let fix = match secret {
                true => {
                    "if it holds a secret, read it from {env:NAME} instead; otherwise replace it with the text it stands for, then rerun escadre import"
                }
                false => {
                    "use {env:NAME} with uppercase letters, digits and underscores, then rerun escadre import"
                }
            };
            return Some(row(
                format!("{holder} uses {{env:…}}, which Escadre can't express{hidden}"),
                fix,
            ));
        }
        // A path holding `$`, `{` or `}` may be cut at the wrong brace (DECISIONS 106).
        let path = closed
            && hidden.is_empty()
            && !inner.contains(['$', '{', '}'])
            && ["./", "../", "/", "~/"]
                .iter()
                .any(|p| inner.starts_with(p));
        let shown = match path {
            true => format!("{{file:{inner}}}"),
            false => "{file:…}".to_string(),
        };
        return Some(row(
            format!("{holder} reads {shown}, which Escadre can't express{hidden}"),
            "use {env:NAME} instead",
        ));
    }
    text.contains("${").then(|| {
        row(
            format!("{holder} reads ${{…}} as text, since opencode doesn't expand it"),
            "use {env:NAME} instead, then rerun escadre import",
        )
    })
}

/// `value` with each `{env:NAME}` written as `${NAME}`, the inverse of what render writes.
/// [`unexpressed`] has refused any other `{env:`.
fn variables(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some((before, after)) = rest.split_once("{env:") {
        let Some((name, next)) = after.split_once('}') else {
            break;
        };
        out.push_str(before);
        out.push_str("${");
        out.push_str(name);
        out.push('}');
        rest = next;
    }
    out.push_str(rest);
    out
}
