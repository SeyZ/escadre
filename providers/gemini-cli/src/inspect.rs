//! What Gemini CLI loads besides the agent's workspace (M8 spec §4.8): your user and system
//! settings, user, admin and workspace policies, extensions, the instruction files around `W`,
//! and skills in other folders. It reads through `ctx.fs` only, and never runs `gemini`.

use escadre_provider::kit::diagnostics::{self, agent_path};
use escadre_provider::kit::import::{NOT_SHOWN, listed, looks_secret};
use escadre_provider::kit::inspect::{first_apply, is_recorded, non_empty, other_skills};
use escadre_provider::kit::paths::{ancestors, join, shown, system};
use escadre_provider::kit::rights::{Level, level};
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, EntryKind, FileSystem, ProviderContext, Result, Right,
    SkillSpec,
};
use serde_json::{Map, Value};

use crate::NAME;
use crate::policies::{self, Finding, Reliance, Target};

/// The variable that moves the system settings file (§4.1).
const SETTINGS_VAR: &str = "GEMINI_CLI_SYSTEM_SETTINGS_PATH";
/// The system settings files on Linux and macOS. Escadre doesn't know the host's OS, so it
/// reads both, under the system root.
const SYSTEM_SETTINGS: [&str; 2] = [
    "/etc/gemini-cli/settings.json",
    "/Library/Application Support/GeminiCli/settings.json",
];
/// The admin policy directories on Linux and macOS, under the system root too.
const ADMIN_POLICIES: [&str; 2] = [
    "/etc/gemini-cli/policies",
    "/Library/Application Support/GeminiCli/policies",
];

/// The label of a system settings file whose path, from `GEMINI_CLI_SYSTEM_SETTINGS_PATH`,
/// looks like a secret (DECISIONS 98 (f)).
const HIDDEN_SETTINGS: &str = "the file GEMINI_CLI_SYSTEM_SETTINGS_PATH names";

/// A user or system settings file that exists; `value` is `None` when it doesn't parse.
struct Settings {
    path: String,
    /// How messages name it: its path, or [`HIDDEN_SETTINGS`].
    label: String,
    /// `label` stands for a path that isn't shown.
    hidden: bool,
    value: Option<Value>,
}

impl Settings {
    /// The names of its `mcpServers`, in file order.
    fn servers(&self) -> Vec<&str> {
        self.value
            .as_ref()
            .and_then(|value| value.get("mcpServers"))
            .and_then(Value::as_object)
            .map(|servers| servers.keys().map(String::as_str).collect())
            .unwrap_or_default()
    }

    fn auto_edit(&self) -> bool {
        self.value
            .as_ref()
            .and_then(|value| value.pointer("/general/defaultApprovalMode"))
            .and_then(Value::as_str)
            == Some("auto_edit")
    }

    /// Whether it sets `policyPaths`, to any value.
    fn sets_policy_paths(&self) -> bool {
        self.value
            .as_ref()
            .is_some_and(|value| value.get("policyPaths").is_some())
    }

    /// The strings of its `key` list (`adminPolicyPaths`, `policyPaths`), in order.
    fn paths(&self, key: &str) -> Vec<&str> {
        self.value
            .as_ref()
            .and_then(|value| value.get(key))
            .and_then(Value::as_array)
            .map(|paths| paths.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }
}

/// A policy file Gemini CLI may load.
struct PolicyFile {
    path: String,
    /// How messages name it: its path, or the settings file that lists it when its
    /// `adminPolicyPaths` or `policyPaths` entry looks like a secret.
    label: String,
    /// `label` stands for a path that isn't shown.
    hidden: bool,
    /// In `W/.gemini/policies/`, which applies to this workspace only.
    workspace: bool,
    /// A directory that couldn't be listed, which could hold any policy (DECISIONS 98 (d)).
    unlisted: bool,
}

impl PolicyFile {
    /// `message`, with the marker that says the file's path isn't shown when it isn't.
    fn says(&self, message: String) -> String {
        marked(message, self.hidden)
    }
}

/// `message`, ending with [`NOT_SHOWN`] when it left out text that looks like a secret.
fn marked(message: String, hidden: bool) -> String {
    match hidden && !message.ends_with(NOT_SHOWN) {
        true => format!("{message} {NOT_SHOWN}"),
        false => message,
    }
}

/// `diagnostic` with its message [`marked`].
fn marked_row(diagnostic: Diagnostic, hidden: bool) -> Diagnostic {
    Diagnostic {
        message: marked(diagnostic.message, hidden),
        ..diagnostic
    }
}

pub fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
    // `check` already stops an agent without a workspace.
    let Some(w) = agent.workspace.as_deref() else {
        return Ok(Vec::new());
    };
    let name = agent.name.as_str();
    let fs = ctx.fs;
    let user_dir = join(&ctx.home, ".gemini");
    let mut found = Vec::new();

