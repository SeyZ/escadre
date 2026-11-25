//! What Pi loads besides the files Escadre writes in `W` (M8 spec §7.8): the settings, servers,
//! extensions, instructions and skills of its agent directory `A`, the instruction files of `W`
//! and of its ancestors, and the other skill sources. It reads through `ctx.fs` only, never runs
//! `pi` and never writes. Pi reads no system path, so `ctx.system_root` never comes into play.
//!
//! A file or folder it can't read is a row, never a failure: the error of the row that reads it
//! when it could undo one of the agent's rules, else `pi/unreadable`. Text quoted from your
//! files (server names, extension sources) goes through the kit's secret check first, and a
//! relative `PI_CODING_AGENT_DIR` is read where Pi reads it, in `W`.

use escadre_provider::kit::diagnostics::{
    agent_path, relative_home_read, tool_defined_twice, unreadable,
};
use escadre_provider::kit::import::{NOT_SHOWN, listed, looks_secret, url_has_credential};
use escadre_provider::kit::inspect::{first_apply, is_recorded, other_skills, recorded_under};
use escadre_provider::kit::json_keys::{Syntax, value_at};
use escadre_provider::kit::paths::{HomeVar, ancestors, home_var, join, lexical, shown, up_to};
use escadre_provider::{AgentSpec, Diagnostic, EntryKind, Provider, ProviderContext, ToolSpec};
use serde_json::Value;

use crate::{Pi, rights};

/// The variable that moves `A`.
const VAR: &str = "PI_CODING_AGENT_DIR";

/// The fix of every row for something `inspect` couldn't open.
const READABLE: &str = "make it readable, then rerun escadre plan";

/// The fix of every row for a file that doesn't parse.
const FIX_LINE: &str = "fix that line, then rerun";

/// The context files Pi loads from a directory, in this order (`configuration.md` L42-47).
const CONTEXT: [&str; 5] = [
    "AGENTS.override.md",
    "AGENTS.md",
    "AGENTS.MD",
    "CLAUDE.md",
    "CLAUDE.MD",
];

/// The system prompt files of `A` and of `W/.pi`.
const SYSTEM: [&str; 2] = ["SYSTEM.md", "APPEND_SYSTEM.md"];

/// The context files of `W` besides Escadre's `AGENTS.md`.
const OTHER_CONTEXT: [&str; 4] = ["AGENTS.override.md", "AGENTS.MD", "CLAUDE.md", "CLAUDE.MD"];

/// One of `A`'s JSON files.
enum Json {
    /// Missing, blank, or a file state records for the agent.
    Missing,
    Parsed(Value),
    /// Where it stops parsing (line, column), never what it says.
    At(usize, usize),
    /// It can't be read.
    Failed,
}

impl Json {
    fn read(ctx: &ProviderContext, path: &str) -> Json {
        if is_recorded(ctx, path) {
            return Json::Missing;
        }
        match ctx.fs.read(path) {
            Ok(None) => Json::Missing,
            Ok(Some(text)) if text.trim().is_empty() => Json::Missing,
            Ok(Some(text)) => match value_at(&text, Syntax::Json) {
                Ok(value) => Json::Parsed(value),
                Err((line, column)) => Json::At(line, column),
            },
            Err(_) => Json::Failed,
        }
    }

    /// Where it stops parsing; `None` when it parsed, is missing or can't be read.
    fn position(&self) -> Option<(usize, usize)> {
        match self {
            Json::At(line, column) => Some((*line, *column)),
            _ => None,
        }
    }
}

/// How a row names a file or folder, and whether that hides its path.
struct Named {
    label: String,
    hidden: bool,
}

impl Named {
    /// `message`, ending with [`NOT_SHOWN`] once when this name is hidden.
    fn says(&self, message: String) -> String {
        match self.hidden && !message.ends_with(NOT_SHOWN) {
            true => format!("{message} {NOT_SHOWN}"),
            false => message,
        }
    }
}

