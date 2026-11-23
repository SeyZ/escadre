//! What `import` finds for `grok-build` (M8 spec §9.9, §3.5; M7 spec §7.2 to §7.4): Grok Build
//! keeps no list of its workspaces, so only the `--path` directories, each turned back into an
//! agent from the files Escadre writes there, with every reason it can't be imported. Read only.
//! Text from a file is quoted only once it doesn't look like a secret (DECISIONS 80), and what
//! does is never a tool, a right or a fix (DECISIONS 82, 94); a file that can't be read blocks
//! its own workspace only (DECISIONS 73 R17).

use escadre_provider::kit::diagnostics::{
    LEAVE_OUT, export_fix, invalid_toml, literal_secret, missing_role, unmanaged,
};
use escadre_provider::kit::import::{
    SecretSlot, agent_name, args_secret, bad_server_name, command_warnings, credential_in_url,
    hidden_key, instruction_body, is_literal, is_secret_name, literal_url, literal_value,
    looks_secret, push_once, read_or_row, secret_beside_references, secret_rule,
    variable_candidates, with_default,
};
use escadre_provider::kit::paths::{has_exact_name, join, tilde};
use escadre_provider::kit::rights::{Level, text};
use escadre_provider::kit::toml_write as toml;
use escadre_provider::kit::walk::{self, Skills, skills};
use escadre_provider::{
    BuiltinRight, Diagnostic, EntryKind, ImportedAgent, ImportedRights, ListContext, Right,
    ToolSpec, Unsupported,
};

use crate::model::{self, Config, Server, all};

const LABEL: &str = ".grok/config.toml";

/// The fix of a row for a secret on the command line.
const PASS_IT: &str = "pass it through an environment variable, then rerun escadre import";

/// Each `--path` directory once, in order, when it holds `AGENTS.md` (by its exact name, since
/// Grok Build also reads `Agents.md`) or `.grok/config.toml`. Relative paths are skipped, as is
/// the home directory, whose `.grok/` is Grok Build's own. Never fails: what can't be read is a
/// row on its workspace.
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
        let role = has_exact_name(fs, w, "AGENTS.md");
        // An error means it may be there: the reads say what they couldn't read.
        let config = fs.exists(&join(w, LABEL)).unwrap_or(true);
        if matches!(role, Ok(false)) && !config {
            continue;
        }
        agents.push(agent(ctx, w, role.ok()));
    }
    agents
}

/// The agent in `w`; `role` says whether `w` holds `AGENTS.md`, `None` when it can't be told.
fn agent(ctx: &ListContext, w: &str, role: Option<bool>) -> ImportedAgent {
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
    match role {
        Some(true) => match read_or_row(fs, w, "AGENTS.md", &mut a.files, &mut rows) {
            Some(Some(text)) => a.role = instruction_body(&text).to_string(),
            Some(None) => rows.push(missing_role("AGENTS.md")),
            None => {}
        },
        Some(false) => rows.push(missing_role("AGENTS.md")),
        // On a disk that ignores case, reading it could read `Agents.md`: fail closed.
        None => {
            a.files.push(format!("file:{}", join(w, "AGENTS.md")));
            rows.push(walk::unreadable("AGENTS.md", EntryKind::File));
        }
    }
    let mut found = Config::default();
    if let Some(Some(text)) = read_or_row(fs, w, LABEL, &mut a.files, &mut rows) {
        match model::parse(&text) {
            Ok(config) => found = config,
            Err(at) => rows.push(invalid_toml(LABEL, at.line, at.column)),
        }
    }
    rows.extend(settings(&found, &mut a));
    let Skills {
        skills,
        ids,
        problems,
    } = skills(fs, &join(w, ".grok/skills"), ".grok/skills");
    a.skills = skills;
    a.files.extend(ids);
    rows.extend(problems);
    a.unsupported = rows;
    a
}