    // Gemini CLI opens the variable's value as it is, unless it's empty (R17): no trimming and
    // no `~`, so only an absolute value names the file it reads.
    let system_paths = match ctx.env.get(SETTINGS_VAR).map(String::as_str) {
        None | Some("") => SYSTEM_SETTINGS.iter().map(|p| system(ctx, p)).collect(),
        Some(path) if path.starts_with('/') => vec![path.to_string()],
        Some(_) => {
            found.push(diagnostics::relative_home(NAME, name, SETTINGS_VAR));
            Vec::new()
        }
    };
    let from_var = ctx
        .env
        .get(SETTINGS_VAR)
        .is_some_and(|value| !value.is_empty());
    let user = settings(
        ctx,
        name,
        &join(&user_dir, "settings.json"),
        false,
        &mut found,
    )?;
    let mut systems = Vec::new();
    for path in &system_paths {
        // The variable's value is a path from a setting (DECISIONS 98 (f)).
        let hidden = from_var && looks_secret(path);
        systems.extend(settings(ctx, name, path, hidden, &mut found)?);
    }
    let layers: Vec<&Settings> = user.iter().chain(&systems).collect();

    let rights = &agent.rights;
    let reliance = Reliance {
        asking: level(rights, &Right::Builtin(BuiltinRight::FilesWrite)) != Level::Allow,
        denies: rights
            .deny
            .iter()
            .filter(|right| matches!(right, Right::Mcp { .. }))
            .collect(),
    };
    // A server is restricted when the agent asks before or denies one of its tools. Gemini CLI
    // can't ask, and an unlisted tool gets nothing of its own, so on gemini-cli that's a deny.
    let restricts = |server: &str| {
        rights
            .ask
            .iter()
            .chain(&rights.deny)
            .any(|right| matches!(right, Right::Mcp { tool, .. } if tool == server))
    };

    for file in &layers {
        for server in file.servers().into_iter().filter(|s| restricts(s)) {
            found.push(marked_row(
                diagnostics::tool_defined_twice(NAME, name, &file.label, server),
                file.hidden,
            ));
        }
    }

    if reliance.asking {
        for file in layers.iter().filter(|f| f.auto_edit()) {
            found.push(on_agent(
                name,
                Diagnostic::error(
                    "gemini-cli/user-approval-mode",
                    marked(
                        format!(
                            "{} approves edits without asking (general.defaultApprovalMode \"auto_edit\"), which applies wherever Gemini CLI doesn't load {name}'s workspace settings",
                            file.label
                        ),
                        file.hidden,
                    ),
                )
                .with_fix("remove it there; Escadre sets the mode for each agent"),
            ));
        }
    }

    // What Gemini CLI loads through `policyPaths` isn't verified, so any value of it could undo
    // the agent's rights (plan Decision 69). This row stands for the files it lists, which are
    // then read only for an agent that relies on neither (DECISIONS 98 (b)), so no file gets a
    // second row.
    if reliance.any() {
        for file in layers.iter().filter(|f| f.sets_policy_paths()) {
            found.push(on_agent(
                name,
                Diagnostic::error(
                    "gemini-cli/policies",
                    marked(
                        format!(
                            "{} sets policyPaths, and Escadre can't tell which policies Gemini CLI loads from there, so they could undo {name}'s rules",
                            file.label
                        ),
                        file.hidden,
                    ),
                )
                .with_fix(format!(
                    "remove policyPaths there, or move {name} to a provider without it"
                )),
            ));
        }
    }