/// Names what rows mention: as `kit::paths::shown` gives it, or, under an `A` whose path looks
/// like a secret, by what it is in `PI_CODING_AGENT_DIR` (DECISIONS 98 (f)).
struct Labels<'a> {
    ctx: &'a ProviderContext<'a>,
    agent: &'a str,
    /// `A`, when its path looks like a secret, and whether it was read in `W`.
    hidden: Option<(String, bool)>,
}

impl Labels<'_> {
    fn named(&self, path: &str, folder: bool) -> Named {
        let rest = self.hidden.as_ref().and_then(|(a, literal)| {
            let rest = path.strip_prefix(a.as_str())?;
            (rest.is_empty() || rest.starts_with('/'))
                .then(|| (rest.trim_start_matches('/'), *literal))
        });
        let Some((rest, literal)) = rest else {
            return Named {
                label: shown(self.ctx, path),
                hidden: false,
            };
        };
        let mut label = match (rest.is_empty(), folder) {
            (true, _) => format!("the folder {VAR} names"),
            (false, true) => format!("the {rest} folder in {VAR}"),
            (false, false) => format!("the {rest} in {VAR}"),
        };
        if literal {
            label.push_str(&format!(", read in {}'s workspace", self.agent));
        }
        Named {
            label,
            hidden: true,
        }
    }
}

/// Pi's agent directory `A`, with its `mcp.json` and `settings.json`.
struct AgentDir {
    path: String,
    mcp: Json,
    settings: Json,
}

/// `A` (§7.1): `PI_CODING_AGENT_DIR`, `~` expanded, or `<home>/.pi/agent`. A value that isn't an
/// absolute path warns `pi/relative-home` and is read against `W`, where Pi runs and opens it
/// (`config.ts` L609-636; DECISIONS 105 (b)), with its `.` and `..` resolved. Also whether it
/// was read in `W`.
fn agent_dir(
    ctx: &ProviderContext,
    agent: &str,
    w: &str,
    found: &mut Vec<Diagnostic>,
) -> (String, bool) {
    match home_var(ctx, VAR) {
        HomeVar::Unset => (join(&ctx.home, ".pi/agent"), false),
        HomeVar::Path(path) => (path, false),
        HomeVar::Relative => {
            found.push(relative_home_read("pi", agent, VAR));
            let raw = ctx.env.get(VAR).map_or("", |value| value.trim());
            (lexical(&join(w, raw)), true)
        }
    }
}

/// §7.8's rows, in its order, after `pi/relative-home`. A file that doesn't parse or can't be
/// read is reported where the first row that reads it is.
pub fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Vec<Diagnostic> {
    // `check` already says the agent needs a workspace.
    let Some(w) = agent.workspace.as_deref() else {
        return Vec::new();
    };
    let w = w.trim_end_matches('/');
    let name = agent.name.as_str();
    let mut found = Vec::new();
    let (path, literal) = agent_dir(ctx, name, w, &mut found);
    let labels = Labels {
        ctx,
        agent: name,
        hidden: looks_secret(&shown(ctx, &path)).then(|| (path.clone(), literal)),
    };
    let a = AgentDir {
        mcp: Json::read(ctx, &join(&path, "mcp.json")),
        settings: Json::read(ctx, &join(&path, "settings.json")),
        path,
    };
    // Render can't fail once the agent has a workspace; if it did, assume it writes under `.pi`.
    let under_pi = match Pi.render(agent, &ctx.host()) {
        Ok(resources) => resources.iter().any(|r| r.label.starts_with(".pi/")),
        Err(_) => true,
    };
    let workspace = shown(ctx, w);

    found.extend(defined_twice(agent, &labels, &a));
    found.extend(settings_errors(agent, &labels, &a, under_pi, &workspace));
    if under_pi && first_apply(ctx) {
        found.push(warning(
            "pi/needs-trust",
            format!(
                "pi loads {name}'s .pi settings, tools and skills only after you trust {workspace}, and pi -p skips them until then"
            ),
            format!("after apply, run pi in {workspace} once and trust the project"),
            name,
        ));
    }
    found.extend(user_tools(agent, &labels, &a));
    found.extend(extensions(&labels, &a, w));
    found.extend(user_instructions(&labels, &a.path));
    found.extend(workspace_instructions(&labels, w));
    found.extend(parent_instructions(&labels, w));
    found.extend(skills(agent, &labels, w, &a.path));
    found
}