/// §9.9's rows for `.grok/config.toml`, in the table's order, each in file order, with the rows
/// for rules and servers Escadre can't take back between them; the rights, the tools, and M7's
/// warnings for their literal values.
fn settings(config: &Config, a: &mut ImportedAgent) -> Vec<Unsupported> {
    let mut rows = Vec::new();
    if config.structured {
        rows.push(
            Unsupported::new(
                LABEL,
                "uses permission.rules, and Escadre writes allow, ask and deny lists",
            )
            .with_fix("rewrite them as allow, ask and deny, then rerun escadre import"),
        );
    }
    for (at, rule) in &config.unwritable {
        rows.push(
            Unsupported::new(
                LABEL,
                format!(
                    "{} {rule}, which Escadre can't write on grok-build",
                    does(*at)
                ),
            )
            .with_fix(LEAVE_OUT),
        );
    }
    for rule in &config.inexpressible {
        rows.push(
            Unsupported::new(LABEL, format!("has a rule Escadre can't express: {rule}"))
                .with_fix("remove it, then rerun escadre import"),
        );
    }
    if config.secret_rule {
        rows.push(secret_rule(LABEL));
    }
    a.rights = rights(config, &mut rows);
    if !config.other.is_empty() {
        let row = unmanaged(LABEL, &config.other);
        rows.push(match config.restricts {
            true => row.with_fix(LEAVE_OUT),
            false => row,
        });
    }
    for (name, off) in &config.bad_names {
        // Turned off, it overrides a server of that name elsewhere, which renaming would turn
        // back on (DECISIONS 120 (d)).
        let row = bad_server_name(LABEL, name, toml::string);
        rows.extend(row.map(|row| match off {
            true => row.with_fix(LEAVE_OUT),
            false => row,
        }));
    }
    let mut values = Vec::new();
    for server in &config.servers {
        let before = rows.len() + values.len();
        let name = server.tool.name();
        if let Some(default) = texts(&server.tool).into_iter().find_map(with_default) {
            rows.push(
                Unsupported::new(
                    LABEL,
                    format!("server {name} uses a default Escadre can't express: {default}"),
                )
                .with_fix("drop the :- part"),
            );
        }
        let mut warnings = Vec::new();
        values.extend(literal(&server.tool, &mut warnings));
        // A server with a row is never a tool, so nothing it holds is kept, and nothing warns
        // about its values (DECISIONS 120 (c)).
        if rows.len() + values.len() == before {
            a.tools.push(server.tool.clone());
            a.warnings.extend(warnings);
        }
    }
    rows.extend(values);
    rows
}

/// `asks before` or `denies`.
fn does(at: Level) -> &'static str {
    match at {
        Level::Ask => "asks before",
        _ => "denies",
    }
}

/// Every value of `tool`, in field order.
fn texts(tool: &ToolSpec) -> Vec<&str> {
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => std::iter::once(command)
            .chain(args)
            .chain(env.values())
            .map(String::as_str)
            .collect(),
        ToolSpec::Http { url, headers, .. } => std::iter::once(url)
            .chain(headers.values())
            .map(String::as_str)
            .collect(),
    }
}

/// The first variable name M7 §7.4 proposes for `slot`, which never involves the agent's name.
fn variable(slot: SecretSlot) -> String {
    variable_candidates("", &slot)
        .into_iter()
        .next()
        .unwrap_or_default()
}

/// M7 §7.4 for a tool whose values Grok Build expands and Escadre writes as they are: a literal
/// secret blocks it, with a fix that reads a variable instead, and so does any value that looks
/// like one, since nothing moves to a variable (DECISIONS 85, 115); another literal value warns,
/// as does an absolute command. A value with a `:-` default already has its row.
fn literal(tool: &ToolSpec, warnings: &mut Vec<Diagnostic>) -> Vec<Unsupported> {
    let name = tool.name();
    let holder = format!("mcp_servers.{name}");
    let hides = |value: &str| with_default(value).is_none() && secret_beside_references(value);
    let mut rows = Vec::new();
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            if hides(command) {
                rows.push(
                    Unsupported::new(
                        LABEL,
                        format!(
                            "{holder} has a command that looks like it holds a secret, so it isn't shown"
                        ),
                    )
                    .with_fix(PASS_IT),
                );
            }
            match args_secret(LABEL, &holder, command, args) {
                Some(row) => rows.push(row),
                None if args.iter().any(|arg| hides(arg)) => rows.push(
                    Unsupported::new(
                        LABEL,
                        format!("{holder} keeps a secret in its args: an argument"),
                    )
                    .with_fix(PASS_IT),
                ),
                None => {}
            }
            for (key, value) in env {
                if looks_secret(key) {
                    push_once(&mut rows, hidden_key(LABEL, &holder, "an env key"));
                    continue;
                }
                if with_default(value).is_some() {
                    continue;
                }
                if hides(value) || (is_literal(value) && is_secret_name(key)) {
                    let var = variable(SecretSlot::Env {
                        tool: name.into(),
                        key: key.clone(),
                    });
                    rows.push(
                        literal_secret(LABEL, &holder, &format!("env {key}"))
                            .with_fix(export_fix(&format!("\"${{{var}}}\""), "grok")),
                    );
                } else if is_literal(value) {
                    warnings.push(literal_value(&format!("tools.{name}.env.{key}")));
                }
            }
            warnings.extend(command_warnings(name, command, args));
        }
        ToolSpec::Http { url, headers, .. } => {
            let bearer = || variable(SecretSlot::Bearer { tool: name.into() });
            let fix = export_fix(&format!("${{{}}}", bearer()), "grok");
            match credential_in_url(LABEL, &holder, url, &fix) {
                Some(row) => rows.push(row),
                None if hides(url) => rows.push(
                    Unsupported::new(LABEL, format!("{holder} has a credential in its url"))
                        .with_fix(fix),
                ),
                None => warnings.extend(literal_url(name, url)),
            }
            // Grok Build sends these as written: every literal one is a secret (§7.4).
            for (header, value) in headers {
                if looks_secret(header) {
                    push_once(&mut rows, hidden_key(LABEL, &holder, "a header name"));
                    continue;
                }
                if with_default(value).is_some() || !(is_literal(value) || hides(value)) {
                    continue;
                }
                let reference = if header.eq_ignore_ascii_case("authorization")
                    && value.starts_with("Bearer ")
                {
                    format!("\"Bearer ${{{}}}\"", bearer())
                } else {
                    let var = variable(SecretSlot::Header {
                        tool: name.into(),
                        header: header.clone(),
                    });
                    format!("\"${{{var}}}\"")
                };
                rows.push(
                    literal_secret(LABEL, &holder, &format!("headers {header}"))
                        .with_fix(export_fix(&reference, "grok")),
                );
            }
        }
    }
    rows
}