    // The policy files that apply to every agent and hold nothing that can undo its rights.
    let mut other_policies = Vec::new();
    for file in policy_files(ctx, w, &user_dir, user.as_ref(), &systems, reliance.any())? {
        let read = (!file.unlisted).then(|| fs.read(&file.path));
        let findings = match read {
            Some(Ok(None)) => continue,
            Some(Ok(Some(text))) if reliance.any() => policies::check(&text, &reliance),
            // A file or a directory that can't be read could hold any rule (DECISIONS 98 (d)).
            None | Some(Err(_)) if reliance.any() => vec![Finding::Unopened],
            _ => Vec::new(),
        };
        if findings.is_empty() {
            if !file.workspace {
                other_policies.push(file);
            }
            continue;
        }
        for finding in findings {
            found.push(policy(name, &file, finding));
        }
    }

    // The extension manifest isn't verified, so any installed extension blocks.
    let extensions_dir = join(&user_dir, "extensions");
    let installed = if reliance.any() {
        folders(fs, &extensions_dir)?
    } else {
        Vec::new()
    };
    if !installed.is_empty() {
        found.push(on_agent(
            name,
            Diagnostic::error(
                "gemini-cli/extensions",
                format!(
                    "{} holds extensions ({}), and their servers and policies can undo {name}'s rules in ways Escadre can't check",
                    shown(ctx, &extensions_dir),
                    installed.join(", ")
                ),
            )
            .with_fix(format!(
                "uninstall them, or move {name} to a provider without them"
            )),
        ));
    }

    if let Some(user) = &user {
        let others: Vec<&str> = user
            .servers()
            .into_iter()
            .filter(|s| !restricts(s))
            .collect();
        if !others.is_empty() {
            found.push(on_agent(
                name,
                Diagnostic::warning(
                    "gemini-cli/user-tools",
                    // Names from your file: one that looks like a secret is left out (R13).
                    format!(
                        "your user settings also load MCP servers{}",
                        listed(&others)
                    ),
                )
                .with_fix(format!(
                    "remove them from {}, or add them to escadre.yaml",
                    shown(ctx, &user.path)
                )),
            ));
        }
    }

    let system_files = systems.iter().map(|f| (f.label.clone(), f.hidden));
    let policy_files = other_policies.iter().map(|f| (f.label.clone(), f.hidden));
    for (label, hidden) in system_files.chain(policy_files) {
        found.push(on_agent(
            name,
            Diagnostic::warning(
                "gemini-cli/system-settings",
                marked(
                    format!("{label} applies to every agent on this machine"),
                    hidden,
                ),
            )
            .with_fix("review it with whoever manages this machine"),
        ));
    }

    if non_empty(fs, &user_dir, "GEMINI.md")? {
        found.push(on_agent(
            name,
            Diagnostic::warning(
                "gemini-cli/user-instructions",
                format!(
                    "{} adds instructions to every agent on this machine",
                    shown(ctx, &join(&user_dir, "GEMINI.md"))
                ),
            )
            .with_fix("empty it, or move its content into a role file"),
        ));
    }

    for dir in ancestors(w) {
        if holds_file(fs, &dir, "GEMINI.md")? {
            found.push(on_agent(
                name,
                Diagnostic::warning(
                    "gemini-cli/parent-instructions",
                    format!(
                        "{} also gives {name} instructions",
                        shown(ctx, &join(&dir, "GEMINI.md"))
                    ),
                )
                .with_fix(format!(
                    "move it, or move {name}'s workspace out of {}",
                    shown(ctx, &dir)
                )),
            ));
        }
    }

    let skill_dirs: [(String, &[SkillSpec]); 4] = [
        (join(w, ".agents/skills"), &agent.skills),
        (join(w, ".gemini/skills"), &[]),
        (join(&user_dir, "skills"), &[]),
        (join(&ctx.home, ".agents/skills"), &[]),
    ];
    let mut checked: Vec<&str> = Vec::new();
    for (dir, written) in &skill_dirs {
        // A workspace in your home shares its skill folders with your user ones.
        if checked.contains(&dir.as_str()) {
            continue;
        }
        checked.push(dir);
        found.extend(other_skills(
            "gemini-cli/other-skills",
            ctx,
            agent,
            dir,
            written,
        )?);
    }

