//! What `import` finds for `codex` (M7 spec §7.3, DECISIONS 73 R2): each workspace
//! `~/.codex/config.toml` trusts, and each `--path`, turned back into an agent from its
//! `.codex/config.toml`, with every reason it can't be imported as it is. Read only; no message
//! quotes a value, and text from a file only as §7.3 shows it, once it doesn't look like a secret
//! (DECISIONS 80).

use escadre_provider::kit::detect::tilde;
use escadre_provider::kit::import::{
    NOT_SHOWN, SecretSlot, agent_name, instruction_body, is_literal, is_secret_name, literal_url,
    literal_value, looks_secret, secret_flag, url_has_credential, variable_candidates,
};
use escadre_provider::kit::walk::{self, skills, walk};
use escadre_provider::{
    Diagnostic, EntryKind, FileSystem, ImportedAgent, ImportedRights, ListContext, ToolSpec,
    Unsupported,
};
use toml_edit::{DocumentMut, Item};

use crate::model::{self, Config, Scalar, Server, TOP};
use crate::{codex_home, line_and_column, percent_encode, relative_home, toml, trusted};

const KEEP_OUT: &str = "leave this agent out of Escadre for now if they restrict it; otherwise remove them, then rerun escadre import";
const SERVER_OUT: &str = "leave this agent out of Escadre for now if they restrict the server (enabled_tools does); otherwise remove them, then rerun escadre import";
const LEAVE_OUT: &str = "leave this agent out of Escadre for now";
const LABEL: &str = ".codex/config.toml";

/// The keys M3 writes in a stdio and in an http server table.
const STDIO_KEYS: &[&str] = &[
    "command",
    "args",
    "env",
    "env_vars",
    "enabled",
    "default_tools_approval_mode",
    "disabled_tools",
];
const HTTP_KEYS: &[&str] = &[
    "url",
    "bearer_token_env_var",
    "env_http_headers",
    "http_headers",
    "enabled",
    "default_tools_approval_mode",
    "disabled_tools",
];

/// The workspaces `doc` trusts, in file order, however their tables are written: `inspect`
/// blocks the forms Escadre can't adopt. `None` when `projects` is there but isn't a table.
fn trusted_projects(doc: &DocumentMut) -> Option<Vec<String>> {
    let Some(projects) = doc.get("projects") else {
        return Some(Vec::new());
    };
    let projects = projects.as_table_like()?;
    let trusted = projects
        .iter()
        .filter(|(_, entry)| {
            entry
                .as_table_like()
                .and_then(|e| e.get("trust_level"))
                .and_then(Item::as_str)
                == Some("trusted")
        })
        .map(|(path, _)| path.to_string())
        .collect();
    Some(trusted)
}