/// The inverse of §9.4: built-ins in built-in order (`files.read` and `web.search` always
/// allowed, since render writes nothing for them and `web.search` can't be left unlisted), then
/// each list's MCP rules in file order. A rule for a server the file doesn't define is a row,
/// never a right: escadre.yaml can't hold a right for a tool it doesn't define, and another
/// config may define it, so dropping an ask or a deny would let the agent do more (DECISIONS
/// 103). A server turned off is a denied `<tool>.*`; one turned off without that deny rule, or
/// with values Escadre leaves out, gets a row, as does one denied whole but left on, since
/// Escadre would write the file otherwise.
fn rights(config: &Config, rows: &mut Vec<Unsupported>) -> ImportedRights {
    let file = &config.rights;
    let defined = |tool: &str| config.servers.iter().any(|s| s.tool.name() == tool);
    let mut mcp = |list: &[Right], at: Level| -> Vec<String> {
        let mut kept = Vec::new();
        for right in list {
            let Right::Mcp { tool, name } = right else {
                continue;
            };
            if defined(tool) {
                kept.push(text(right));
                continue;
            }
            let (verb, fix) = match at {
                Level::Allow => ("allows", "remove it, then rerun escadre import"),
                at => (does(at), LEAVE_OUT),
            };
            rows.push(
                Unsupported::new(
                    LABEL,
                    format!("{verb} MCPTool({tool}__{name}), but has no server {tool}"),
                )
                .with_fix(fix),
            );
        }
        kept
    };
    let mut allow: Vec<String> = BuiltinRight::ALL
        .into_iter()
        .filter(|b| {
            matches!(b, BuiltinRight::FilesRead | BuiltinRight::WebSearch)
                || file.allow.contains(&Right::Builtin(*b))
        })
        .map(|b| b.as_str().to_string())
        .collect();
    allow.extend(mcp(&file.allow, Level::Allow));
    let ask = mcp(&file.ask, Level::Ask);
    let mut deny = mcp(&file.deny, Level::Deny);
    for server in &config.servers {
        let name = server.tool.name();
        let off = all(name);
        if !server.off {
            // Render turns a server denied whole off: never a bare `differs` (DECISIONS 120 (b)).
            if file.deny.contains(&off) {
                rows.push(
                    Unsupported::new(
                        LABEL,
                        format!(
                            "denies MCPTool({name}__*) but leaves server {name} on, and Escadre turns it off"
                        ),
                    )
                    .with_fix(format!(
                        "add enabled = false to [mcp_servers.{name}], then rerun escadre import"
                    )),
                );
            }
            continue;
        }
        if !file.deny.contains(&off) {
            deny.push(text(&off));
            rows.push(
                Unsupported::new(
                    LABEL,
                    format!(
                        "turns server {name} off without denying MCPTool({name}__*), and Escadre writes both"
                    ),
                )
                .with_fix(format!(
                    "add \"MCPTool({name}__*)\" to deny, then rerun escadre import"
                )),
            );
        }
        if !server.values().is_empty() {
            rows.push(off_with_values(server));
        }
    }
    ImportedRights { allow, ask, deny }
}

/// A server turned off that still sets its `env` or `headers`, which `render` leaves out.
fn off_with_values(server: &Server) -> Unsupported {
    let field = match server.tool {
        ToolSpec::Stdio { .. } => "env",
        ToolSpec::Http { .. } => "headers",
    };
    Unsupported::new(
        LABEL,
        format!(
            "turns server {} off but still sets its {field}, which Escadre leaves out",
            server.tool.name()
        ),
    )
    .with_fix(format!("remove its {field}, then rerun escadre import"))
}