    if first_apply(ctx) {
        found.push(diagnostics::experimental(
            NAME,
            name,
            "workspace settings in folders it hasn't trusted",
            &format!(
                "after apply, run gemini in {}, trust the folder if it asks, and check /settings",
                shown(ctx, w)
            ),
            agent_path(name, &[]),
        ));
    }
    // Hidden labels can make two rows the same; each shows once (DECISIONS 98 (e)).
    let mut rows: Vec<Diagnostic> = Vec::new();
    for row in found {
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    Ok(rows)
}

fn on_agent(agent: &str, diagnostic: Diagnostic) -> Diagnostic {
    diagnostic
        .with_agent(agent)
        .with_path(agent_path(agent, &[]))
}

/// The settings file at `path`, when it exists, with `gemini-cli/unreadable` when it doesn't
/// parse. A file state records for the agent is its own workspace settings (a workspace in your
/// home), never another layer.
fn settings(
    ctx: &ProviderContext,
    agent: &str,
    path: &str,
    hidden: bool,
    found: &mut Vec<Diagnostic>,
) -> Result<Option<Settings>> {
    if is_recorded(ctx, path) {
        return Ok(None);
    }
    let Some(text) = ctx.fs.read(path)? else {
        return Ok(None);
    };
    let label = match hidden {
        true => HIDDEN_SETTINGS.to_string(),
        false => shown(ctx, path),
    };
    let value = match parse(&text) {
        Ok(value) => Some(value),
        Err((line, column)) => {
            found.push(marked_row(
                diagnostics::unreadable(NAME, agent, &label, line, column),
                hidden,
            ));
            None
        }
    };
    Ok(Some(Settings {
        path: path.to_string(),
        label,
        hidden,
        value,
    }))
}

/// A settings file, read as JSON5 so comments and trailing commas don't skip its checks. Blank
/// text holds nothing. The error is a 1-based line and column, never the parser's message,
/// which quotes the file.
fn parse(text: &str) -> std::result::Result<Value, (usize, usize)> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Map::new()));
    }
    json5::from_str(text).map_err(|e| match e.position() {
        Some(at) => (at.line + 1, at.column + 1),
        // Every json5 error carries a position; fall back to the end of the text.
        None => {
            let last = text.rsplit('\n').next().unwrap_or_default();
            (text.matches('\n').count() + 1, last.chars().count() + 1)
        }
    })
}

/// The policy files Gemini CLI may load, each once: the `.toml` files of `U/policies/`, then of
/// each admin directory, then each `adminPolicyPaths` entry of the system settings, then, when
/// the agent relies on neither asking nor a deny, each `policyPaths` entry of the user and system
/// settings (DECISIONS 98 (b): what it loads isn't verified, so it's read like
/// `adminPolicyPaths`; an agent that relies on either already has the `policyPaths` row), then,
/// when it relies on one, `W/.gemini/policies/` (R18). Gemini CLI 0.67.0 ignores
/// workspace policies (issue #18186), so reading them can only add errors, and fails closed once
/// it loads them again.
fn policy_files(
    ctx: &ProviderContext,
    w: &str,
    user_dir: &str,
    user: Option<&Settings>,
    systems: &[Settings],
    relies: bool,
) -> Result<Vec<PolicyFile>> {
    // Each source with the label of a path that isn't shown, and whether it's the workspace's.
    let mut sources: Vec<(String, Option<String>, bool)> =
        vec![(join(user_dir, "policies"), None, false)];
    sources.extend(ADMIN_POLICIES.iter().map(|p| (system(ctx, p), None, false)));
    let policy_paths = user.into_iter().chain(systems).filter(|_| !relies);
    let listed = systems
        .iter()
        .map(|file| ("adminPolicyPaths", file))
        .chain(policy_paths.map(|file| ("policyPaths", file)));
    for (key, file) in listed {
        for entry in file.paths(key) {
            if entry.is_empty() {
                continue;
            }
            // The entry is text from that file (R13).
            let hidden = looks_secret(entry)
                .then(|| format!("a policy file from the {key} of {}", file.label));
            for path in entry_paths(ctx, w, entry) {
                sources.push((path, hidden.clone(), false));
            }
        }
    }
    if relies {
        sources.push((join(w, ".gemini/policies"), None, true));
    }
    let mut files: Vec<PolicyFile> = Vec::new();
    for (source, hidden, workspace) in sources {
        // A listing that fails is a row, and its error, which quotes the path, never prints.
        let (paths, unlisted) = match policies::files(ctx.fs, &source) {
            Ok(paths) => (paths, false),
            Err(_) => (vec![source], true),
        };
        for path in paths {
            if files.iter().any(|file| file.path == path) {
                continue;
            }
            files.push(PolicyFile {
                label: hidden.clone().unwrap_or_else(|| shown(ctx, &path)),
                hidden: hidden.is_some(),
                path,
                workspace,
                unlisted,
            });
        }
    }
    Ok(files)
}