fn error(code: &str, message: String, fix: String, agent: &str) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent(agent)
        .with_path(agent_path(agent, &[]))
}

fn warning(code: &str, message: String, fix: String, agent: &str) -> Diagnostic {
    Diagnostic::warning(code, message)
        .with_fix(fix)
        .with_agent(agent)
        .with_path(agent_path(agent, &[]))
}

/// A row's error for a file Escadre can't read or parse, since it can't tell whether it does
/// what the row checks: `can't read <file>[: line 3, column 5], and it could <could>`.
fn unread(code: &str, agent: &str, file: &Named, json: &Json, could: String) -> Diagnostic {
    let (position, fix) = match json.position() {
        Some((line, column)) => (format!(": line {line}, column {column}"), FIX_LINE),
        None => (String::new(), READABLE),
    };
    let message = format!("can't read {}{position}, and it could {could}", file.label);
    error(code, file.says(message), fix.into(), agent)
}

/// `pi/unreadable`: `can't <verb> <named>, so Escadre skipped its checks`.
fn skipped(agent: &str, verb: &str, named: &Named) -> Diagnostic {
    let message = format!(
        "can't {verb} {}, so Escadre skipped its checks",
        named.label
    );
    warning("pi/unreadable", named.says(message), READABLE.into(), agent)
}

/// `pi/unreadable` for a JSON file of `A` no row's error covers.
fn skipped_json(agent: &str, file: &Named, json: &Json) -> Option<Diagnostic> {
    match json {
        Json::At(line, column) => {
            let row = unreadable("pi", agent, &file.label, *line, *column);
            Some(Diagnostic {
                message: file.says(row.message.clone()),
                ..row
            })
        }
        Json::Failed => Some(skipped(agent, "read", file)),
        Json::Missing | Json::Parsed(_) => None,
    }
}

/// Whether the agent restricts `tool` (§2.7): Pi's file turns its server off, or sets some of
/// its tools in `toolExposure`, which it always does when it hides the server.
fn restricts(agent: &AgentSpec, tool: &str) -> bool {
    let exposure = rights::exposure(&agent.rights, tool);
    exposure.off || !exposure.tools.is_empty()
}

/// The server names of an `mcp.json`, in file order.
fn servers(value: &Value) -> Vec<&str> {
    value
        .get("mcpServers")
        .and_then(Value::as_object)
        .map(|servers| servers.keys().map(String::as_str).collect())
        .unwrap_or_default()
}

/// `pi/tool-defined-twice`, for each tool the agent restricts that `A/mcp.json` defines, in
/// the agent's order; for each it restricts when the file can't be read.
fn defined_twice(agent: &AgentSpec, labels: &Labels, a: &AgentDir) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let file = labels.named(&join(&a.path, "mcp.json"), false);
    let restricted: Vec<&str> = agent
        .tools
        .iter()
        .map(ToolSpec::name)
        .filter(|tool| restricts(agent, tool))
        .collect();
    match &a.mcp {
        Json::Missing => Vec::new(),
        Json::Parsed(value) => {
            let defined = servers(value);
            restricted
                .into_iter()
                .filter(|tool| defined.contains(tool))
                .map(|tool| {
                    let row = tool_defined_twice("pi", name, &file.label, tool);
                    Diagnostic {
                        message: file.says(row.message.clone()),
                        ..row
                    }
                })
                .collect()
        }
        unread_mcp if restricted.is_empty() => skipped_json(name, &file, unread_mcp)
            .into_iter()
            .collect(),
        unread_mcp => restricted
            .into_iter()
            .map(|tool| {
                let could = match looks_secret(tool) {
                    false => format!("also define {tool}, so {name}'s rules on {tool} may not hold"),
                    true => format!(
                        "also define a server {name} restricts, so {name}'s rules on that server may not hold {NOT_SHOWN}"
                    ),
                };
                unread("pi/tool-defined-twice", name, &file, unread_mcp, could)
            })
            .collect(),
    }
}