/// Every candidate: the projects `C/config.toml` trusts, then `--path`, each folder once. A
/// folder whose `.codex` is Codex's own home (your home, by default) is never a workspace.
/// Warnings about the listing as a whole ride on an agent with an empty name (M7 plan Decision
/// 20). A workspace that can't be read is still a candidate, blocked by what it couldn't read.
pub fn list(ctx: &ListContext) -> Vec<ImportedAgent> {
    let fs = ctx.host.fs;
    let home = ctx.host.home.trim_end_matches('/');
    // A relative `CODEX_HOME` names no file to read; `detect` and `inspect` say so.
    let codex = relative_home(&ctx.host.env)
        .is_none()
        .then(|| codex_home(home, &ctx.host.env));
    let mut dirs: Vec<String> = Vec::new();
    let mut warnings = Vec::new();
    let mut doc = None;
    if let Some(codex) = &codex {
        let file = format!("{codex}/config.toml");
        let shown = tilde(&file, home);
        let warn = |message: String| Diagnostic::warning("codex/projects-unreadable", message);
        match fs.read(&file) {
            Ok(None) => {}
            Err(_) => warnings.push(warn(format!("can't read {shown}"))),
            Ok(Some(text)) => match text.parse::<DocumentMut>() {
                Err(e) => {
                    let (line, column) =
                        line_and_column(&text, e.span().map_or(0, |span| span.start));
                    warnings.push(warn(format!(
                        "can't read {shown}: line {line}, column {column}"
                    )));
                }
                Ok(parsed) => {
                    match trusted_projects(&parsed) {
                        Some(trusted) => dirs.extend(trusted),
                        None => warnings.push(warn(format!("can't read {shown}"))),
                    }
                    doc = Some(parsed);
                }
            },
        }
    }
    dirs.extend(ctx.paths.iter().cloned());
    let mut seen: Vec<String> = Vec::new();
    let mut agents = Vec::new();
    for dir in dirs {
        let dir = dir.trim_end_matches('/').to_string();
        let own_home = codex.as_deref() == Some(format!("{dir}/.codex").as_str());
        if !dir.starts_with('/') || own_home || seen.contains(&dir) {
            continue;
        }
        seen.push(dir.clone());
        // An error means it may be there: the reads below say what they couldn't read.
        let has = |file: &str| fs.exists(&format!("{dir}/{file}")).unwrap_or(true);
        if !has("AGENTS.md") && !has(LABEL) {
            continue;
        }
        // The trust resource `render` writes, when Codex trusts the folder already.
        let trust = match (&codex, &doc) {
            (Some(codex), Some(doc)) if trusted(doc, &dir) => Some(format!(
                "file:{codex}/config.toml#projects:{}",
                percent_encode(&dir)
            )),
            _ => None,
        };
        agents.push(agent(ctx, &dir, trust));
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
    agents
}

/// The text of `label` in the workspace, its id added to `a.files` when it may exist; a read
/// that fails is a row.
fn read(
    fs: &dyn FileSystem,
    dir: &str,
    label: &str,
    a: &mut ImportedAgent,
    rows: &mut Vec<Unsupported>,
) -> Option<Option<String>> {
    match fs.read(&format!("{dir}/{label}")) {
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

fn agent(ctx: &ListContext, dir: &str, trust: Option<String>) -> ImportedAgent {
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
    let mut rows: Vec<Unsupported> = Vec::new();
    match read(fs, dir, "AGENTS.md", &mut a, &mut rows) {
        Some(Some(text)) => a.role = instruction_body(&text).to_string(),
        Some(None) => rows.push(
            Unsupported::new("AGENTS.md", "is missing, and Escadre writes the role there")
                .with_fix("create it with the agent's instructions"),
        ),
        None => {}
    }
    match read(fs, dir, LABEL, &mut a, &mut rows) {
        Some(None) => rows.push(
            Unsupported::new(
                LABEL,
                "is missing, and Escadre writes approval_policy, sandbox_mode and web_search there",
            )
            .with_fix("create it with approval_policy = \"on-request\", approvals_reviewer = \"user\", sandbox_mode = \"read-only\" and web_search = \"disabled\", one per line"),
        ),
        Some(Some(text)) => match model::parse(&text) {
            Err(at) => rows.push(
                Unsupported::new(
                    LABEL,
                    format!("isn't valid TOML (line {}, column {})", at.line, at.column),
                )
                .with_fix("fix it, then rerun escadre import"),
            ),
            Ok(config) => settings(&config, &mut a, &mut rows),
        },
        None => {}
    }
    // Every other file under `.codex/` (rules, hooks, links), so the adoption check names what
    // Escadre wouldn't write. Hidden entries are ignored, as in every walk (R16).
    let codex_dir = format!("{dir}/.codex");
    let walked = walk(fs, &codex_dir);
    let paths = walked.files.iter().map(|f| f.path.as_str());
    for path in paths.chain(walked.links.iter().map(String::as_str)) {
        let id = format!("file:{codex_dir}/{path}");
        if !a.files.contains(&id) {
            a.files.push(id);
        }
    }
    for entry in &walked.unreadable {
        let label = match entry.name.as_str() {
            "" => ".codex".to_string(),
            name => format!(".codex/{name}"),
        };
        let row = walk::unreadable(&label, entry.kind);
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    let found = skills(fs, &format!("{dir}/.agents/skills"), ".agents/skills");
    a.skills = found.skills;
    a.files.extend(found.ids);
    rows.extend(found.problems);
    a.files.extend(trust);
    a.unsupported = rows;
    a
}

/// The value of `key` among a table's `entries`.
fn flag<'a>(entries: &'a [(String, Scalar)], key: &str) -> Option<&'a Scalar> {
    entries.iter().find(|(k, _)| k == key).map(|(_, v)| v)
}

fn text(value: Option<&Scalar>) -> Option<&str> {
    match value {
        Some(Scalar::Str(s)) => Some(s),
        _ => None,
    }
}

/// `sets <key> to <value>, which Escadre can't write`, quoting the value only when it doesn't
/// look like a secret (DECISIONS 80).
fn value_row(key: &str, value: &Scalar, fix: &str) -> Unsupported {
    let message = match value {
        Scalar::Str(v) if looks_secret(v) => format!("sets {key} {NOT_SHOWN}"),
        Scalar::Str(v) => format!(
            "sets {key} to {}, which Escadre can't write",
            toml::string(v)
        ),
        Scalar::Bool(flag) => format!("sets {key} to {flag}, which Escadre can't write"),
        _ => format!("sets {key} to a value, which Escadre can't write"),
    };
    Unsupported::new(LABEL, message).with_fix(fix)
}

/// `.codex/config.toml`: model, rights, tools, and what Escadre can't write.
fn settings(config: &Config, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) {
    let mut other: Vec<String> = config
        .top
        .iter()
        .filter(|(k, _)| !TOP.iter().any(|(t, _)| t == k))
        .map(|(k, _)| k.clone())
        .collect();
    other.extend(config.other_tables.iter().cloned());
    if config
        .sandbox_workspace_write
        .iter()
        .any(|(k, _)| k != "network_access")
    {
        other.push("sandbox_workspace_write".into());
    }
    if config.features.iter().any(|(k, _)| k != "shell_tool") {
        other.push("features".into());
    }
    if !other.is_empty() {
        rows.push(
            Unsupported::new(
                LABEL,
                format!("holds settings Escadre doesn't manage{}", listed(&other)),
            )
            .with_fix(KEEP_OUT),
        );
    }
    let never = text(config.get("approval_policy")) == Some("never");
    for (key, allowed) in TOP {
        match config.get(key) {
            Some(Scalar::Str(v)) if allowed.is_empty() || allowed.contains(&v.as_str()) => {}
            Some(value) => {
                let fix = match key {
                    "web_search" => "use \"live\" or \"disabled\"",
                    "model" => "write it as a string, then rerun escadre import",
                    _ => LEAVE_OUT,
                };
                rows.push(value_row(key, value, fix));
            }
            None => {
                let default = match key {
                    "approval_policy" => Some("on-request"),
                    "approvals_reviewer" if !never => Some("user"),
                    "sandbox_mode" => Some("read-only"),
                    "web_search" => Some("disabled"),
                    _ => None,
                };
                if let Some(default) = default {
                    rows.push(
                        Unsupported::new(
                            LABEL,
                            format!("has no {key}, and Escadre always writes it"),
                        )
                        .with_fix(format!("add {key} = \"{default}\"")),
                    );
                }
            }
        }
    }
    let workspace_write = text(config.get("sandbox_mode")) == Some("workspace-write");
    let network = flag(&config.sandbox_workspace_write, "network_access");
    match network {
        Some(Scalar::Bool(_)) => {}
        // R19: never `true`, which would let the agent reach the network.
        None if workspace_write => rows.push(
            Unsupported::new(
                LABEL,
                "has no sandbox_workspace_write.network_access, and Escadre always writes it under workspace-write",
            )
            .with_fix("add network_access = false under [sandbox_workspace_write]"),
        ),
        None => {}
        Some(value) => rows.push(value_row(
            "sandbox_workspace_write.network_access",
            value,
            LEAVE_OUT,
        )),
    }
    let shell = flag(&config.features, "shell_tool");
    match shell {
        None | Some(Scalar::Bool(false)) => {}
        // Codex's default: without it, nothing changes.
        Some(value @ Scalar::Bool(true)) => rows.push(value_row(
            "features.shell_tool",
            value,
            "remove it, then rerun escadre import",
        )),
        Some(value) => rows.push(value_row("features.shell_tool", value, LEAVE_OUT)),
    }
    a.model = text(config.get("model")).map(String::from);
    // The inverse of M3 §3, in the order shell, files.read (never), files.write, web.fetch,
    // web.search, then each server's.
    let mut rights = ImportedRights::default();
    match shell {
        Some(Scalar::Bool(false)) => rights.deny.push("shell".into()),
        _ => rights.allow.push("shell".into()),
    }
    match (text(config.get("sandbox_mode")), never) {
        (Some("workspace-write"), _) => rights.allow.push("files.write".into()),
        (Some("read-only"), false) => rights.ask.push("files.write".into()),
        (Some("read-only"), true) => rights.deny.push("files.write".into()),
        _ => {}
    }
    match (network == Some(&Scalar::Bool(true)), never) {
        (true, _) => rights.allow.push("web.fetch".into()),
        (false, true) => rights.deny.push("web.fetch".into()),
        (false, false) => rights.ask.push("web.fetch".into()),
    }
    match text(config.get("web_search")) {
        Some("live") => rights.allow.push("web.search".into()),
        Some("disabled") => rights.deny.push("web.search".into()),
        _ => {}
    }
    for server in &config.servers {
        server_rights(server, a, &mut rights, rows);
    }
    a.rights = rights;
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

/// A variable name as a shell writes it (`[A-Za-z_][A-Za-z0-9_]*`).
fn is_plain(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The name of the first `${NAME}` in `value` that is a plain name DECISIONS 80's check doesn't
/// flag: Codex passes it on as text, never expanded. A `${NAME:-default}` is never one, so its
/// default is never quoted.
fn reference(value: &str) -> Option<&str> {
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let inner = &rest[start + 2..];
        let end = inner.find('}')?;
        let name = &inner[..end];
        if is_plain(name) && !looks_secret(name) {
            return Some(name);
        }
        rest = &inner[end + 1..];
    }
    None
}

/// Whether `value` holds a literal secret beside its references (DECISIONS 80, 85): the text
/// around every `${…}`, each reference's name, and each `:-` default are checked apart, since
/// [`looks_secret`] splits at `:` and would see `-ghp_…` in a `${X:-ghp_…}`. A default and the
/// text around are checked with `$`, `{` and `}` read as blanks, so a token after a `${` that
/// a nested default or an open reference leaves (`${X:-${ghp_…}}`, `${ghp_…`) starts a part.
fn secret_beside_references(value: &str) -> bool {
    let bare = |text: &str| looks_secret(&text.replace(['$', '{', '}'], " "));
    let mut around = String::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let inner = &rest[start + 2..];
        let Some(end) = inner.find('}') else {
            break;
        };
        around.push_str(&rest[..start]);
        around.push(' ');
        let (name, default) = inner[..end].split_once(":-").unwrap_or((&inner[..end], ""));
        if looks_secret(name) || bare(default) {
            return true;
        }
        rest = &inner[end + 1..];
    }
    around.push_str(rest);
    bare(&around)
}

/// [`secret_name`] for a key that names the variables codex reads (`env_vars`,
/// `bearer_token_env_var`, `env_http_headers`): what looks like a secret there is almost always a
/// value pasted where a variable's name goes, so `fix` says to put the name back.
fn secret_variable(at: &str, place: &str, fix: &str) -> Unsupported {
    Unsupported::new(
        LABEL,
        format!("{at} keeps a secret in the file: {place} {NOT_SHOWN}"),
    )
    .with_fix(fix)
}

/// DECISIONS 80 for names: an env key or header name (or the variable it reads) that looks like
/// a secret is never quoted, and never becomes part of `escadre.yaml`.
fn secret_name(at: &str, place: &str, replacement: &str) -> Unsupported {
    Unsupported::new(
        LABEL,
        format!("{at} keeps a secret in the file: {place} {NOT_SHOWN}"),
    )
    .with_fix(format!(
        "replace it with {replacement}, then export that variable where you run codex"
    ))
}

/// `: a, b`, the keys a row lists from the file, leaving out any that looks like a secret
/// (DECISIONS 80), with [`NOT_SHOWN`] after them when one was left out.
fn listed<S: AsRef<str>>(keys: &[S]) -> String {
    let shown: Vec<&str> = keys
        .iter()
        .map(AsRef::as_ref)
        .filter(|k| !looks_secret(k))
        .collect();
    let mut out = match shown.is_empty() {
        true => String::new(),
        false => format!(": {}", shown.join(", ")),
    };
    if shown.len() < keys.len() {
        out.push_str(&format!(" {NOT_SHOWN}"));
    }
    out
}

fn push_once(rows: &mut Vec<Unsupported>, row: Unsupported) {
    if !rows.contains(&row) {
        rows.push(row);
    }
}

/// DECISIONS 85: `mcp_servers.<t> reads ${NAME} as text, since codex doesn't expand it`.
fn as_text(at: &str, name: &str, fix: String) -> Unsupported {
    Unsupported::new(
        LABEL,
        format!("{at} reads ${{{name}}} as text, since codex doesn't expand it"),
    )
    .with_fix(fix)
}

/// The variable name §7.4 proposes first for `slot`, which never involves the agent's name.
fn variable(slot: SecretSlot) -> String {
    variable_candidates("", &slot)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// One `[mcp_servers.<t>]` as a tool and its rights, or the rows that say why it can't be.
fn server_rights(
    server: &Server,
    a: &mut ImportedAgent,
    rights: &mut ImportedRights,
    rows: &mut Vec<Unsupported>,
) {
    let t = server.name.as_str();
    if !is_tool_name(t) {
        let shown = match looks_secret(t) {
            true => format!(" {NOT_SHOWN}"),
            false => format!(": {}", toml::string(t)),
        };
        rows.push(
            Unsupported::new(LABEL, format!("has a server name Escadre can't use{shown}"))
                .with_fix(
                    "rename it with lowercase letters, digits and dashes (not shell, files or web)",
                ),
        );
        return;
    }
    let at = format!("mcp_servers.{t}");
    let beyond_row = |what: String| {
        Unsupported::new(
            LABEL,
            format!("{at} uses settings Escadre doesn't manage{what}"),
        )
        .with_fix(SERVER_OUT)
    };
    let (command, url) = (text(server.get("command")), text(server.get("url")));
    let keys = match (server.get("command"), server.get("url")) {
        (Some(_), None) => STDIO_KEYS,
        (None, Some(_)) => HTTP_KEYS,
        (Some(_), Some(_)) => {
            rows.push(
                Unsupported::new(LABEL, format!("{at} sets both command and url"))
                    .with_fix("keep the one the server uses, then rerun escadre import"),
            );
            return;
        }
        (None, None) => {
            rows.push(beyond_row(": the whole entry".into()));
            return;
        }
    };
    // Keys M3 never writes for this kind of server, and keys holding a value it never writes.
    let beyond: Vec<&str> = server
        .entries
        .iter()
        .filter(|(k, v)| !keys.contains(&k.as_str()) || !model::server_value(k, v))
        .map(|(k, _)| k.as_str())
        .collect();
    if beyond.iter().any(|k| k.is_empty()) {
        rows.push(beyond_row(": the whole entry".into()));
        return;
    }
    if !beyond.is_empty() {
        rows.push(beyond_row(listed(&beyond)));
        return;
    }
    let list = |key: &str| match server.get(key) {
        Some(Scalar::List(items)) => items.clone(),
        _ => Vec::new(),
    };
    let map = |key: &str| match server.get(key) {
        Some(Scalar::Map(entries)) => entries.clone(),
        _ => Vec::new(),
    };
    if let Some(command) = command {
        let args = list("args");
        let line: Vec<String> = std::iter::once(command.to_string())
            .chain(args.iter().cloned())
            .collect();
        // R9: a secret in the args is refused, naming only what `secret_flag` names.
        if let Some(flag) = secret_flag(&line) {
            rows.push(
                Unsupported::new(LABEL, format!("{at} keeps a secret in its args: {flag}"))
                    .with_fix("pass it through an environment variable, then rerun escadre import"),
            );
        }
        let mut env: Vec<(String, String)> = Vec::new();
        let env_name = secret_name(&at, "env", "env_vars");
        for (key, value) in map("env") {
            if looks_secret(&key) {
                push_once(rows, env_name.clone());
                continue;
            }
            let named = reference(&value);
            // DECISIONS 85: a literal secret next to a reference is still a secret.
            let secret = is_literal(&value)
                && (is_secret_name(&key) || (named.is_some() && secret_beside_references(&value)));
            if let Some(name) = named.filter(|_| !secret) {
                let fix = if name == key {
                    format!("use env_vars = [{}]", toml::string(name))
                } else {
                    format!(
                        "use env_vars = [{}] and set {key} where codex runs",
                        toml::string(&key)
                    )
                };
                rows.push(as_text(&at, name, fix));
            } else if is_literal(&value) {
                if secret {
                    rows.push(
                        Unsupported::new(
                            LABEL,
                            format!("{at} keeps a secret in the file: env {key}"),
                        )
                        .with_fix(format!(
                            "replace it with env_vars = [{}], then export that variable where you run codex",
                            toml::string(&key)
                        )),
                    );
                } else {
                    a.warnings
                        .push(literal_value(&format!("tools.{t}.env.{key}")));
                }
            }
            env.push((key, value));
        }
        let env_vars = secret_variable(
            &at,
            "env_vars",
            "put the variable's name in env_vars, not its value, then rerun escadre import",
        );
        for key in list("env_vars") {
            if looks_secret(&key) {
                push_once(rows, env_vars.clone());
                continue;
            }
            let reference = format!("${{{key}}}");
            env.push((key, reference));
        }
        if args.iter().any(|arg| is_literal(arg)) {
            a.warnings.push(literal_value(&format!("tools.{t}.args")));
        }
        if command.starts_with('/') {
            let message = if looks_secret(command) {
                format!("tools.{t}.command runs a command by absolute path {NOT_SHOWN}")
            } else {
                format!(
                    "tools.{t}.command is an absolute path ({command}), so it only works where that file exists"
                )
            };
            a.warnings.push(
                Diagnostic::warning("import/absolute-command", message)
                    .with_fix("use the command's name if it's on PATH"),
            );
        }
        a.tools.push(ToolSpec::Stdio {
            name: t.to_string(),
            command: command.to_string(),
            args,
            env: env.into_iter().collect(),
        });
    } else if let Some(url) = url {
        if url_has_credential(url) {
            rows.push(
                Unsupported::new(LABEL, format!("{at} has a credential in its url")).with_fix(
                    "move it to a header read from a variable, then rerun escadre import",
                ),
            );
        } else {
            a.warnings.extend(literal_url(t, url));
        }
        let header_name = secret_name(&at, "http_headers", "env_http_headers");
        let mut headers: Vec<(String, String)> = Vec::new();
        if let Some(var) = text(server.get("bearer_token_env_var")) {
            match looks_secret(var) {
                true => rows.push(secret_variable(
                    &at,
                    "bearer_token_env_var",
                    "set bearer_token_env_var to the variable's name, not its value, then rerun escadre import",
                )),
                false => headers.push(("Authorization".into(), format!("Bearer ${{{var}}}"))),
            }
        }
        let env_headers = secret_variable(
            &at,
            "env_http_headers",
            "map each header to the name of a variable in env_http_headers, not its value, then rerun escadre import",
        );
        for (header, var) in map("env_http_headers") {
            match looks_secret(&header) || looks_secret(&var) {
                true => push_once(rows, env_headers.clone()),
                false => headers.push((header, format!("${{{var}}}"))),
            }
        }
        // Codex sends these as written: every literal one is a secret (§7.4).
        for (header, value) in map("http_headers") {
            if looks_secret(&header) {
                push_once(rows, header_name.clone());
                continue;
            }
            // DECISIONS 85: a literal secret around a reference gives the `keeps a secret` row.
            if let Some(name) = reference(&value)
                && !secret_beside_references(&value)
            {
                let whole =
                    value == format!("${{{name}}}") || value == format!("Bearer ${{{name}}}");
                let fix = match whole {
                    true => "use env_http_headers or bearer_token_env_var",
                    false => "put the whole header value in a variable, then use env_http_headers",
                };
                rows.push(as_text(&at, name, fix.into()));
                continue;
            }
            if !is_literal(&value) {
                headers.push((header, value));
                continue;
            }
            let fix = if header.eq_ignore_ascii_case("authorization")
                && value.starts_with("Bearer ")
            {
                let var = variable(SecretSlot::Bearer { tool: t.into() });
                format!(
                    "replace it with bearer_token_env_var = \"{var}\" (env_http_headers for other headers), then export {var} where you run codex"
                )
            } else {
                let var = variable(SecretSlot::Header {
                    tool: t.into(),
                    header: header.clone(),
                });
                format!(
                    "replace it with env_http_headers = {{ {} = \"{var}\" }}, then export {var} where you run codex",
                    toml::key(&header)
                )
            };
            rows.push(
                Unsupported::new(
                    LABEL,
                    format!("{at} keeps a secret in the file: http_headers {header}"),
                )
                .with_fix(fix),
            );
        }
        a.tools.push(ToolSpec::Http {
            name: t.to_string(),
            url: url.to_string(),
            headers: headers.into_iter().collect(),
        });
    }
    if server.get("enabled") == Some(&Scalar::Bool(false)) {
        rights.deny.push(format!("{t}.*"));
        return;
    }
    match text(server.get("default_tools_approval_mode")) {
        Some("approve") => rights.allow.push(format!("{t}.*")),
        Some("prompt") => rights.ask.push(format!("{t}.*")),
        _ => rows.push(
            Unsupported::new(
                LABEL,
                format!("{at} has no default_tools_approval_mode, and Escadre always writes it"),
            )
            .with_fix("add default_tools_approval_mode = \"prompt\""),
        ),
    }
    // DECISIONS 82: a tool name that looks like it holds a secret never becomes a right.
    let secret_rule = Unsupported::new(
        LABEL,
        format!("{at} lists a tool that looks like it holds a secret, so it isn't shown"),
    )
    .with_fix("remove it from the tool's settings, then add it to escadre.yaml as a variable");
    let secret = |rows: &mut Vec<Unsupported>| {
        if !rows.contains(&secret_rule) {
            rows.push(secret_rule.clone());
        }
    };
    for name in list("disabled_tools") {
        match looks_secret(&name) {
            true => secret(rows),
            false => rights.deny.push(format!("{t}.{name}")),
        }
    }
    for (name, keys) in &server.tools {
        if looks_secret(name) {
            secret(rows);
            continue;
        }
        match keys.as_slice() {
            [(k, Scalar::Str(mode))] if k == "approval_mode" && mode == "approve" => {
                rights.allow.push(format!("{t}.{name}"))
            }
            [(k, Scalar::Str(mode))] if k == "approval_mode" && mode == "prompt" => {
                rights.ask.push(format!("{t}.{name}"))
            }
            _ => rows.push(
                Unsupported::new(
                    LABEL,
                    format!("{at}.tools.{name} uses settings Escadre doesn't manage"),
                )
                .with_fix(KEEP_OUT),
            ),
        }
    }
}
