//! What `import` finds for `cursor` (M8 spec §5.9, M7 spec §7.2 to §7.4): each `--path`
//! directory holding `AGENTS.md` or `.cursor/cli.json`, turned back into an agent through the
//! inverse of §5.3 to §5.5, and every reason it can't be imported as it is. Cursor keeps no list
//! of its workspaces, so nothing else is a candidate. Read only. Text from a file is quoted only
//! once it doesn't look like a secret (DECISIONS 80), and what does is never turned into a tool,
//! a right or a fix (DECISIONS 82, 94); a file that can't be read blocks its own workspace only
//! (DECISIONS 73 R17).

use escadre_provider::kit::diagnostics::{
    LEAVE_OUT, export_fix, invalid_json, literal_secret, missing, missing_role, unmanaged,
};
use escadre_provider::kit::grammar::{is_mcp_tool_name, is_tool_name, is_variable_name};
use escadre_provider::kit::import::{
    NOT_SHOWN, SecretSlot, agent_name, args_secret, bad_server_name, command_secret,
    command_warnings, credential_in_url, instruction_body, is_literal, is_secret_name, literal_url,
    literal_value, looks_secret, push_once, read_or_row, secret_beside_references, secret_rule,
    variable_candidates,
};
use escadre_provider::kit::paths::{join, tilde};
use escadre_provider::kit::rights::text;
use escadre_provider::kit::walk::skills;
use escadre_provider::{
    BuiltinRight, ImportedAgent, ImportedRights, ListContext, Right, ToolSpec, Unsupported,
};
use serde_json::Value;

use crate::model::{self, Rules, Server};
use crate::{rights, tools};

const CLI: &str = ".cursor/cli.json";
const MCP: &str = ".cursor/mcp.json";
const PATH_FIX: &str = "replace it with the path, then rerun escadre import";

/// Only `--path` directories, each once; relative ones and the home directory (whose `.cursor/`
/// holds your own settings, not an agent's) are skipped, as are those holding neither file.
/// Never fails: what can't be read is a row on its workspace.
pub fn list(ctx: &ListContext) -> Vec<ImportedAgent> {
    let fs = ctx.host.fs;
    let home = ctx.host.home.trim_end_matches('/');
    let mut seen: Vec<&str> = Vec::new();
    let mut agents = Vec::new();
    for path in &ctx.paths {
        let w = path.trim_end_matches('/');
        if !w.starts_with('/') || w == home || seen.contains(&w) {
            continue;
        }
        seen.push(w);
        // An error means it may be there: the reads below say what they couldn't read.
        let has = |file: &str| fs.exists(&join(w, file)).unwrap_or(true);
        if !has("AGENTS.md") && !has(CLI) {
            continue;
        }
        agents.push(agent(ctx, w));
    }
    agents
}

/// What `.cursor/mcp.json` held.
enum McpJson {
    Missing,
    /// Its row is already there.
    Unreadable,
    Invalid(model::Invalid),
    Parsed(Value),
}

fn agent(ctx: &ListContext, w: &str) -> ImportedAgent {
    let fs = ctx.host.fs;
    let mut a = ImportedAgent {
        name: agent_name(w.rsplit('/').next().unwrap_or(w)),
        identity: w.to_string(),
        native: tilde(w, &ctx.host.home),
        name_is_native: false,
        workspace: Some(w.to_string()),
        ..ImportedAgent::default()
    };
    let mut rows = Vec::new();
    match read_or_row(fs, w, "AGENTS.md", &mut a.files, &mut rows) {
        Some(Some(text)) => a.role = instruction_body(&text).to_string(),
        Some(None) => rows.push(missing_role("AGENTS.md")),
        None => {}
    }
    // mcp.json is read first, since cli.json's rules name its servers; its id and rows still
    // come after cli.json's.
    let (mut mcp_files, mut mcp_rows) = (Vec::new(), Vec::new());
    let mcp = match read_or_row(fs, w, MCP, &mut mcp_files, &mut mcp_rows) {
        Some(None) => McpJson::Missing,
        Some(Some(text)) => match model::parse(&text) {
            Ok(value) => McpJson::Parsed(value),
            Err(at) => McpJson::Invalid(at),
        },
        None => McpJson::Unreadable,
    };
    // The servers it defines; `None` when it can't be read, which blocks the agent anyway.
    let defined: Option<Vec<String>> = match &mcp {
        McpJson::Missing => Some(Vec::new()),
        McpJson::Parsed(value) => model::servers(value).map(|found| {
            let servers = found.servers.into_iter().flatten();
            servers.map(|(name, _)| name).collect()
        }),
        McpJson::Invalid(_) | McpJson::Unreadable => None,
    };
    match read_or_row(fs, w, CLI, &mut a.files, &mut rows) {
        Some(None) => rows.push(missing(
            CLI,
            "permissions",
            r#"create it with {"permissions": {"allow": [], "deny": []}}"#,
        )),
        Some(Some(text)) => match model::parse(&text) {
            Err(at) => rows.push(invalid_json(CLI, at.line, at.column)),
            Ok(value) => a.rights = permissions(&value, defined.as_deref(), &mut rows),
        },
        None => {}
    }
    a.files.extend(mcp_files);
    rows.extend(mcp_rows);
    match mcp {
        McpJson::Invalid(at) => rows.push(invalid_json(MCP, at.line, at.column)),
        McpJson::Parsed(value) => servers(&value, &mut a, &mut rows),
        McpJson::Missing | McpJson::Unreadable => {}
    }
    let found = skills(fs, &join(w, ".cursor/skills"), ".cursor/skills");
    a.skills = found.skills;
    a.files.extend(found.ids);
    rows.extend(found.problems);
    a.unsupported = rows;
    a
}

