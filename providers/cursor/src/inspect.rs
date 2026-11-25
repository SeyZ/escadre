//! A read-only look at what Cursor's CLI loads besides the agent's files in `W` (M8 spec §5.8,
//! §2.5): your CLI configs `L`, your MCP servers, hooks, a `.cursor/cli.json` above `W`, rules
//! and other skills. Escadre writes an `ask` as no rule, which asks only in allowlist mode, and
//! how your allow rules merge with the workspace's deny rules isn't documented, so anything that
//! can let such a call run without asking, or override such a deny, is an error. A file it can't
//! read or parse counts as one that could. Reads go through `ctx.fs` only; nothing is written.
//!
//! Not read: `~/.cursor/sandbox.json` (its shape isn't documented, and it governs the sandbox,
//! not approval), and what `CURSOR_CONFIG_DIR` may hold besides `cli-config.json` and
//! `hooks.json`.

use escadre_provider::kit::diagnostics::{self, agent_path};
use escadre_provider::kit::import::{NOT_SHOWN, listed, looks_secret, quoted};
use escadre_provider::kit::inspect::{is_recorded, other_skills};
use escadre_provider::kit::paths::{self, HomeVar, ancestors, join, shown, up_to};
use escadre_provider::kit::rights::{Level, text, unlisted};
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, EntryKind, ProviderContext, Result, Right, ToolSpec,
};
use serde_json::Value;

use crate::NAME;
use crate::rights::{rules, server_level, writes_deny};

/// The fix of every row for something `inspect` couldn't open.
const READABLE: &str = "make it readable, then rerun escadre plan";

/// §5.8's rows in its table's order, after a `cursor/relative-home` warning for each home
/// variable that isn't absolute. Identical rows show once.
pub fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
    // Without a workspace, `check` has already failed with `cursor/needs-workspace`.
    let Some(w) = agent.workspace.as_deref() else {
        return Ok(Vec::new());
    };
    let w = w.trim_end_matches('/');
    let name = agent.name.as_str();
    let relied = relies_on_asking(agent);
    let denied: Vec<Right> = agent
        .rights
        .deny
        .iter()
        .filter(|right| writes_deny(right))
        .cloned()
        .collect();
    let restricted = !relied.is_empty() || !denied.is_empty();
    let mut found = Vec::new();

    let places = places(ctx, name, w, &mut found);
    let configs: Vec<Config> = places
        .configs
        .iter()
        .filter_map(|file| Config::read(ctx, file))
        .collect();
    // `L` always ends with `~/.cursor/cli-config.json`.
    if let Some(last) = places.configs.last() {
        found.extend(approval_mode(name, &configs, last, &relied));
    }
    found.extend(user_rights(name, &configs, &relied, &denied));
    found.extend(hooks(ctx, name, w, &places.hooks, &relied, &denied));
    found.extend(sandbox_shell(name, &configs, &relied));
    found.extend(project_root(ctx, agent, w, restricted));
    found.extend(editor_ignores_rights(agent));
    found.extend(user_tools(ctx, name));
    found.extend(workspace_instructions(ctx, name, w));
    // The skills page's locations, compatibility folders included, but Escadre's own
    // `.cursor/skills`.
    let skills = [
        join(w, ".agents/skills"),
        join(w, ".claude/skills"),
        join(w, ".codex/skills"),
        join(&ctx.home, ".cursor/skills"),
        join(&ctx.home, ".agents/skills"),
        join(&ctx.home, ".claude/skills"),
        join(&ctx.home, ".codex/skills"),
    ];
    for dir in skills {
        match other_skills(&format!("{NAME}/other-skills"), ctx, agent, &dir, &[]) {
            Ok(row) => found.extend(row),
            Err(_) => found.push(can_t_list(ctx, name, &dir)),
        }
    }
    let mut unique: Vec<Diagnostic> = Vec::new();
    for row in found {
        if !unique.contains(&row) {
            unique.push(row);
        }
    }
    Ok(unique)
}