/// `pi/mcp-off` and `pi/never-trusts`, the errors `A/settings.json` can give.
fn settings_errors(
    agent: &AgentSpec,
    labels: &Labels,
    a: &AgentDir,
    under_pi: bool,
    workspace: &str,
) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let file = labels.named(&join(&a.path, "settings.json"), false);
    let label = &file.label;
    let tools = !agent.tools.is_empty();
    let mut found = Vec::new();
    match &a.settings {
        Json::Missing => {}
        Json::Parsed(value) => {
            let mcp_off = items(value, "extensions").any(|(_, e)| e == "-builtin:mcp");
            if tools && mcp_off {
                found.push(error(
                    "pi/mcp-off",
                    file.says(format!(
                        "{label} turns off pi's MCP support (-builtin:mcp), so {name}'s tools won't load"
                    )),
                    format!("remove -builtin:mcp there, or remove tools from {name}"),
                    name,
                ));
            }
            let never = value.get("defaultProjectTrust").and_then(Value::as_str) == Some("never");
            if under_pi && never {
                found.push(error(
                    "pi/never-trusts",
                    file.says(format!(
                        "{label} never trusts projects (defaultProjectTrust \"never\"), so pi never loads {name}'s .pi settings, tools and skills"
                    )),
                    format!(
                        "set defaultProjectTrust to \"ask\" and trust {workspace} when pi asks"
                    ),
                    name,
                ));
            }
        }
        unread_settings => {
            if tools {
                let could = format!(
                    "turn off pi's MCP support (-builtin:mcp), so {name}'s tools may not load"
                );
                found.push(unread("pi/mcp-off", name, &file, unread_settings, could));
            }
            if under_pi {
                let could = format!(
                    "set defaultProjectTrust to \"never\", so pi may never load {name}'s .pi settings, tools and skills"
                );
                found.push(unread(
                    "pi/never-trusts",
                    name,
                    &file,
                    unread_settings,
                    could,
                ));
            }
            if found.is_empty() {
                found.extend(skipped_json(name, &file, unread_settings));
            }
        }
    }
    found
}

/// The entries of the array `key` of a settings file, with their index.
fn items<'v>(value: &'v Value, key: &str) -> impl Iterator<Item = (usize, &'v Value)> {
    value
        .get(key)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .enumerate()
}

/// `pi/user-tools`: the servers of `A/mcp.json` not named like one of the agent's tools, those
/// that look like a secret left out (DECISIONS 80, R13).
fn user_tools(agent: &AgentSpec, labels: &Labels, a: &AgentDir) -> Option<Diagnostic> {
    let Json::Parsed(value) = &a.mcp else {
        return None;
    };
    let others: Vec<&str> = servers(value)
        .into_iter()
        .filter(|server| !agent.tools.iter().any(|tool| tool.name() == *server))
        .collect();
    if others.is_empty() {
        return None;
    }
    let file = labels.named(&join(&a.path, "mcp.json"), false);
    Some(warning(
        "pi/user-tools",
        file.says(format!(
            "your pi settings also load MCP servers{}",
            listed(&others)
        )),
        format!(
            "remove them from {}, or add them to escadre.yaml",
            file.label
        ),
        &agent.name,
    ))
}

/// Whether a package or extension source can't be quoted (R13, DECISIONS 110): it looks like a
/// secret (which covers a url with a credential), or holds a credential once read as a url. A
/// `git:` source is read as `https://<rest>`, so a password or token before its `@` hides it, but
/// the user `git` alone (`git:git@github.com:me/tools`) doesn't. Any other source
/// (`npm:@me/tools?token=…`) is judged on its query only, since its `@` is no userinfo.
fn hides(source: &str) -> bool {
    let url = match source.strip_prefix("git:") {
        Some(rest) => format!("https://{}", rest.strip_prefix("git@").unwrap_or(rest)),
        None => format!("pi://source/{source}"),
    };
    looks_secret(source) || url_has_credential(&url)
}