/// `.cursor/cli.json`'s rules back into rights, in file order, each once. `ask` writes no rule,
/// so it can't be told from "not listed": no right is ever listed at `ask`, which renders the
/// same files. A rule that looks like it holds a secret is never quoted and never a right
/// (DECISIONS 80, 82); nor is an `Mcp(t:…)` rule for a server `defined` doesn't hold, since
/// import couldn't give its tool back (DECISIONS 103). No deny row has a fix that widens.
fn permissions(
    value: &Value,
    defined: Option<&[String]>,
    rows: &mut Vec<Unsupported>,
) -> ImportedRights {
    let mut found = ImportedRights::default();
    let Some(cli) = model::cli(value) else {
        rows.push(unmanaged(CLI, &["the whole file"]));
        return found;
    };
    // Render always writes both lists (DECISIONS 101); a `permissions` that isn't an object is
    // in `other`.
    let both =
        matches!(&cli.permissions, Some(lists) if lists.allow.is_some() && lists.deny.is_some());
    let lists = cli.permissions.unwrap_or_default();
    for (deny, rules) in [(false, &lists.allow), (true, &lists.deny)] {
        let entries = match rules {
            None => continue,
            Some(Rules::NotAList) => {
                rows.push(not_a_list(deny));
                continue;
            }
            Some(Rules::List(entries)) => entries,
        };
        for entry in entries {
            match entry.as_deref() {
                None => push_once(rows, cant_write(deny, "an entry that isn't a string")),
                Some(rule) if looks_secret(rule) => push_once(rows, secret_rule(CLI)),
                Some(rule) => match right_of(rule, deny) {
                    Some(Right::Mcp { tool, .. })
                        if defined.is_some_and(|servers| !servers.contains(&tool)) =>
                    {
                        push_once(rows, no_server(deny, rule, &tool));
                    }
                    Some(right) => {
                        let list = if deny {
                            &mut found.deny
                        } else {
                            &mut found.allow
                        };
                        let right = text(&right);
                        if !list.contains(&right) {
                            list.push(right);
                        }
                    }
                    None => push_once(rows, cant_write(deny, rule)),
                },
            }
        }
    }
    if !both && !cli.other.iter().any(|key| key == "permissions") {
        rows.push(
            Unsupported::new(CLI, "doesn't list allow and deny the way Escadre writes them")
                .with_fix(r#"rewrite it as {"permissions": {"allow": [...], "deny": [...]}}, then rerun escadre import"#),
        );
    }
    if !cli.other.is_empty() {
        rows.push(unmanaged(CLI, &cli.other));
    }
    found
}

/// An `Mcp(<tool>:…)` rule, `rule`, for a server `.cursor/mcp.json` doesn't define (DECISIONS
/// 103). `~/.cursor/mcp.json` may define it, so dropping a deny would widen.
fn no_server(deny: bool, rule: &str, tool: &str) -> Unsupported {
    let (verb, fix) = match deny {
        true => ("denies", LEAVE_OUT),
        false => ("allows", "remove it, then rerun escadre import"),
    };
    Unsupported::new(
        CLI,
        format!("{verb} {rule}, but {MCP} has no server {tool}"),
    )
    .with_fix(fix)
}

/// A rule `render` never writes in `allow` (`deny` when `deny` is set), shown as `shown`.
fn cant_write(deny: bool, shown: &str) -> Unsupported {
    match deny {
        false => Unsupported::new(CLI, format!("has a rule Escadre can't express: {shown}"))
            .with_fix("remove it, then rerun escadre import"),
        true => Unsupported::new(
            CLI,
            format!("denies {shown}, which Escadre can't write on cursor"),
        )
        .with_fix(LEAVE_OUT),
    }
}

/// `permissions.allow` or `permissions.deny` holds something other than a list. Cursor may still
/// deny by it, so a deny list leaves the agent out.
fn not_a_list(deny: bool) -> Unsupported {
    match deny {
        false => Unsupported::new(CLI, "has a permissions.allow that isn't a list")
            .with_fix("make it a list of rules, then rerun escadre import"),
        true => {
            Unsupported::new(CLI, "has a permissions.deny that isn't a list").with_fix(LEAVE_OUT)
        }
    }
}

/// The right `render` writes as `rule` in `allow`, or in `deny`: `Shell(*)`, `Read(**)`,
/// `Write(**)` and `WebFetch(*)` in `allow`, `WebFetch(*)` in `deny`, and `Mcp(t:n)` or
/// `Mcp(t:*)` in both, for an M1 tool name `t` and a right name `n`.
fn right_of(rule: &str, deny: bool) -> Option<Right> {
    let mcp = rule
        .strip_prefix("Mcp(")
        .and_then(|inner| inner.strip_suffix(')'))
        .and_then(|inner| inner.split_once(':'))
        .filter(|(tool, name)| is_tool_name(tool) && (*name == "*" || is_mcp_tool_name(name)))
        .map(|(tool, name)| Right::Mcp {
            tool: tool.into(),
            name: name.into(),
        });
    BuiltinRight::ALL
        .into_iter()
        .map(Right::Builtin)
        .chain(mcp)
        .find(|right| rights::rule(right, deny).as_deref() == Some(rule))
}

/// `.cursor/mcp.json`'s servers back into tools, in file order. A server whose name Escadre can't
/// use is left out, with its row only (DECISIONS 87, 94).
fn servers(value: &Value, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) {
    let Some(found) = model::servers(value) else {
        rows.push(unmanaged(MCP, &["the whole file"]));
        return;
    };
    if !found.other.is_empty() {
        rows.push(unmanaged(MCP, &found.other));
    }
    for (name, server) in found.servers.into_iter().flatten() {
        if let Some(row) = bad_server_name(MCP, &name, |name| Value::from(name).to_string()) {
            rows.push(row);
            continue;
        }
        if let Some(server) = server {
            tool(&name, &server, a, rows);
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

/// One server as a tool, each `${env:NAME}` as `${NAME}`, and its rows in field order. Cursor
/// expands its own variables too, in every field, which Escadre can't express. A literal secret
/// is unsupported, with a fix that moves it to the reference Cursor expands (M7 spec §7.4).
fn tool(t: &str, server: &Server, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) {
    let holder = format!("server {t}");
    let fields: Vec<&String> = match server {
        Server::Stdio { command, args, env } => std::iter::once(command)
            .chain(args)
            .chain(env.iter().map(|(_, value)| value))
            .collect(),
        Server::Http { url, headers } => std::iter::once(url)
            .chain(headers.iter().map(|(_, value)| value))
            .collect(),
    };
    for variable in fields.iter().flat_map(|field| tools::unreference(field).1) {
        push_once(rows, unexpressed(&holder, &variable));
    }
    // A value as `escadre.yaml` writes it, which the kit's checks read.
    let plain = |value: &String| tools::unreference(value).0;
    let pairs = |pairs: &[(String, String)]| -> Vec<(String, String)> {
        pairs
            .iter()
            .map(|(key, value)| (key.clone(), plain(value)))
            .collect()
    };
    let tool = match server {
        Server::Stdio { command, args, env } => {
            let command = plain(command);
            let args: Vec<String> = args.iter().map(plain).collect();
            let env = pairs(env);
            // R9: a secret in the args is refused, naming only what `secret_flag` names.
            rows.extend(command_secret(MCP, &holder, &command));
            rows.extend(args_secret(MCP, &holder, &command, &args));
            for (key, value) in &env {
                env_value(t, &holder, key, value, a, rows);
            }
            a.warnings.extend(command_warnings(t, &command, &args));
            ToolSpec::Stdio {
                name: t.to_string(),
                command,
                args,
                env: env.into_iter().filter(|(k, _)| !looks_secret(k)).collect(),
            }
        }
        Server::Http { url, headers } => {
            let url = plain(url);
            let headers = pairs(headers);
            let bearer = variable(SecretSlot::Bearer { tool: t.into() });
            let fix = format!(
                "move it to a header that reads ${{env:{bearer}}}, then rerun escadre import"
            );
            match credential_in_url(MCP, &holder, &url, &fix) {
                Some(row) => rows.push(row),
                None => a.warnings.extend(literal_url(t, &url)),
            }
            for (header, value) in &headers {
                let field = format!("header {header}");
                if looks_secret(header) {
                    let fix = "rename that header, then rerun escadre import";
                    push_once(rows, literal_secret(MCP, &holder, &field).with_fix(fix));
                } else if is_literal(value) {
                    // Every literal header value is a secret (M7 spec §7.4).
                    let reference = if header.eq_ignore_ascii_case("authorization")
                        && value.starts_with("Bearer ")
                    {
                        format!("Bearer ${{env:{bearer}}}")
                    } else {
                        let slot = SecretSlot::Header {
                            tool: t.into(),
                            header: header.clone(),
                        };
                        format!("${{env:{}}}", variable(slot))
                    };
                    rows.push(
                        literal_secret(MCP, &holder, &field)
                            .with_fix(export_fix(&reference, "agent")),
                    );
                }
            }
            ToolSpec::Http {
                name: t.to_string(),
                url,
                headers: headers
                    .into_iter()
                    .filter(|(h, _)| !looks_secret(h))
                    .collect(),
            }
        }
    };
    a.tools.push(tool);
}

/// The row for a `${...}` Cursor expands and Escadre can't express. It's quoted only when it
/// doesn't look like a secret, judged without its `$`, `{` and `}` as the core judges a malformed
/// reference (DECISIONS 95 (b)), and a `:-` default never is, since it's often a literal token
/// (DECISIONS 73 R6, 80). The fix says what Escadre can write instead (DECISIONS 103).
fn unexpressed(holder: &str, variable: &str) -> Unsupported {
    let secret = |text: &str| looks_secret(&text.replace(['$', '{', '}'], " "));
    let hidden = Unsupported::new(
        MCP,
        format!("{holder} uses a variable Escadre can't express {NOT_SHOWN}"),
    )
    .with_fix("if it holds a secret, read it from ${env:NAME} instead; otherwise replace it with the text it stands for, then rerun escadre import");
    let inner = &variable[2..variable.len() - 1];
    let (shown, fix) = match inner.split_once(":-") {
        Some((name, _)) => {
            let plain = !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
                && !secret(name);
            if !plain {
                return hidden;
            }
            // Without its default, `${env:NAME}` is a variable Escadre writes.
            let fix = match name.strip_prefix("env:").is_some_and(is_variable_name) {
                true => "remove the :- default, then rerun escadre import",
                false => {
                    "replace it with ${env:NAME} or the text it stands for, then rerun escadre import"
                }
            };
            (format!("${{{name}:-…}}"), fix.to_string())
        }
        None if secret(inner) => return hidden,
        None => (variable.to_string(), plain_fix(inner)),
    };
    Unsupported::new(
        MCP,
        format!("{holder} uses {shown}, which Escadre can't express"),
    )
    .with_fix(fix)
}

/// The fix for `${inner}` with no default: Escadre's own `${NAME}`, which Cursor doesn't document
/// expanding, is written `${env:NAME}`; an `env:` name outside M1's grammar is renamed; Cursor's
/// own variables (`${userHome}`, `${workspaceFolder}`) are paths.
fn plain_fix(inner: &str) -> String {
    if is_variable_name(inner) {
        format!("write it as ${{env:{inner}}}, then rerun escadre import")
    } else if inner.starts_with("env:") {
        "rename the variable with uppercase letters, digits and underscores, then rerun escadre import".into()
    } else {
        PATH_FIX.into()
    }
}

/// The rows and warnings of one `env` value of server `t`, in Escadre's `${NAME}` syntax: a key
/// that looks like a secret alone (never quoted, never in `escadre.yaml`, DECISIONS 94);
/// otherwise a literal secret (a secret key's literal value, or one beside or inside a
/// reference, DECISIONS 85), or text that stays text (`import/literal-value`).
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
        push_once(rows, literal_secret(MCP, holder, &field).with_fix(fix));
        return;
    }
    if secret_beside_references(value) || (is_secret_name(key) && is_literal(value)) {
        let var = variable(SecretSlot::Env {
            tool: t.into(),
            key: key.into(),
        });
        rows.push(
            literal_secret(MCP, holder, &field)
                .with_fix(export_fix(&format!("${{env:{var}}}"), "agent")),
        );
    } else if is_literal(value) {
        a.warnings
            .push(literal_value(&format!("tools.{t}.env.{key}")));
    }
}