/// What the agent relies on asking for (§5.8): every right at `ask`, and `shell`, `files.write`,
/// `web.fetch`, `web.search` and each `<tool>.*` left unlisted, all written as no rule.
/// Built-ins first, in their order, then the asked MCP rights in `ask` order, then the unlisted
/// servers in tool order.
fn relies_on_asking(agent: &AgentSpec) -> Vec<Right> {
    let rights = &agent.rights;
    let unlisted = unlisted(agent);
    let builtins = BuiltinRight::ALL
        .into_iter()
        .map(Right::Builtin)
        .filter(|right| {
            rights.ask.contains(right)
                || (unlisted.contains(right) && *right != Right::Builtin(BuiltinRight::FilesRead))
        });
    let is_mcp = |right: &&Right| matches!(right, Right::Mcp { .. });
    let asked = rights.ask.iter().filter(is_mcp).cloned();
    let servers = unlisted.iter().filter(is_mcp).cloned();
    builtins.chain(asked).chain(servers).collect()
}

/// A file a row names: as `kit::paths::shown` gives it or, when that looks like a secret (a path
/// from a home variable), by what it is, with `hidden` set so the row ends with [`NOT_SHOWN`].
#[derive(Clone)]
struct Named {
    path: String,
    label: String,
    hidden: bool,
    /// A `~` in a home variable read literally, against `W`: it can add errors, never satisfy a
    /// row.
    literal: bool,
}

impl Named {
    /// `message`, with [`NOT_SHOWN`] at its end when this file or a text it quotes is hidden.
    fn says(&self, message: String, quote_hidden: bool) -> String {
        match self.hidden || quote_hidden {
            true => format!("{message} {NOT_SHOWN}"),
            false => message,
        }
    }
}

/// The files of `L` (§5.1) and the `hooks.json` in `CURSOR_CONFIG_DIR`.
struct Places {
    configs: Vec<Named>,
    hooks: Vec<Named>,
}

/// `L`: `$CURSOR_CONFIG_DIR/cli-config.json`, `$XDG_CONFIG_HOME/cursor/cli-config.json` and
/// `~/.cursor/cli-config.json`, in that order and each once. A variable that isn't absolute adds
/// nothing and warns `cursor/relative-home`. One that starts with `~` is read against your home
/// and, since whether cursor expands it isn't documented, also as the folder `~` in `W`, where
/// cursor runs.
fn places(ctx: &ProviderContext, agent: &str, w: &str, found: &mut Vec<Diagnostic>) -> Places {
    let mut configs: Vec<Named> = Vec::new();
    let mut hooks: Vec<Named> = Vec::new();
    for (var, below) in [("CURSOR_CONFIG_DIR", ""), ("XDG_CONFIG_HOME", "cursor/")] {
        let dir = match paths::home_var(ctx, var) {
            HomeVar::Unset => continue,
            HomeVar::Relative => {
                found.push(diagnostics::relative_home(NAME, agent, var));
                continue;
            }
            HomeVar::Path(dir) => dir,
        };
        let raw = ctx.env.get(var).map_or("", |value| value.trim());
        let mut dirs = vec![(dir, false)];
        if raw == "~" || raw.starts_with("~/") {
            dirs.push((join(w, raw.trim_end_matches('/')), true));
        }
        for (dir, literal) in dirs {
            let hidden = looks_secret(&shown(ctx, &dir));
            let named = |file: &str| {
                let path = join(&dir, file);
                let label = match (hidden, literal) {
                    (false, _) => shown(ctx, &path),
                    (true, false) => format!("the {file} in {var}"),
                    (true, true) => format!("the {file} in {var}, read in {agent}'s workspace"),
                };
                Named {
                    path,
                    label,
                    hidden,
                    literal,
                }
            };
            configs.push(named(&format!("{below}cli-config.json")));
            if below.is_empty() {
                hooks.push(named("hooks.json"));
            }
        }
    }
    let home = join(&ctx.home, ".cursor/cli-config.json");
    configs.push(Named {
        label: shown(ctx, &home),
        path: home,
        hidden: false,
        literal: false,
    });
    let mut unique: Vec<Named> = Vec::new();
    for file in configs {
        if !unique.iter().any(|seen| seen.path == file.path) {
            unique.push(file);
        }
    }
    Places {
        configs: unique,
        hooks,
    }
}

/// Why a file of `L` can't be checked.
enum Unread {
    /// It doesn't parse there (line, column).
    At(usize, usize),
    /// Reading it failed.
    Failed,
    /// It parses, but not to a JSON object.
    NotObject,
}

impl Unread {
    fn reason(&self, file: &str) -> String {
        match self {
            Unread::At(line, column) => format!("can't read {file}: line {line}, column {column}"),
            Unread::Failed => format!("can't read {file}"),
            Unread::NotObject => format!("{file} isn't a JSON object"),
        }
    }

