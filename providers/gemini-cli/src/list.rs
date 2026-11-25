//! What `import` finds for `gemini-cli` (M8 spec §4.9): Gemini CLI keeps no list of its
//! workspaces, so each `--path` directory that holds `GEMINI.md` or `.gemini/settings.json`,
//! turned back into an agent (the inverse of §4.3 to §4.5), and every reason it can't be imported
//! as it is. Read only. Text from a file is quoted only once it doesn't look like a secret
//! (DECISIONS 80), and what does is never turned into a tool, a right or a fix (DECISIONS 82,
//! 94); a file that can't be read blocks its own workspace only (DECISIONS 73 R17).

use escadre_provider::kit::diagnostics::{
    LEAVE_OUT, export_fix, invalid_json, literal_secret, missing, missing_role, unmanaged,
};
use escadre_provider::kit::grammar::{is_mcp_tool_name, is_variable_name};
use escadre_provider::kit::import::{
    NOT_SHOWN, SECRET_RULE_FIX, SecretSlot, agent_name, args_secret, bad_server_name,
    command_secret, command_warnings, credential_in_url, instruction_body, is_literal,
    is_secret_name, listed, literal_url, literal_value, looks_secret, push_once, read_or_row,
    secret_beside_references, variable_candidates,
};
use escadre_provider::kit::paths::{join, tilde};
use escadre_provider::kit::walk::skills;
use escadre_provider::{ImportedAgent, ImportedRights, ListContext, ToolSpec, Unsupported};
use serde_json::Value;

use crate::model::{self, Entry, File, Transport};
use crate::tools::literal_dollar;

const LABEL: &str = ".gemini/settings.json";
const REMOVE: &str = "remove them, then rerun escadre import";
/// The top-level settings that only change how Gemini CLI looks or what it reports, so removing
/// them can't let an agent do more. Every other setting may restrict it.
const HARMLESS: [&str; 5] = ["ui", "ide", "output", "privacy", "telemetry"];
/// Server keys whose removal could let an agent do more: `includeTools` limits the server's
/// tools, `enabled` may turn it off, and an `excludeTools` Escadre can't read may deny some.
const RESTRICTING: [&str; 3] = ["includeTools", "enabled", "excludeTools"];

/// Only `--path` directories, each once; relative ones are skipped, as are those holding neither
/// file. Never fails: what can't be read is a row on its workspace.
pub fn list(ctx: &ListContext) -> Vec<ImportedAgent> {
    let fs = ctx.host.fs;
    let mut seen: Vec<&str> = Vec::new();
    let mut agents = Vec::new();
    for path in &ctx.paths {
        let dir = path.trim_end_matches('/');
        if !dir.starts_with('/') || seen.contains(&dir) {
            continue;
        }
        seen.push(dir);
        // An error means it may be there: the reads below say what they couldn't read.
        let has = |file: &str| fs.exists(&join(dir, file)).unwrap_or(true);
        if !has("GEMINI.md") && !has(LABEL) {
            continue;
        }
        agents.push(agent(ctx, dir));
    }
    agents
}

fn agent(ctx: &ListContext, dir: &str) -> ImportedAgent {
    let fs = ctx.host.fs;
    let base = dir.rsplit('/').next().unwrap_or(dir);
    let mut a = ImportedAgent {
        name: agent_name(base),
        identity: dir.to_string(),
        native: tilde(dir, &ctx.host.home),
        name_is_native: false,
        workspace: Some(dir.to_string()),
        ..ImportedAgent::default()
    };
    let mut rows = Vec::new();
    match read_or_row(fs, dir, "GEMINI.md", &mut a.files, &mut rows) {
        Some(Some(text)) => a.role = instruction_body(&text).to_string(),
        Some(None) => rows.push(missing_role("GEMINI.md")),
        None => {}
    }
    match read_or_row(fs, dir, LABEL, &mut a.files, &mut rows) {
        Some(None) => rows.push(missing(
            LABEL,
            "general.defaultApprovalMode",
            r#"create it with {"general": {"defaultApprovalMode": "default"}}"#,
        )),
        Some(Some(text)) => match model::parse(&text) {
            Err(at) => rows.push(invalid_json(LABEL, at.line, at.column)),
            Ok(file) => settings(&file, &mut a, &mut rows),
        },
        None => {}
    }
    let found = skills(fs, &join(dir, ".agents/skills"), ".agents/skills");
    a.skills = found.skills;
    a.files.extend(found.ids);
    rows.extend(found.problems);
    a.unsupported = rows;
    a
}