/// The paths an `adminPolicyPaths` or `policyPaths` entry may stand for: a relative path is
/// relative to `W`, where `gemini` runs, and an absolute path is a system path, under the system
/// root. Whether Gemini CLI expands `~` there isn't verified, so `~` gives both your home and
/// the literal path under `W` (DECISIONS 98 (c)).
fn entry_paths(ctx: &ProviderContext, w: &str, entry: &str) -> Vec<String> {
    if entry == "~" || entry.starts_with("~/") {
        vec![
            format!("{}{}", ctx.home.trim_end_matches('/'), &entry[1..]),
            join(w, entry),
        ]
    } else if entry.starts_with('/') {
        vec![system(ctx, entry)]
    } else {
        vec![join(w, entry)]
    }
}

/// The `gemini-cli/policies` error for one finding in `file`.
fn policy(agent: &str, file: &PolicyFile, finding: Finding) -> Diagnostic {
    let label = &file.label;
    let ranks = "and policies rank above what Escadre writes";
    let (message, fix) = match finding {
        Finding::Edits { tool, also_denies } => (
            file.says(format!(
                "{label} allows {tool}, {ranks}, so {agent} may edit without asking"
            )),
            // Allowing files.write wouldn't settle the deny the rule also undoes.
            if also_denies {
                "remove that rule"
            } else {
                "remove that rule, or allow files.write in escadre.yaml"
            },
        ),
        // The server's name is text from the policy file (R13).
        Finding::Tools {
            target: Target::Server(server),
            ..
        } if looks_secret(&server) => (
            format!(
                "{label} allows a server's tools, {ranks}, so {agent} may use the tools it denies on that server {NOT_SHOWN}"
            ),
            "remove that rule",
        ),
        Finding::Tools { target, rights } => {
            let target = match target {
                Target::EveryTool => "every tool".to_string(),
                Target::Wildcard => "the tools a wildcard matches".to_string(),
                Target::McpNames => "MCP tools by their mcp_ names".to_string(),
                Target::EveryServer => "every MCP server's tools".to_string(),
                Target::Server(server) => format!("{server}'s tools"),
            };
            (
                file.says(format!(
                    "{label} allows {target}, {ranks}, so {agent} may use {rights}"
                )),
                "remove that rule",
            )
        }
        Finding::Unreadable { line, column } => (
            file.says(format!(
                "can't read {label}: line {line}, column {column}, and a policy there could undo {agent}'s rules"
            )),
            "fix that line, then rerun",
        ),
        Finding::Unopened => (
            file.says(format!(
                "can't read {label}, and a policy there could undo {agent}'s rules"
            )),
            "make it readable, then rerun escadre plan",
        ),
    };
    on_agent(
        agent,
        Diagnostic::error("gemini-cli/policies", message).with_fix(fix),
    )
}

/// The folders (directories and symlinks) in `dir`, by name.
fn folders(fs: &dyn FileSystem, dir: &str) -> Result<Vec<String>> {
    Ok(fs
        .entries(dir)?
        .unwrap_or_default()
        .into_iter()
        .filter(|e| matches!(e.kind, EntryKind::Dir | EntryKind::Symlink))
        .map(|e| e.name)
        .collect())
}

/// Whether `dir` holds a file (or symlink) named exactly `name`.
fn holds_file(fs: &dyn FileSystem, dir: &str, name: &str) -> Result<bool> {
    Ok(fs
        .entries(dir)?
        .unwrap_or_default()
        .iter()
        .any(|e| e.name == name && matches!(e.kind, EntryKind::File | EntryKind::Symlink)))
}