    fn fix(&self) -> &'static str {
        match self {
            Unread::At(..) => "fix that line, then rerun",
            Unread::Failed => READABLE,
            Unread::NotObject => "make it a JSON object, then rerun",
        }
    }
}

/// A file of `L` that exists, and what it holds.
struct Config<'a> {
    file: &'a Named,
    parsed: std::result::Result<Value, Unread>,
}

impl<'a> Config<'a> {
    /// Cursor's CLI config is plain JSON: "Comments aren't allowed". `None` when it doesn't exist.
    fn read(ctx: &ProviderContext, file: &'a Named) -> Option<Config<'a>> {
        let parsed = match ctx.fs.read(&file.path) {
            Ok(None) => return None,
            Err(_) => Err(Unread::Failed),
            Ok(Some(text)) => match serde_json::from_str::<Value>(&text) {
                Ok(value) if value.is_object() => Ok(value),
                Ok(_) => Err(Unread::NotObject),
                Err(e) => Err(Unread::At(e.line(), e.column())),
            },
        };
        Some(Config { file, parsed })
    }

    /// Whether it sets `approvalMode` to `"allowlist"`; `None` when it doesn't set it. A file it
    /// can't check sets it to something else.
    fn allowlist(&self) -> Option<bool> {
        match &self.parsed {
            Ok(value) => value.get("approvalMode").map(|mode| mode == "allowlist"),
            Err(_) => Some(false),
        }
    }

    /// Whether it may turn the sandbox on: `sandbox.mode` set to any value, a `sandbox` that
    /// isn't an object, or the dotted key. A file it can't check does.
    fn sets_sandbox_mode(&self) -> bool {
        match &self.parsed {
            Ok(value) => {
                value.get("sandbox.mode").is_some()
                    || match value.get("sandbox") {
                        Some(Value::Object(sandbox)) => sandbox.contains_key("mode"),
                        Some(_) => true,
                        None => false,
                    }
            }
            Err(_) => true,
        }
    }
}

/// `cursor/approval-mode`: the first file of `L` that sets another mode, or the last candidate
/// when none sets one, while the agent relies on asking. A file read through a literal `~`
/// never satisfies it alone.
fn approval_mode(
    agent: &str,
    configs: &[Config],
    last: &Named,
    relied: &[Right],
) -> Option<Diagnostic> {
    if relied.is_empty() {
        return None;
    }
    let file = match configs.iter().find(|c| c.allowlist() == Some(false)) {
        Some(config) => config.file,
        None if configs
            .iter()
            .any(|c| !c.file.literal && c.allowlist() == Some(true)) =>
        {
            return None;
        }
        None => last,
    };
    let label = &file.label;
    Some(error(
        agent,
        "approval-mode",
        file.says(
            format!(
                "cursor asks before {} only in allowlist mode, and {label} doesn't set approvalMode to \"allowlist\"",
                listed_rights(relied)
            ),
            false,
        ),
        format!(
            "set \"approvalMode\": \"allowlist\" in {label}, or allow or deny those rights in escadre.yaml"
        ),
    ))
}

/// An allow entry of `L`, as the file holds it.
#[derive(PartialEq)]
enum Entry {
    Text(String),
    /// Not a JSON string: never shown, and a kind Escadre doesn't know.
    NotString(Value),
}

impl Entry {
    /// How a row names it, and whether it hid it.
    fn shown(&self) -> (&str, bool) {
        match self {
            Entry::Text(text) => match quoted(text) {
                Some(text) => (text, false),
                None => ("an entry", true),
            },
            Entry::NotString(_) => ("an entry that isn't a string", false),
        }
    }
}

/// What a file's `permissions` is when it isn't what the docs show.
enum BadShape {
    /// `permissions` isn't an object.
    Permissions,
    /// `permissions.allow` isn't a list.
    Allow,
}

/// `permissions.allow`, in file order and each once.
fn allow_entries(value: &Value) -> std::result::Result<Vec<Entry>, BadShape> {
    let listed = match value.get("permissions") {
        None => return Ok(Vec::new()),
        Some(Value::Object(permissions)) => match permissions.get("allow") {
            None => return Ok(Vec::new()),
            Some(Value::Array(listed)) => listed,
            Some(_) => return Err(BadShape::Allow),
        },
        Some(_) => return Err(BadShape::Permissions),
    };
    let mut entries: Vec<Entry> = Vec::new();
    for entry in listed {
        let entry = match entry {
            Value::String(text) => Entry::Text(text.clone()),
            other => Entry::NotString(other.clone()),
        };
        if !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    Ok(entries)
}

/// `cursor/user-rights`, file by file: an error per allow entry of `L` that can match a right
/// the agent relies on asking for, or one it denies (DECISIONS 101), then a warning per file for
/// its other entries. A file it can't check could allow anything: an error while the agent
/// relies on asking or a deny, else `cursor/unreadable`. Errors before warnings.
fn user_rights(
    agent: &str,
    configs: &[Config],
    relied: &[Right],
    denied: &[Right],
) -> Vec<Diagnostic> {
    let restricted = !relied.is_empty() || !denied.is_empty();
    let mut errors = Vec::new();
    let mut warnings = Vec::new();
    for config in configs {
        let file = config.file;
        let label = file.label.as_str();
        let value = match &config.parsed {
            Ok(value) => value,
            Err(unread) if restricted => {
                errors.push(error(
                    agent,
                    "user-rights",
                    file.says(
                        format!(
                            "{}, so Escadre can't tell what it lets {agent} run",
                            unread.reason(label)
                        ),
                        false,
                    ),
                    unread.fix(),
                ));
                continue;
            }
            Err(unread) => {
                warnings.push(warning(
                    agent,
                    "unreadable",
                    file.says(
                        format!("{}, so Escadre skipped its checks", unread.reason(label)),
                        false,
                    ),
                    unread.fix(),
                ));
                continue;
            }
        };
        let entries = match allow_entries(value) {
            Ok(entries) => entries,
            Err(shape) => {
                let (what, fix) = match shape {
                    BadShape::Allow => (
                        "a permissions.allow that isn't a list",
                        "make permissions.allow a list of rules, then rerun",
                    ),
                    BadShape::Permissions => (
                        "a permissions setting that isn't an object",
                        "make permissions an object with an allow list, then rerun",
                    ),
                };
                if restricted {
                    errors.push(error(
                        agent,
                        "user-rights",
                        file.says(
                            format!(
                                "{label} has {what}, so Escadre can't tell what it lets {agent} run"
                            ),
                            false,
                        ),
                        fix,
                    ));
                }
                continue;
            }
        };
        let mut others: Vec<&str> = Vec::new();
        let mut others_hidden = false;
        for entry in &entries {
            let (shown, hidden) = entry.shown();
            let kind = match entry {
                Entry::Text(text) => kind(text),
                Entry::NotString(_) => Kind::Other,
            };
            let mut matched = false;
            if let Some(found) = asked(&kind, relied) {
                let what = if hidden { found.hidden } else { found.what };
                errors.push(error(
                    agent,
                    "user-rights",
                    file.says(
                        format!(
                            "your Cursor CLI config allows {shown}, so {agent} {what} without asking"
                        ),
                        hidden,
                    ),
                    format!(
                        "remove it from {label}, or allow {} in escadre.yaml",
                        listed_rights(&found.rights)
                    ),
                ));
                matched = true;
            }
            let overridden = overrides(&kind, denied);
            if !overridden.is_empty() {
                errors.push(error(
                    agent,
                    "user-rights",
                    file.says(
                        format!(
                            "your Cursor CLI config allows {shown}, and cursor may let it override {agent}'s deny of {}",
                            listed_rights(&overridden)
                        ),
                        hidden,
                    ),
                    format!("remove it from {label}"),
                ));
                matched = true;
            }
            if !matched && matches!(kind, Kind::Other) && restricted {
                errors.push(error(
                    agent,
                    "user-rights",
                    file.says(
                        format!(
                            "your Cursor CLI config allows {shown}, and Escadre can't tell what that lets {agent} run"
                        ),
                        hidden,
                    ),
                    format!("remove it from {label}"),
                ));
                matched = true;
            }
            if !matched {
                match hidden {
                    true => others_hidden = true,
                    false if !others.contains(&shown) => others.push(shown),
                    false => {}
                }
            }
        }
        if !others.is_empty() || others_hidden {
            let message = match others.is_empty() {
                true => "your Cursor CLI config also allows other entries".to_string(),
                false => format!("your Cursor CLI config also allows: {}", others.join(", ")),
            };
            warnings.push(warning(
                agent,
                "user-rights",
                file.says(message, others_hidden),
                format!("remove them from {label}, or deny them in escadre.yaml"),
            ));
        }
    }
    errors.extend(warnings);
    errors
}

/// The kinds of allow entry the permissions page documents.
enum Kind<'a> {
    Shell(&'a str),
    Read,
    Write(&'a str),
    WebFetch(&'a str),
    Mcp { server: &'a str, name: &'a str },
    Other,
}

/// `Kind(inner)`, kinds compared bytewise; `Mcp` needs a `:`.
fn kind(entry: &str) -> Kind<'_> {
    let Some((kind, inner)) = entry
        .split_once('(')
        .and_then(|(kind, rest)| Some((kind, rest.strip_suffix(')')?)))
    else {
        return Kind::Other;
    };
    match kind {
        "Shell" => Kind::Shell(inner),
        "Read" => Kind::Read,
        "Write" => Kind::Write(inner),
        "WebFetch" => Kind::WebFetch(inner),
        "Mcp" => match inner.split_once(':') {
            Some((server, name)) => Kind::Mcp { server, name },
            None => Kind::Other,
        },
        _ => Kind::Other,
    }
}

/// What an allow entry lets run without asking: as a row says it quoting the entry, as it says
/// it when the entry is hidden, and the relied rights it can match.
struct Asked {
    what: String,
    hidden: String,
    rights: Vec<Right>,
}

/// The relied rights an entry can match (§5.8): `Shell(…)` for `shell`, `Write(…)` for
/// `files.write`, `WebFetch(…)` for `web.fetch`, `Mcp(s:t)` for the MCP rights whose server `s`
/// matches and whose tool `t` matches. `Read(…)` never can: an unlisted `files.read` is allowed.
fn asked(kind: &Kind, relied: &[Right]) -> Option<Asked> {
    let builtin = |right: BuiltinRight, what: String, hidden: &str| {
        let right = Right::Builtin(right);
        relied.contains(&right).then(|| Asked {
            what,
            hidden: hidden.into(),
            rights: vec![right],
        })
    };
    match kind {
        Kind::Shell(pattern) => builtin(
            BuiltinRight::Shell,
            format!("runs {} commands", command(pattern)),
            "runs shell commands",
        ),
        Kind::Write(pattern) => builtin(
            BuiltinRight::FilesWrite,
            format!("writes {pattern}"),
            "writes files",
        ),
        Kind::WebFetch(pattern) => builtin(
            BuiltinRight::WebFetch,
            format!("fetches {pattern}"),
            "fetches web pages",
        ),
        Kind::Mcp { server, name } => {
            let on = covered(server, name, relied);
            // The entry on each of those servers: `Mcp(*:search)` runs `github.search`, ….
            let mut tools: Vec<&str> = Vec::new();
            for right in &on {
                if let Right::Mcp { tool, .. } = right
                    && !tools.contains(&tool.as_str())
                {
                    tools.push(tool);
                }
            }
            if tools.is_empty() {
                return None;
            }
            let runs: Vec<String> = tools.iter().map(|tool| format!("{tool}.{name}")).collect();
            Some(Asked {
                what: format!("runs {}", runs.join(", ")),
                hidden: format!("runs tools on {}", tools.join(", ")),
                rights: on,
            })
        }
        Kind::Read | Kind::Other => None,
    }
}

/// The denied rights `cli.json` writes that an entry can match (DECISIONS 101): `WebFetch(…)`
/// for `web.fetch` (any domain covers part of every domain), `Mcp(s:t)` for the denied MCP
/// rights it matches.
fn overrides(kind: &Kind, denied: &[Right]) -> Vec<Right> {
    match kind {
        Kind::WebFetch(_) => {
            let fetch = Right::Builtin(BuiltinRight::WebFetch);
            match denied.contains(&fetch) {
                true => vec![fetch],
                false => Vec::new(),
            }
        }
        Kind::Mcp { server, name } => covered(server, name, denied),
        _ => Vec::new(),
    }
}

/// The MCP rights of `rights` that `Mcp(server:name)` matches: the server by glob, then any tool
/// of a `<tool>.*` or the tool by glob. Glob forms the docs don't show match everything.
fn covered(server: &str, name: &str, rights: &[Right]) -> Vec<Right> {
    rights
        .iter()
        .filter(|right| match right {
            Right::Mcp { tool, name: n } => {
                matches_glob(server, tool) && (n == "*" || matches_glob(name, n))
            }
            Right::Builtin(_) => false,
        })
        .cloned()
        .collect()
}

/// Whether `pattern` can match `text`. "Globs support `**`, `*`, and `?`"; whether names compare
/// by case isn't documented, so case is ignored, and a pattern with any other glob syntax
/// (`[…]`, `{…}`, `\`) matches everything.
fn matches_glob(pattern: &str, text: &str) -> bool {
    if pattern.contains(['[', ']', '{', '}', '\\']) {
        return true;
    }
    let p = pattern.to_ascii_lowercase().into_bytes();
    let t = text.to_ascii_lowercase().into_bytes();
    // The usual linear wildcard match: on a mismatch, retry from the last `*`.
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < t.len() {
        if i < p.len() && (p[i] == b'?' || p[i] == t[j]) {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == b'*' {
            star = Some((i, j));
            i += 1;
        } else if let Some((at, from)) = star {
            i = at + 1;
            j = from + 1;
            star = Some((at, from + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == b'*')
}

/// The command a `Shell(…)` pattern names (`git` for `git`, `curl` for `curl:*`), or `shell`
/// when it's a glob.
fn command(pattern: &str) -> &str {
    let base = pattern.split(':').next().unwrap_or_default();
    if base.is_empty() || base.contains(['*', '?']) {
        "shell"
    } else {
        base
    }
}

/// `cursor/hooks` for each `hooks.json` that exists, user (and `CURSOR_CONFIG_DIR`'s), enterprise
/// (under the system root), then workspace, while the agent relies on asking or `cli.json` holds
/// a deny rule, since how a hook's allow meets a deny isn't documented (DECISIONS 102). One row
/// per file, the asking form first; one it can't check is a row too.
fn hooks(
    ctx: &ProviderContext,
    agent: &str,
    w: &str,
    config_dir: &[Named],
    relied: &[Right],
    denied: &[Right],
) -> Vec<Diagnostic> {
    if relied.is_empty() && denied.is_empty() {
        return Vec::new();
    }
    let (what, fix) = match relied.is_empty() {
        false => (
            format!("can approve what {agent} would otherwise ask you about"),
            "remove it, or allow or deny those rights in escadre.yaml",
        ),
        true => (format!("may approve what {agent} denies"), "remove it"),
    };
    let plain = |path: String| Named {
        label: shown(ctx, &path),
        path,
        hidden: false,
        literal: false,
    };
    let mut files = vec![plain(join(&ctx.home, ".cursor/hooks.json"))];
    files.extend(config_dir.iter().cloned());
    files.push(plain(paths::system(ctx, "/etc/cursor/hooks.json")));
    files.push(plain(paths::system(
        ctx,
        "/Library/Application Support/Cursor/hooks.json",
    )));
    files.push(plain(join(w, ".cursor/hooks.json")));
    let mut seen: Vec<String> = Vec::new();
    let mut found = Vec::new();
    for file in &files {
        if seen.contains(&file.path) {
            continue;
        }
        seen.push(file.path.clone());
        let label = &file.label;
        let (message, fix) = match ctx.fs.exists(&file.path) {
            Ok(false) => continue,
            Ok(true) => (format!("{label} runs hooks that {what}"), fix),
            Err(_) => (
                format!("can't check {label}, and hooks there {what}"),
                READABLE,
            ),
        };
        found.push(error(agent, "hooks", file.says(message, false), fix));
    }
    found
}

/// `cursor/sandbox-shell` for each file of `L` that may turn the sandbox on, while `shell`
/// relies on asking.
fn sandbox_shell(agent: &str, configs: &[Config], relied: &[Right]) -> Vec<Diagnostic> {
    if !relied.contains(&Right::Builtin(BuiltinRight::Shell)) {
        return Vec::new();
    }
    configs
        .iter()
        .filter(|config| config.sets_sandbox_mode())
        .map(|config| {
            error(
                agent,
                "sandbox-shell",
                config.file.says(
                    format!(
                        "{} turns on cursor's sandbox (sandbox.mode), and whether allowlist mode then runs shell commands without asking isn't verified",
                        config.file.label
                    ),
                    false,
                ),
                "remove sandbox.mode there, or allow shell in escadre.yaml",
            )
        })
        .collect()
}

/// `cursor/project-root`, when the repository root `R` is an ancestor of `W`: one row when
/// `cli.json` holds a deny rule, then, for each folder between `W` and `R`, one for its
/// `.cursor/cli.json` and one for its `.cursor/hooks.json`, which cursor may read or run for the
/// agent instead of (or with) its own, while the agent relies on asking or a deny. A `.git` it
/// can't check above `W` is a row too.
fn project_root(
    ctx: &ProviderContext,
    agent: &AgentSpec,
    w: &str,
    restricted: bool,
) -> Vec<Diagnostic> {
    if !restricted {
        return Vec::new();
    }
    let name = agent.name.as_str();
    // Whether `cli.json` holds a deny rule, as `rights::cli_json` writes it.
    let denies = !rules(&agent.rights.deny, true).is_empty();
    let mut found = Vec::new();
    let mut root = None;
    for dir in std::iter::once(w.to_string()).chain(ancestors(w)) {
        let git = join(&dir, ".git");
        match ctx.fs.exists(&git) {
            Ok(true) => {
                root = Some(dir);
                break;
            }
            Ok(false) => {}
            // `W`'s own `.git` it can't check: look further up, which can only add rows.
            Err(_) if dir != w => {
                let consequence = match denies {
                    true => format!(
                        "could make cursor read .cursor/cli.json from there instead, which would drop {name}'s deny rules"
                    ),
                    false => format!(
                        "could make cursor read .cursor/cli.json and hooks.json from there for {name}"
                    ),
                };
                found.push(error(
                    name,
                    "project-root",
                    format!(
                        "can't check {}, and a repository there {consequence}",
                        shown(ctx, &git)
                    ),
                    READABLE,
                ));
            }
            Err(_) => {}
        }
    }
    let Some(root) = root.filter(|root| root != w) else {
        return found;
    };
    let (inside, repository) = (shown(ctx, w), shown(ctx, &root));
    if denies {
        found.push(error(
            name,
            "project-root",
            format!(
                "{inside} is inside the repository {repository}, and cursor may read .cursor/cli.json from there instead, which would drop {name}'s deny rules"
            ),
            format!("give {name} a workspace that is its own repository root"),
        ));
    }
    for dir in up_to(w, Some(&root)) {
        let path = join(&dir, ".cursor/cli.json");
        let file = shown(ctx, &path);
        match ctx.fs.exists(&path) {
            Ok(false) => {}
            Ok(true) => found.push(error(
                name,
                "project-root",
                format!(
                    "cursor may read {file} for {name}, since {inside} is inside the repository {repository}, and Escadre doesn't check what that file allows"
                ),
                format!("remove it, or give {name} a workspace that is its own repository root"),
            )),
            Err(_) => found.push(error(
                name,
                "project-root",
                format!(
                    "can't check {file}, and cursor may read it for {name}, since {inside} is inside the repository {repository}"
                ),
                READABLE,
            )),
        }
        let path = join(&dir, ".cursor/hooks.json");
        let file = shown(ctx, &path);
        match ctx.fs.exists(&path) {
            Ok(false) => {}
            Ok(true) => found.push(error(
                name,
                "project-root",
                format!(
                    "cursor may run the hooks in {file} for {name}, since {inside} is inside the repository {repository}"
                ),
                format!("remove it, or give {name} a workspace that is its own repository root"),
            )),
            Err(_) => found.push(error(
                name,
                "project-root",
                format!(
                    "can't check {file}, and cursor may run its hooks for {name}, since {inside} is inside the repository {repository}"
                ),
                READABLE,
            )),
        }
    }
    found
}

/// `cursor/editor-ignores-rights` when `.cursor/mcp.json` is written (a server its `<tool>.*`
/// doesn't deny) and one of its tools is asked, denied or unlisted.
fn editor_ignores_rights(agent: &AgentSpec) -> Option<Diagnostic> {
    let rights = &agent.rights;
    let restricted = agent
        .tools
        .iter()
        .map(ToolSpec::name)
        .filter(|tool| server_level(rights, tool) != Level::Deny)
        .any(|tool| {
            server_level(rights, tool) != Level::Allow
                || rights
                    .ask
                    .iter()
                    .chain(&rights.deny)
                    .any(|r| matches!(r, Right::Mcp { tool: t, .. } if t == tool))
        });
    let name = agent.name.as_str();
    restricted.then(|| {
        warning(
            name,
            "editor-ignores-rights",
            format!(
                "Cursor's editor loads {name}'s MCP servers but not its rules, so they apply only to the agent command"
            ),
            format!("use {name} with agent, not in the editor"),
        )
    })
}

/// `cursor/user-tools` for the servers of `~/.cursor/mcp.json`, in file order, a name that looks
/// like a secret left out, or `cursor/unreadable` when it can't read or parse it.
fn user_tools(ctx: &ProviderContext, agent: &str) -> Option<Diagnostic> {
    let path = join(&ctx.home, ".cursor/mcp.json");
    let file = shown(ctx, &path);
    let text = match ctx.fs.read(&path) {
        Ok(text) => text?,
        Err(_) => {
            return Some(warning(
                agent,
                "unreadable",
                format!("can't read {file}, so Escadre skipped its checks"),
                READABLE,
            ));
        }
    };
    let value: Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(e) => {
            return Some(diagnostics::unreadable(
                NAME,
                agent,
                &file,
                e.line(),
                e.column(),
            ));
        }
    };
    let servers: Vec<&str> = value
        .get("mcpServers")
        .and_then(Value::as_object)
        .map(|servers| servers.keys().map(String::as_str).collect())
        .unwrap_or_default();
    if servers.is_empty() {
        return None;
    }
    Some(warning(
        agent,
        "user-tools",
        format!(
            "your user config also loads MCP servers{}",
            listed(&servers)
        ),
        format!("remove them from {file}, or add them to escadre.yaml"),
    ))
}

/// `cursor/workspace-instructions` for the `.mdc` files under `W/.cursor/rules/` and its
/// subfolders that state doesn't record, as paths relative to it, sorted, then a
/// `cursor/unreadable` row for each folder it can't list. Names come from the listing, compared
/// bytewise; symlinks aren't followed.
fn workspace_instructions(ctx: &ProviderContext, agent: &str, w: &str) -> Vec<Diagnostic> {
    let dir = join(w, ".cursor/rules");
    let prefix = format!("{dir}/");
    let mut rules = Vec::new();
    let mut unlisted = Vec::new();
    let mut folders = vec![dir.clone()];
    while let Some(folder) = folders.pop() {
        let Ok(entries) = ctx.fs.entries(&folder) else {
            unlisted.push(can_t_list(ctx, agent, &folder));
            continue;
        };
        for entry in entries.unwrap_or_default() {
            let path = join(&folder, &entry.name);
            match entry.kind {
                EntryKind::Dir => folders.push(path),
                EntryKind::File | EntryKind::Symlink
                    if entry.name.ends_with(".mdc") && !is_recorded(ctx, &path) =>
                {
                    rules.extend(path.strip_prefix(&prefix).map(str::to_string));
                }
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    if !rules.is_empty() {
        rules.sort();
        found.push(warning(
            agent,
            "workspace-instructions",
            format!(
                ".cursor/rules in {agent}'s workspace adds instructions that aren't in escadre.yaml: {}",
                rules.join(", ")
            ),
            "remove them, or move their content into the role file",
        ));
    }
    found.extend(unlisted);
    found
}

/// `cursor/unreadable` for a folder it can't list.
fn can_t_list(ctx: &ProviderContext, agent: &str, dir: &str) -> Diagnostic {
    warning(
        agent,
        "unreadable",
        format!(
            "can't list {}, so Escadre skipped its checks",
            shown(ctx, dir)
        ),
        READABLE,
    )
}

/// `a, b, c`.
fn listed_rights(rights: &[Right]) -> String {
    rights.iter().map(text).collect::<Vec<_>>().join(", ")
}

fn error(agent: &str, code: &str, message: String, fix: impl Into<String>) -> Diagnostic {
    Diagnostic::error(format!("{NAME}/{code}"), message)
        .with_fix(fix)
        .with_agent(agent)
        .with_path(agent_path(agent, &[]))
}

fn warning(agent: &str, code: &str, message: String, fix: impl Into<String>) -> Diagnostic {
    Diagnostic::warning(format!("{NAME}/{code}"), message)
        .with_fix(fix)
        .with_agent(agent)
        .with_path(agent_path(agent, &[]))
}