/// `pi/extensions`: the entries of `extensions`, then `packages`, of `A/settings.json` but
/// `+builtin:<name>` and `-builtin:<name>`, as written (one that isn't a string, or that `hides`,
/// as `<key>[<index>]`), then the entries of `A/extensions/` and `W/.pi/extensions/`. A folder it
/// can't list gives `pi/unreadable` first.
fn extensions(labels: &Labels, a: &AgentDir, w: &str) -> Vec<Diagnostic> {
    let name = labels.agent;
    let mut found = Vec::new();
    let mut names = Vec::new();
    let mut hidden = false;
    if let Json::Parsed(value) = &a.settings {
        for key in ["extensions", "packages"] {
            for (i, entry) in items(value, key) {
                match entry.as_str() {
                    Some(text)
                        if text.starts_with("+builtin:") || text.starts_with("-builtin:") => {}
                    Some(text) if !hides(text) => names.push(text.to_string()),
                    Some(_) => {
                        hidden = true;
                        names.push(format!("{key}[{i}]"));
                    }
                    None => names.push(format!("{key}[{i}]")),
                }
            }
        }
    }
    for dir in [join(&a.path, "extensions"), join(w, ".pi/extensions")] {
        match labels.ctx.fs.entries(&dir) {
            Ok(entries) => {
                for entry in entries.unwrap_or_default() {
                    let path = join(&dir, &entry.name);
                    if is_recorded(labels.ctx, &path) || recorded_under(labels.ctx, &path) {
                        continue;
                    }
                    let named = labels.named(&path, false);
                    hidden |= named.hidden;
                    names.push(named.label);
                }
            }
            Err(_) => found.push(skipped(name, "list", &labels.named(&dir, true))),
        }
    }
    if !names.is_empty() {
        let mut message = format!(
            "pi loads extensions that can add tools and replace its MCP support: {}",
            names.join(", ")
        );
        if hidden {
            message.push_str(&format!(" {NOT_SHOWN}"));
        }
        found.push(warning(
            "pi/extensions",
            message,
            "review them, since Escadre's rights don't cover tools they add".into(),
            name,
        ));
    }
    found
}

/// The files of `names` that `dir` holds, found in one listing compared bytewise (§2.5), but
/// those state records, each with whether it holds more than whitespace, in `names` order. A
/// listing or a file it can't read gives `pi/unreadable` in `found`.
fn instruction_files<'n>(
    labels: &Labels,
    dir: &str,
    names: &[&'n str],
    found: &mut Vec<Diagnostic>,
) -> Vec<(&'n str, String, bool)> {
    let ctx = labels.ctx;
    let listed = match ctx.fs.entries(dir) {
        Ok(listed) => listed.unwrap_or_default(),
        Err(_) => {
            found.push(skipped(labels.agent, "list", &labels.named(dir, true)));
            return Vec::new();
        }
    };
    let mut files = Vec::new();
    for name in names {
        let path = join(dir, name);
        let is_file = listed
            .iter()
            .any(|e| e.name == *name && matches!(e.kind, EntryKind::File | EntryKind::Symlink));
        if !is_file || is_recorded(ctx, &path) {
            continue;
        }
        match ctx.fs.read(&path) {
            Ok(Some(text)) => files.push((*name, path, !text.trim().is_empty())),
            Ok(None) => {}
            Err(_) => found.push(skipped(labels.agent, "read", &labels.named(&path, false))),
        }
    }
    files
}

/// `pi/user-instructions`, for each context or system prompt file of `A` that holds text.
fn user_instructions(labels: &Labels, a: &str) -> Vec<Diagnostic> {
    let names: Vec<&str> = CONTEXT.iter().chain(&SYSTEM).copied().collect();
    let mut found = Vec::new();
    for (file, path, text) in instruction_files(labels, a, &names, &mut found) {
        if !text {
            continue;
        }
        let named = labels.named(&path, false);
        let label = &named.label;
        let message = match file {
            "SYSTEM.md" => {
                format!("{label} replaces pi's system prompt for every agent on this machine")
            }
            _ => format!("{label} adds instructions to every agent on this machine"),
        };
        found.push(warning(
            "pi/user-instructions",
            named.says(message),
            "empty it, or move its content into a role file".into(),
            labels.agent,
        ));
    }
    found
}