/// The model, the rights and the tools of the settings file, and what Escadre can't write.
fn settings(file: &File, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) {
    if !file.other.is_empty() {
        let row = unmanaged(LABEL, &file.other);
        let harmless = file
            .other
            .iter()
            .all(|key| HARMLESS.contains(&key.as_str()));
        rows.push(if harmless {
            row
        } else {
            row.with_fix(LEAVE_OUT)
        });
    }
    // `auto_edit` is only ever written for an allowed files.write; `default` for an asked or an
    // unlisted one, and the listed level wins (M7 spec §7.2).
    let mut rights = ImportedRights::default();
    match &file.mode {
        Some(Value::String(mode)) if mode == "auto_edit" => rights.allow.push("files.write".into()),
        Some(Value::String(mode)) if mode == "default" => rights.ask.push("files.write".into()),
        Some(value) => rows.push(Unsupported::new(LABEL, mode_row(value)).with_fix(LEAVE_OUT)),
        None => rows.push(
            Unsupported::new(
                LABEL,
                "has no general.defaultApprovalMode, and Escadre always writes it",
            )
            .with_fix(r#"set general.defaultApprovalMode to "default""#),
        ),
    }
    a.model = file.model.clone();
    for entry in &file.servers {
        server(entry, a, &mut rights, rows);
    }
    a.rights = rights;
}

/// `sets general.defaultApprovalMode to "plan", which Escadre can't write`, quoting a string
/// only when it doesn't look like a secret (DECISIONS 80).
fn mode_row(value: &Value) -> String {
    const KEY: &str = "general.defaultApprovalMode";
    match value {
        Value::String(mode) if looks_secret(mode) => format!("sets {KEY} {NOT_SHOWN}"),
        Value::String(_) => format!("sets {KEY} to {value}, which Escadre can't write"),
        _ => format!("sets {KEY} to a value, which Escadre can't write"),
    }
}

/// The variable name §7.4 proposes first for `slot`, which never involves the agent's name.
fn variable(slot: SecretSlot) -> String {
    variable_candidates("", &slot)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// One server as a tool, its `excludeTools` as denies, and its rows in field order. A server
/// whose name Escadre can't use is left out (DECISIONS 87, 94).
fn server(
    entry: &Entry,
    a: &mut ImportedAgent,
    rights: &mut ImportedRights,
    rows: &mut Vec<Unsupported>,
) {
    let t = entry.name.as_str();
    if let Some(row) = bad_server_name(LABEL, t, |name| Value::from(name).to_string()) {
        rows.push(row);
        return;
    }
    let holder = format!("server {t}");
    // Which transport Gemini CLI picks from two isn't verified (DECISIONS 99).
    let has = |key: &str| entry.beyond.iter().any(|k| k == key);
    let command = matches!(entry.transport, Some(Transport::Stdio { .. })) || has("command");
    let http_url = matches!(entry.transport, Some(Transport::Http { .. })) || has("httpUrl");
    let both = [
        (command && http_url, "command and httpUrl"),
        (command && has("url"), "command and url"),
        (http_url && has("url"), "httpUrl and url"),
    ];
    if let Some((_, both)) = both.into_iter().find(|(set, _)| *set) {
        rows.push(
            Unsupported::new(LABEL, format!("{holder} sets both {both}"))
                .with_fix("keep the one the server uses, then rerun escadre import"),
        );
        return;
    }
    let Some(transport) = &entry.transport else {
        rows.push(
            Unsupported::new(LABEL, format!("{holder} has no command or httpUrl"))
                .with_fix(LEAVE_OUT),
        );
        return;
    };
    if !entry.beyond.is_empty() {
        let restricts = entry
            .beyond
            .iter()
            .any(|key| RESTRICTING.contains(&key.as_str()));
        rows.push(
            Unsupported::new(
                LABEL,
                format!(
                    "{holder} uses settings Escadre doesn't manage{}",
                    listed(&entry.beyond)
                ),
            )
            .with_fix(if restricts { LEAVE_OUT } else { REMOVE }),
        );
    }
    // Gemini CLI expands variables in env only (§4.5).
    let outside = |field: &str| {
        Unsupported::new(
            LABEL,
            format!("{holder} reads a variable in {field}, which gemini-cli doesn't expand"),
        )
    };
    let tool = match transport {
        Transport::Stdio { command, args, env } => {
            if command.contains("${") {
                rows.push(outside("command"));
            }
            if args.iter().any(|arg| arg.contains("${")) {
                rows.push(outside("args"));
            }
            // R9: a secret in the args is refused, naming only what `secret_flag` names.
            rows.extend(command_secret(LABEL, &holder, command));
            rows.extend(args_secret(LABEL, &holder, command, args));
            for (key, value) in env {
                env_value(t, &holder, key, value, a, rows);
            }
            a.warnings.extend(command_warnings(t, command, args));
            ToolSpec::Stdio {
                name: t.to_string(),
                command: command.clone(),
                args: args.clone(),
                env: env
                    .iter()
                    .filter(|(k, _)| !looks_secret(k))
                    .cloned()
                    .collect(),
            }
        }
        Transport::Http { url, headers } => {
            if url.contains("${") {
                rows.push(outside("httpUrl"));
            } else if let Some(row) = credential_in_url(LABEL, &holder, url, "") {
                // Neither the url nor a header can read a variable on gemini-cli: no fix.
                rows.push(Unsupported { fix: None, ..row });
            } else {
                a.warnings.extend(literal_url(t, url));
            }
            if headers.iter().any(|(_, value)| value.contains("${")) {
                rows.push(outside("headers"));
            }
            for (header, value) in headers {
                let field = format!("header {header}");
                if looks_secret(header) {
                    let fix = "rename that header, then rerun escadre import";
                    push_once(rows, literal_secret(LABEL, &holder, &field).with_fix(fix));
                } else if is_literal(value) {
                    // Every literal header value is a secret (M7 spec §7.4).
                    rows.push(literal_secret(LABEL, &holder, &field));
                }
            }
            ToolSpec::Http {
                name: t.to_string(),
                url: url.clone(),
                headers: headers
                    .iter()
                    .filter(|(h, _)| !looks_secret(h))
                    .cloned()
                    .collect(),
            }
        }
    };
    a.tools.push(tool);
    // DECISIONS 82, 85: a tool name that looks like it holds a secret never becomes a right, and
    // one outside M1's grammar can't: dropping it would let the agent use that tool.
    let secret = Unsupported::new(
        LABEL,
        format!("{holder} lists a tool that looks like it holds a secret, so it isn't shown"),
    )
    .with_fix(SECRET_RULE_FIX);
    for name in &entry.exclude {
        if looks_secret(name) {
            push_once(rows, secret.clone());
        } else if !is_mcp_tool_name(name) {
            rows.push(
                Unsupported::new(
                    LABEL,
                    format!(
                        "{holder} excludes a tool name Escadre can't deny: {}",
                        Value::from(name.as_str())
                    ),
                )
                .with_fix(LEAVE_OUT),
            );
        } else {
            rights.deny.push(format!("{t}.{name}"));
        }
    }
}

/// The rows and warnings of one `env` value of server `t`: a key that looks like a secret alone
/// (never quoted, never in `escadre.yaml`, DECISIONS 94); otherwise a literal secret (a secret
/// key's literal value, or one beside or inside a reference, DECISIONS 85), then a `$` Gemini CLI
/// would expand that isn't a whole `${NAME}` (as `gemini-cli/dollar` finds it), and text that
/// stays text (`import/literal-value`) when neither applies.
fn env_value(
    t: &str,
    holder: &str,
    key: &str,
    value: &str,
    a: &mut ImportedAgent,
    rows: &mut Vec<Unsupported>,
) {
    let field = format!("env {key}");
    if looks_secret(key) {
        let fix = "rename that env key, then rerun escadre import";
        push_once(rows, literal_secret(LABEL, holder, &field).with_fix(fix));
        return;
    }
    // A secret holding a `$` is named as a secret first (DECISIONS 99); a `$NAME` Gemini CLI
    // expands is a reference, not text.
    let secret = secret_beside_references(value)
        || (is_secret_name(key) && is_literal(&as_references(value)));
    if secret {
        let var = variable(SecretSlot::Env {
            tool: t.into(),
            key: key.into(),
        });
        rows.push(
            literal_secret(LABEL, holder, &field)
                .with_fix(export_fix(&format!("${{{var}}}"), "gemini")),
        );
    }
    if let Some((shown, name)) = literal_dollar(value) {
        rows.push(dollar(holder, key, &shown, name));
    } else if !secret && is_literal(value) {
        a.warnings
            .push(literal_value(&format!("tools.{t}.env.{key}")));
    }
}

/// `value` with each `$NAME` Gemini CLI expands written `${NAME}`, so [`is_literal`] reads it as
/// the reference it is.
fn as_references(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let end = after
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(after.len());
        let name = &after[..end];
        if is_variable_name(name) {
            out.push_str(&format!("${{{name}}}"));
            rest = &after[end..];
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

/// The row for a literal `$` in `env` (DECISIONS 97's three cases): `$NAME` is quoted only when
/// it's an M1 variable name that doesn't look like a secret; otherwise the row names the key,
/// since the text after the `$` may be part of a password.
fn dollar(holder: &str, key: &str, shown: &str, name: &str) -> Unsupported {
    if looks_secret(name) {
        Unsupported::new(
            LABEL,
            format!("{holder} uses a $ that gemini-cli expands in env {key} {NOT_SHOWN}"),
        )
        .with_fix("use ${NAME} here, then export that variable where you run gemini")
    } else if !shown.starts_with("${") && is_variable_name(name) {
        Unsupported::new(
            LABEL,
            format!("{holder} uses {shown}, which Escadre writes as ${{{name}}}"),
        )
        .with_fix(format!("write it as ${{{name}}}"))
    } else {
        Unsupported::new(
            LABEL,
            format!("{holder} uses a $ that gemini-cli expands in env {key}"),
        )
        .with_fix(
            "use ${NAME} with uppercase letters, digits and underscores if it's a variable, or remove the $",
        )
    }
}