/// `pi/workspace-instructions`: `W/AGENTS.override.md`, which replaces Escadre's file even
/// empty, then the other context files of `W` and the system prompt files of `W/.pi` that
/// hold text.
fn workspace_instructions(labels: &Labels, w: &str) -> Vec<Diagnostic> {
    let name = labels.agent;
    let adds = |label: &str| {
        warning(
            "pi/workspace-instructions",
            format!("{label} in {name}'s workspace adds instructions that aren't in escadre.yaml"),
            "empty it, or move its content into the role file".into(),
            name,
        )
    };
    let mut found = Vec::new();
    for (file, _, text) in instruction_files(labels, w, &OTHER_CONTEXT, &mut found) {
        if file == "AGENTS.override.md" {
            found.push(warning(
                "pi/workspace-instructions",
                format!("AGENTS.override.md replaces what Escadre writes in {name}'s workspace"),
                "delete it".into(),
                name,
            ));
        } else if text {
            found.push(adds(file));
        }
    }
    for (file, _, text) in instruction_files(labels, &join(w, ".pi"), &SYSTEM, &mut found) {
        if text {
            found.push(adds(&format!(".pi/{file}")));
        }
    }
    found
}

/// `pi/parent-instructions`, for each context file that holds text in an ancestor of `W`,
/// nearest first, up to `/`.
fn parent_instructions(labels: &Labels, w: &str) -> Vec<Diagnostic> {
    let name = labels.agent;
    let mut found = Vec::new();
    for dir in ancestors(w) {
        for (_, path, text) in instruction_files(labels, &dir, &CONTEXT, &mut found) {
            if text {
                found.push(warning(
                    "pi/parent-instructions",
                    format!(
                        "{} also gives {name} instructions",
                        shown(labels.ctx, &path)
                    ),
                    format!(
                        "move it, or move {name}'s workspace out of {}",
                        shown(labels.ctx, &dir)
                    ),
                    name,
                ));
            }
        }
    }
    found
}

/// `pi/other-skills`, for each skill source Pi reads besides `W/.pi/skills/`: `W/.agents/skills/`,
/// `.agents/skills/` in each ancestor up to the repository root, `~/.agents/skills/` and
/// `A/skills/`, each directory once. A `.git` it can't check is passed over, which can only
/// list more sources, and a source it can't list gives `pi/unreadable`.
fn skills(agent: &AgentSpec, labels: &Labels, w: &str, a: &str) -> Vec<Diagnostic> {
    let ctx = labels.ctx;
    let name = labels.agent;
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
            Err(_) => found.push(skipped(name, "check", &labels.named(&git, false))),
        }
    }
    let mut sources = vec![join(w, ".agents/skills")];
    sources.extend(
        up_to(w, root.as_deref())
            .iter()
            .map(|dir| join(dir, ".agents/skills")),
    );
    sources.push(join(&ctx.home, ".agents/skills"));
    sources.push(join(a, "skills"));
    let mut seen: Vec<&str> = Vec::new();
    for dir in &sources {
        if seen.contains(&dir.as_str()) {
            continue;
        }
        seen.push(dir);
        let named = labels.named(dir, true);
        match other_skills("pi/other-skills", ctx, agent, dir, &[]) {
            Ok(None) => {}
            Ok(Some(row)) if !named.hidden => found.push(row),
            Ok(Some(row)) => {
                let skills = row
                    .message
                    .split_once("doesn't describe: ")
                    .map_or("", |(_, skills)| skills);
                let message = format!(
                    "{} adds skills escadre.yaml doesn't describe: {skills}",
                    named.label
                );
                found.push(Diagnostic {
                    message: named.says(message),
                    ..row
                });
            }
            Err(_) => found.push(skipped(name, "list", &named)),
        }
    }
    found
}
