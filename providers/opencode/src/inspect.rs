//! A read-only look at what OpenCode loads besides the agent's workspace (M8 spec §6.8, §2.5):
//! every config layer of §6.1 that exists, the markdown agents and plugins of every config
//! directory, the instruction files and the other skill sources. It reads through `ctx.fs` only,
//! system paths under `ctx.system_root`, and never runs `opencode`. A file or folder it can't
//! read is a row, never a failure: an error where it could hold permission rules (or plugins,
//! while the agent has rules), a `opencode/unreadable` warning elsewhere.
//!
//! Folder links under an agent folder are followed, although whether OpenCode's glob follows
//! them isn't verified: [`LINKS`] links deep and [`FOLDERS`] folders listed per agent folder,
//! then the walk stops and fails closed. A relative or `~` home variable is also read against
//! `W`, where opencode runs (DECISIONS 105).
//!
//! Not read: the remote `.well-known/opencode` defaults (a network request), a layer's
//! `skills` paths, and what an `{env:…}` in a layer expands to.

use std::collections::VecDeque;

use escadre_provider::kit::diagnostics::{agent_path, relative_home};
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret, quotable};
use escadre_provider::kit::inspect::{is_recorded, non_empty, other_skills};
use escadre_provider::kit::json_keys::{Syntax, value_at};
use escadre_provider::kit::paths::{
    HomeVar, ancestors, has_exact_name, home_var, join, shown, system, up_to,
};
use escadre_provider::kit::rights::Level;
use escadre_provider::kit::skills::{FrontMatterProblem, front_matter};
use escadre_provider::{
    AgentSpec, Diagnostic, EntryKind, FileSystem, ProviderContext, SkillFile, SkillSpec,
};
use serde_json::{Map, Value};

use crate::{NAME, rights};

/// The keys that set permission rules, at the top level or in an entry of an agent table.
const RIGHTS_KEYS: [&str; 3] = ["permission", "permissions", "tools"];
/// The tables whose entries are agents: V1's `agent`, V2's `agents`, and V1's deprecated `mode`,
/// which isn't in the note, so it's read like `agent` (it can only add rows).
const AGENT_TABLES: [&str; 3] = ["agent", "agents", "mode"];
/// What a global config directory holds, lowest first.
const GLOBAL_FILES: [&str; 3] = ["config.json", "opencode.json", "opencode.jsonc"];
/// What a project directory or a `.opencode/` directory holds.
const PROJECT_FILES: [&str; 2] = ["opencode.json", "opencode.jsonc"];
/// Where a config directory keeps markdown agents.
const AGENT_DIRS: [&str; 4] = ["agent", "agents", "mode", "modes"];
/// Where a config directory keeps skills (V1's glob `{skill,skills}/**/SKILL.md`).
const SKILL_DIRS: [&str; 2] = ["skills", "skill"];
/// The managed directories, above everything; the file names inside aren't known.
const MANAGED: [&str; 2] = ["/etc/opencode", "/Library/Application Support/opencode"];
/// Where a config directory keeps plugins: `plugins/` (note L40), and `plugin/` read the same way
/// (DECISIONS 105 (a)).
const PLUGIN_DIRS: [&str; 2] = ["plugins", "plugin"];
/// How many folder links deep the markdown agents are looked for: whether OpenCode follows them
/// isn't documented, so they're followed, and a deeper one (a loop) fails closed.
const LINKS: usize = 8;
/// How many folders are listed under one agent folder before the walk fails closed
/// (DECISIONS 105 (c)): links back to a folder multiply the walk.
const FOLDERS: usize = 256;

/// The fix of every row for something `inspect` couldn't open.
const READABLE: &str = "make it readable, then rerun escadre plan";
const MOVE_RULES: &str = "move them into escadre.yaml, or remove them";
const ANY_RULES: &str = "and OpenCode would combine any permission rules";
const ORDER: &str = "with Escadre's in an order Escadre can't check";

/// Where a file stops parsing: a 1-based line and column.
type Position = (usize, usize);

/// Why a file that may hold permission rules can't be checked.
#[derive(Clone, Copy)]
enum Unread {
    /// It doesn't parse there.
    At(Position),
    /// Reading it failed.
    Failed,
    /// Listing the folder failed.
    Unlisted,
    /// The folder lies more than [`LINKS`] folder links deep.
    Links,
    /// The agent folder holds more than [`FOLDERS`] folders.
    Budget,
}

/// A config file OpenCode merges with Escadre's `W/opencode.json`.
struct Layer {
    path: String,
    /// Merged after `W/opencode.json`: the `.opencode/` files and `OPENCODE_CONFIG_DIR`.
    above: bool,
    /// Read for every project on the machine, not only for those under one directory.
    global: bool,
}

/// A markdown agent, or a folder of them it can't list: its path, its name (its path in its
/// agent directory, without `.md`), and whether its front matter sets permission rules.
struct MarkdownAgent {
    path: String,
    name: String,
    sets_rules: std::result::Result<bool, Unread>,
}

/// A path a home variable names whose `~` form looks like a secret: rows name what's under it
/// by what it is (DECISIONS 98 (f)).
struct Hidden {
    root: String,
    var: &'static str,
    /// The variable names a file, not a folder.
    file: bool,
    /// A `~` read literally, in the workspace.
    literal: bool,
}

/// The directories §6.1 names for one agent on one host.
struct Places<'a> {
    ctx: &'a ProviderContext<'a>,
    agent: &'a str,
    w: &'a str,
    home: &'a str,
    /// The ancestors of `W`, nearest first.
    up: Vec<String>,
    /// Each `G`: `$XDG_CONFIG_HOME/opencode`, then `<home>/.config/opencode`.
    globals: Vec<String>,
    /// `$OPENCODE_CONFIG_DIR`.
    config_dirs: Vec<String>,
    /// `$OPENCODE_CONFIG`.
    config_files: Vec<String>,
    hidden: Vec<Hidden>,
}

/// How a row names a file or folder, and whether it hid it.
struct Named {
    label: String,
    hidden: bool,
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

/// §6.8's rows in its table's order, after one `opencode/relative-home` per home variable that
/// isn't absolute.
pub fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Vec<Diagnostic> {
    // Without a workspace, `check` has already failed with `opencode/needs-workspace`.
    let Some(w) = agent.workspace.as_deref() else {
        return Vec::new();
    };
    let name = agent.name.as_str();
    let fs = ctx.fs;
    let error = |code: &str, message: String, fix: &str| {
        Diagnostic::error(format!("{NAME}/{code}"), message)
            .with_fix(fix)
            .with_agent(name)
            .with_path(agent_path(name, &[]))
    };
    let warning = |code: &str, message: String, fix: &str| {
        Diagnostic::warning(format!("{NAME}/{code}"), message)
            .with_fix(fix)
            .with_agent(name)
            .with_path(agent_path(name, &[]))
    };
    // `opencode/unreadable`: `can't <verb> <named>, so Escadre skipped its checks`.
    let skipped = |verb: &str, named: Named| {
        let message = format!(
            "can't {verb} {}, so Escadre skipped its checks",
            named.label
        );
        warning("unreadable", named.says(message, false), READABLE)
    };
    let plain = |path: &str| Named {
        label: shown(ctx, path),
        hidden: false,
    };
    let mut found = Vec::new();
    let w = w.trim_end_matches('/');
    let home = ctx.home.trim_end_matches('/');
    let places = Places::new(ctx, name, w, home, &mut found);
    let file = |path: &str| places.named(path, false);
    let folder = |path: &str| places.named(path, true);

    let mut layers = Vec::new();
    for layer in places.layers() {
        if is_recorded(ctx, &layer.path) {
            continue;
        }
        let doc = match fs.read(&layer.path) {
            Ok(None) => continue,
            Ok(Some(text)) => parse(&layer.path, &text).map_err(Unread::At),
            Err(_) => Err(Unread::Failed),
        };
        layers.push((layer, doc));
    }
    let parsed = || {
        layers
            .iter()
            .filter_map(|(layer, doc)| Some((layer, doc.as_ref().ok()?)))
    };
    let config_dirs = places.config_dirs();
    let agents = markdown_agents(ctx, &config_dirs);

    let cant_check = |path: &str, unread: Unread| {
        let (named, fix) = match unread {
            Unread::Unlisted => (folder(path), READABLE),
            Unread::Links => (
                folder(path),
                "replace the links with folders, then rerun escadre plan",
            ),
            Unread::Budget => (
                folder(path),
                "move what isn't an agent out of it, then rerun escadre plan",
            ),
            Unread::Failed => (file(path), READABLE),
            Unread::At(_) => (file(path), MOVE_RULES),
        };
        let label = &named.label;
        let message = match unread {
            Unread::At((line, column)) => format!(
                "can't read {label}: line {line}, column {column}, {ANY_RULES} there {ORDER}"
            ),
            Unread::Failed => format!("can't read {label}, {ANY_RULES} there {ORDER}"),
            Unread::Unlisted => {
                format!("can't list {label}, {ANY_RULES} in the agents there {ORDER}")
            }
            Unread::Links => format!(
                "{label} leads through more than {LINKS} folder links, {ANY_RULES} in the agents there {ORDER}"
            ),
            Unread::Budget => format!(
                "{label} holds more folders than Escadre checks, {ANY_RULES} in the agents there {ORDER}"
            ),
        };
        error("other-rights", named.says(message, false), fix)
    };
    let rules_row = |path: &str, keys: &[String]| {
        let named = file(path);
        let (shown, hidden) = quotable(keys);
        let keys = match shown.is_empty() {
            true => String::new(),
            false => format!(" ({shown})"),
        };
        let message = format!(
            "{} also sets permission rules{keys}, and OpenCode combines them {ORDER}",
            named.label
        );
        error(
            "other-rights",
            named.says(message, !hidden.is_empty()),
            MOVE_RULES,
        )
    };
    for (layer, doc) in &layers {
        match doc {
            Ok(doc) => {
                let keys = rights_keys(doc);
                if !keys.is_empty() {
                    found.push(rules_row(&layer.path, &keys));
                }
            }
            Err(unread) => found.push(cant_check(&layer.path, *unread)),
        }
    }
    for md in &agents {
        match md.sets_rules {
            Ok(true) => found.push(rules_row(&md.path, &["front matter".into()])),
            Ok(false) => {}
            Err(unread) => found.push(cant_check(&md.path, unread)),
        }
    }

    match has_exact_name(fs, w, "opencode.jsonc") {
        Ok(true) if !is_recorded(ctx, &join(w, "opencode.jsonc")) => found.push(error(
            "two-files",
            format!(
                "{name}'s workspace has opencode.jsonc next to Escadre's opencode.json, and opencode reads both"
            ),
            "move its settings into escadre.yaml, then delete it",
        )),
        Ok(_) => {}
        Err(_) => found.push(skipped("list", plain(w))),
    }

    if rights::has_rules(agent) {
        if ctx.env_present.contains("OPENCODE_CONFIG_CONTENT") {
            found.push(error(
                "inline-config",
                format!(
                    "OPENCODE_CONFIG_CONTENT is set on this host, and it overrides {name}'s rules in ways Escadre can't check"
                ),
                "unset it where you run opencode",
            ));
        }
        for dir in MANAGED.map(|dir| system(ctx, dir)) {
            let message = match fs.list_dir(&dir) {
                Ok(Some(names)) if !names.is_empty() => format!(
                    "{} holds managed settings that override what Escadre writes, and Escadre can't read them",
                    shown(ctx, &dir)
                ),
                Ok(_) => continue,
                Err(_) => {
                    found.push(error(
                        "managed",
                        format!(
                            "can't check {}, and managed settings there would override what Escadre writes",
                            shown(ctx, &dir)
                        ),
                        READABLE,
                    ));
                    continue;
                }
            };
            found.push(error(
                "managed",
                message,
                &format!(
                    "review them with whoever manages this machine, then move {name} to a machine without them"
                ),
            ));
        }
    }

    for (layer, doc) in parsed() {
        let Some(Value::Object(mcp)) = doc.get("mcp") else {
            continue;
        };
        // V1 names servers under `mcp`; V2 under `mcp.servers`, beside `mcp.timeout`
        // (DECISIONS 105 (d)).
        let mut names: Vec<&str> = Vec::new();
        for (key, value) in mcp {
            match (key.as_str(), value) {
                ("servers", Value::Object(servers)) => {
                    names.extend(servers.keys().map(String::as_str));
                }
                ("servers" | "timeout", _) => {}
                (server, _) => names.push(server),
            }
        }
        if !names.is_empty() {
            let named = file(&layer.path);
            let (shown, hidden) = quotable(&names);
            let servers = match shown.is_empty() {
                true => String::new(),
                false => format!(": {shown}"),
            };
            found.push(warning(
                "other-tools",
                named.says(
                    format!("{} also loads MCP servers{servers}", named.label),
                    !hidden.is_empty(),
                ),
                "remove them there, or add them to escadre.yaml",
            ));
        }
    }

    let replaces = |path: &str, keys: &[String]| {
        let named = file(path);
        let message = format!(
            "{} sets {}, which can replace what Escadre writes for {name}",
            named.label,
            keys.join(", ")
        );
        warning("override", named.says(message, false), "remove it there")
    };
    for (layer, doc) in parsed().filter(|(layer, _)| layer.above) {
        let keys: Vec<String> = doc
            .iter()
            .filter_map(|(key, value)| match key.as_str() {
                "model" | "default_agent" => Some(key.clone()),
                table if AGENT_TABLES.contains(&table) && value.get(name).is_some() => {
                    Some(format!("{table}.{name}"))
                }
                _ => None,
            })
            .collect();
        if !keys.is_empty() {
            found.push(replaces(&layer.path, &keys));
        }
    }
    for md in agents.iter().filter(|md| md.name == name) {
        found.push(replaces(&md.path, &[format!("agent.{name}")]));
    }

    // Plugins run inside opencode and may answer its permission asks, so while the agent has
    // rules they're an error, like cursor's hooks (DECISIONS 105 (a)).
    let asks = rights::rules(agent)
        .iter()
        .any(|(_, level)| *level == Level::Ask);
    let approve = match (asks, rights::has_rules(agent)) {
        (true, _) => Some((
            format!("can approve what {name} would otherwise ask you about"),
            "remove them, or allow or deny those rights in escadre.yaml",
        )),
        (false, true) => Some((format!("may approve what {name} denies"), "remove them")),
        (false, false) => None,
    };
    let loads_plugins = |named: Named| match &approve {
        Some((what, fix)) => {
            let message = format!("{} loads OpenCode plugins, which {what}", named.label);
            error("plugins", named.says(message, false), fix)
        }
        None => {
            let message = format!(
                "{} loads OpenCode plugins, which can add tools escadre.yaml doesn't describe",
                named.label
            );
            warning(
                "plugins",
                named.says(message, false),
                "review them, since Escadre's rights don't cover what plugins add",
            )
        }
    };
    for (layer, _) in parsed().filter(|(_, doc)| doc.get("plugin").is_some_and(holds)) {
        found.push(loads_plugins(file(&layer.path)));
    }
    for dir in &config_dirs {
        let mut loads = false;
        let mut unlisted = Vec::new();
        for plugins in PLUGIN_DIRS.map(|sub| join(dir, sub)) {
            match fs.list_dir(&plugins) {
                Ok(Some(names)) => loads |= !names.is_empty(),
                Ok(None) => {}
                Err(_) => unlisted.push(match &approve {
                    Some((what, _)) => {
                        let named = folder(&plugins);
                        let message =
                            format!("can't list {}, and plugins there {what}", named.label);
                        error("plugins", named.says(message, false), READABLE)
                    }
                    None => skipped("list", folder(&plugins)),
                }),
            }
        }
        if loads {
            found.push(loads_plugins(folder(dir)));
        }
        found.extend(unlisted);
    }

    let empty_it = "empty it, or move its content into a role file";
    let everyone = |named: Named| {
        let message = format!(
            "{} adds instructions to every agent on this machine",
            named.label
        );
        warning("user-instructions", named.says(message, false), empty_it)
    };
    for (layer, _) in parsed().filter(|(_, doc)| doc.get("instructions").is_some_and(holds)) {
        let named = file(&layer.path);
        found.push(match layer.global {
            true => everyone(named),
            false => {
                let message = format!("{} also gives {name} instructions", named.label);
                warning("user-instructions", named.says(message, false), empty_it)
            }
        });
    }
    let mut instructions: Vec<(String, &str)> = Vec::new();
    for dir in places.globals.iter().chain(&places.config_dirs) {
        if !instructions.iter().any(|(d, _)| d == dir) {
            instructions.push((dir.clone(), "AGENTS.md"));
        }
    }
    if !ctx
        .env_present
        .contains("OPENCODE_DISABLE_CLAUDE_CODE_PROMPT")
    {
        instructions.push((join(home, ".claude"), "CLAUDE.md"));
    }
    for (dir, md) in &instructions {
        let path = join(dir, md);
        if is_recorded(ctx, &path) {
            continue;
        }
        match non_empty(fs, dir, md) {
            Ok(true) => found.push(everyone(file(&path))),
            Ok(false) => {}
            Err(_) => found.push(skipped("read", file(&path))),
        }
    }

    for dir in &places.up {
        match has_exact_name(fs, dir, "AGENTS.md") {
            Ok(true) => found.push(warning(
                "parent-instructions",
                format!(
                    "{} also gives {name} instructions",
                    shown(ctx, &join(dir, "AGENTS.md"))
                ),
                &format!(
                    "move it, or move {name}'s workspace out of {}",
                    shown(ctx, dir)
                ),
            )),
            Ok(false) => {}
            Err(_) => found.push(skipped("list", plain(dir))),
        }
    }

    // The repository root `R`: a `.git` it can't check is passed over, which can only list
    // more skill sources.
    let mut root = None;
    for dir in std::iter::once(w.to_string()).chain(places.up.iter().cloned()) {
        let git = join(&dir, ".git");
        match fs.exists(&git) {
            Ok(true) => {
                root = Some(dir);
                break;
            }
            Ok(false) => {}
            Err(_) => found.push(skipped("check", plain(&git))),
        }
    }
    for dir in places.skill_sources(root.as_deref()) {
        let named = folder(&dir);
        match other_skills(&format!("{NAME}/other-skills"), ctx, agent, &dir, &[]) {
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
                    message: named.says(message, false),
                    ..row
                });
            }
            Err(_) => found.push(skipped("list", named)),
        }
    }
    found
}

impl<'a> Places<'a> {
    /// The places for `W` and `home`, from the host's home variables. A variable that isn't an
    /// absolute path warns `opencode/relative-home` in `found` and is read against `W`, where
    /// opencode runs (DECISIONS 105 (b)), `~` without a home included. One that starts with `~`
    /// is read against the home and, since whether opencode expands it isn't documented, also as
    /// the folder `~` in `W`. Values read against `W` have their `.` and `..` resolved.
    fn new(
        ctx: &'a ProviderContext<'a>,
        agent: &'a str,
        w: &'a str,
        home: &'a str,
        found: &mut Vec<Diagnostic>,
    ) -> Places<'a> {
        let mut hidden = Vec::new();
        let mut variable = |var: &'static str, file: bool| -> Vec<String> {
            let path = match home_var(ctx, var) {
                HomeVar::Path(path) => path,
                HomeVar::Relative => {
                    found.push(relative_home(NAME, agent, var));
                    // Opencode resolves it against its cwd, `W` (DECISIONS 105 (b)).
                    let raw = ctx.env.get(var).map_or("", |value| value.trim());
                    let path = lexical(&join(w, raw));
                    if looks_secret(&shown(ctx, &path)) {
                        hidden.push(Hidden {
                            root: path.clone(),
                            var,
                            file,
                            literal: true,
                        });
                    }
                    return vec![path];
                }
                HomeVar::Unset => return Vec::new(),
            };
            let raw = ctx.env.get(var).map_or("", |value| value.trim());
            let mut paths = vec![(path, false)];
            if raw == "~" || raw.starts_with("~/") {
                paths.push((lexical(&join(w, raw)), true));
            }
            for (root, literal) in &paths {
                if looks_secret(&shown(ctx, root)) {
                    hidden.push(Hidden {
                        root: root.clone(),
                        var,
                        file,
                        literal: *literal,
                    });
                }
            }
            paths.into_iter().map(|(path, _)| path).collect()
        };
        let config_files = variable("OPENCODE_CONFIG", true);
        let config_dirs = variable("OPENCODE_CONFIG_DIR", false);
        let mut globals = Vec::new();
        for xdg in variable("XDG_CONFIG_HOME", false) {
            push(&mut globals, join(&xdg, "opencode"));
        }
        push(&mut globals, join(home, ".config/opencode"));
        Places {
            ctx,
            agent,
            w,
            home,
            up: ancestors(w),
            globals,
            config_dirs,
            config_files,
            hidden,
        }
    }

    /// How rows name `path` (a folder when `dir`): as `kit::paths::shown` gives it, or by what
    /// it is when a home variable whose path looks like a secret locates it.
    fn named(&self, path: &str, dir: bool) -> Named {
        let under = |root: &str| {
            path.strip_prefix(root)
                .filter(|rest| rest.is_empty() || rest.starts_with('/'))
                .map(|rest| rest.trim_start_matches('/').to_string())
        };
        let Some((hidden, rest)) = self
            .hidden
            .iter()
            .find_map(|hidden| Some((hidden, under(&hidden.root)?)))
        else {
            return Named {
                label: shown(self.ctx, path),
                hidden: false,
            };
        };
        let var = hidden.var;
        let mut label = match (rest.is_empty(), hidden.file, dir) {
            (true, true, _) => format!("the file {var} names"),
            (true, false, _) => format!("the folder {var} names"),
            (false, _, true) => format!("the {rest} folder in {var}"),
            (false, _, false) => format!("the {rest} in {var}"),
        };
        if hidden.literal {
            label.push_str(&format!(", read in {}'s workspace", self.agent));
        }
        Named {
            label,
            hidden: true,
        }
    }

    /// Every layer of §6.1 but `W/opencode.json`, in the order §6.1 lists them, each once.
    fn layers(&self) -> Vec<Layer> {
        let mut layers: Vec<Layer> = Vec::new();
        // A file found twice (the home is often an ancestor) keeps its first place.
        let mut add = |paths: Vec<String>, above: bool, global: bool| {
            for path in paths {
                match layers.iter_mut().find(|layer| layer.path == path) {
                    Some(layer) => {
                        layer.above |= above;
                        layer.global |= global;
                    }
                    None => layers.push(Layer {
                        path,
                        above,
                        global,
                    }),
                }
            }
        };
        let in_dir = |dir: &str, files: &[&str]| files.iter().map(|f| join(dir, f)).collect();
        for g in &self.globals {
            add(in_dir(g, &GLOBAL_FILES), false, true);
        }
        for dir in &self.config_dirs {
            add(in_dir(dir, &GLOBAL_FILES), true, true);
        }
        add(self.config_files.clone(), false, true);
        for dir in &self.up {
            add(in_dir(dir, &PROJECT_FILES), false, false);
        }
        add(in_dir(self.w, &["opencode.jsonc"]), false, false);
        for dir in std::iter::once(self.w).chain(self.up.iter().map(String::as_str)) {
            add(in_dir(&join(dir, ".opencode"), &PROJECT_FILES), true, false);
        }
        add(
            in_dir(&join(self.home, ".opencode"), &PROJECT_FILES),
            true,
            true,
        );
        let own = join(self.w, "opencode.json");
        layers.retain(|layer| layer.path != own);
        layers
    }

    /// The config directories (for markdown agents and plugins): `G`, `.opencode/` in `W` and
    /// its ancestors, `<home>/.opencode`, `$OPENCODE_CONFIG_DIR`, each once.
    fn config_dirs(&self) -> Vec<String> {
        let mut dirs = Vec::new();
        for dir in self.globals.iter().cloned() {
            push(&mut dirs, dir);
        }
        for dir in std::iter::once(self.w).chain(self.up.iter().map(String::as_str)) {
            push(&mut dirs, join(dir, ".opencode"));
        }
        push(&mut dirs, join(self.home, ".opencode"));
        for dir in self.config_dirs.iter().cloned() {
            push(&mut dirs, dir);
        }
        dirs
    }

    /// The skill sources OpenCode reads besides Escadre's, each once: three in `W`, the same and
    /// `.opencode/skills` in each ancestor up to the repository root `root`, two in the home,
    /// then `skills` and `skill` in `G`, `<home>/.opencode` and `$OPENCODE_CONFIG_DIR`.
    fn skill_sources(&self, root: Option<&str>) -> Vec<String> {
        let mut dirs = Vec::new();
        let in_project = [".claude/skills", ".agents/skills", ".opencode/skill"];
        for source in in_project {
            push(&mut dirs, join(self.w, source));
        }
        for dir in up_to(self.w, root) {
            for source in in_project.iter().chain(&[".opencode/skills"]) {
                push(&mut dirs, join(&dir, source));
            }
        }
        for source in [".claude/skills", ".agents/skills"] {
            push(&mut dirs, join(self.home, source));
        }
        let home = join(self.home, ".opencode");
        let config = self.globals.iter().chain([&home]).chain(&self.config_dirs);
        for dir in config {
            for source in SKILL_DIRS {
                push(&mut dirs, join(dir, source));
            }
        }
        dirs
    }
}

/// `path` with its `.` and empty parts dropped and each `..` taking off the part before it, as
/// opencode's own path resolution reads a relative value against `W`.
fn lexical(path: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            part => parts.push(part),
        }
    }
    format!("/{}", parts.join("/"))
}

/// Adds `item` unless it's there already.
fn push(items: &mut Vec<String>, item: String) {
    if !items.contains(&item) {
        items.push(item);
    }
}

/// A layer's top-level object: JSONC for a `.jsonc` file, JSON otherwise, with the kit's
/// positions (R15). Blank text holds nothing; a top level that isn't an object doesn't parse,
/// at its first character.
fn parse(path: &str, text: &str) -> std::result::Result<Map<String, Value>, Position> {
    if text.trim().is_empty() {
        return Ok(Map::new());
    }
    let syntax = match path.ends_with(".jsonc") {
        true => Syntax::Json5,
        false => Syntax::Json,
    };
    match value_at(text, syntax)? {
        Value::Object(doc) => Ok(doc),
        _ => Err(first_character(text)),
    }
}

/// Where the first character of `text` that isn't whitespace is.
fn first_character(text: &str) -> Position {
    let (mut line, mut column) = (1, 1);
    for c in text.chars().take_while(|c| c.is_whitespace()) {
        if c == '\n' {
            (line, column) = (line + 1, 1);
        } else {
            column += 1;
        }
    }
    (line, column)
}

/// The dotted keys of `doc` that set permission rules, in file order. A key sets them whatever
/// its value, so an unexpected value fails closed.
fn rights_keys(doc: &Map<String, Value>) -> Vec<String> {
    let is_rights = |key: &String| RIGHTS_KEYS.contains(&key.as_str());
    let mut keys = Vec::new();
    for (key, value) in doc {
        if is_rights(key) {
            keys.push(key.clone());
        } else if let Value::Object(entries) = value
            && AGENT_TABLES.contains(&key.as_str())
        {
            for (entry, settings) in entries {
                if let Value::Object(settings) = settings {
                    keys.extend(
                        settings
                            .keys()
                            .filter(|k| is_rights(k))
                            .map(|k| format!("{key}.{entry}.{k}")),
                    );
                }
            }
        }
    }
    keys
}

/// Whether a value holds something: not null, and not an empty string, list or object.
fn holds(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(text) => !text.is_empty(),
        Value::Array(items) => !items.is_empty(),
        Value::Object(members) => !members.is_empty(),
        Value::Bool(_) | Value::Number(_) => true,
    }
}

/// The `.md` files under the agent directories of every config directory, in directory order,
/// with a folder it can't check in its place. A file or folder a folder link reaches again (the
/// same name, and the same text for a file it can read, as one already found) counts once
/// (DECISIONS 105, amended).
fn markdown_agents(ctx: &ProviderContext, dirs: &[String]) -> Vec<MarkdownAgent> {
    let mut agents = Vec::new();
    for dir in dirs {
        for root in AGENT_DIRS.map(|sub| join(dir, sub)) {
            let mut read = Vec::new();
            for found in markdown_files(ctx.fs, &root) {
                let path = match found.relative.is_empty() {
                    true => root.clone(),
                    false => join(&root, &found.relative),
                };
                if let Some(unread) = found.unread {
                    // A folder it can't list, reached again through a link, is the same problem.
                    let key = matches!(unread, Unread::Unlisted).then(|| {
                        let folder = base_name(&found.relative);
                        (format!("list {folder}"), String::new(), found.linked)
                    });
                    read.push((
                        key,
                        MarkdownAgent {
                            path,
                            name: String::new(),
                            sets_rules: Err(unread),
                        },
                    ));
                    continue;
                }
                if is_recorded(ctx, &path) {
                    continue;
                }
                let name = found
                    .relative
                    .strip_suffix(".md")
                    .unwrap_or(&found.relative)
                    .to_string();
                // A file is known by its name and text, or by its name when it can't be read.
                let file = base_name(&name);
                let (key, sets_rules) = match ctx.fs.read(&path) {
                    Ok(None) => continue,
                    Ok(Some(text)) => (
                        (format!("file {file}"), text.clone()),
                        sets_rules(text).map_err(Unread::At),
                    ),
                    Err(_) => ((format!("read {file}"), String::new()), Err(Unread::Failed)),
                };
                let key = Some((key.0, key.1, found.linked));
                read.push((
                    key,
                    MarkdownAgent {
                        path,
                        name,
                        sets_rules,
                    },
                ));
            }
            // What a folder link reaches again (the same file or folder, by name, or by name and
            // text) is one row; what's reached without a link comes first, so a link never hides
            // one of them (DECISIONS 105, amended).
            let mut seen: Vec<(String, String)> = read
                .iter()
                .filter_map(|(key, _)| key.as_ref())
                .filter(|(_, _, linked)| !linked)
                .map(|(name, text, _)| (name.clone(), text.clone()))
                .collect();
            for (key, agent) in read {
                if let Some((name, text, true)) = key {
                    let key = (name, text);
                    if seen.contains(&key) {
                        continue;
                    }
                    seen.push(key);
                }
                agents.push(agent);
            }
        }
    }
    agents
}

/// The last part of a markdown agent's name: `helper` for `team/helper`.
fn base_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}

/// What [`markdown_files`] finds under an agent folder.
struct Found {
    /// Relative to the agent folder; `""` for the folder itself.
    relative: String,
    /// Why it can't be checked, for a folder.
    unread: Option<Unread>,
    /// Reached through a folder link.
    linked: bool,
}

/// The paths under `root`, sorted: the files and symlinks whose name ends with `.md`, and the
/// folders it couldn't list. Folder links are followed [`LINKS`] deep, and at most [`FOLDERS`]
/// folders are listed, breadth first and in name order. Past either limit `root` fails closed
/// with one row: the budget's, or else the first link too deep (DECISIONS 105, amended).
fn markdown_files(fs: &dyn FileSystem, root: &str) -> Vec<Found> {
    let mut found = Vec::new();
    // Breadth first, in name order: what a link loop reaches again is reached first at its
    // shallowest path, and the budget is spent level by level.
    let mut queue = VecDeque::from([(String::new(), 0)]);
    let mut listed = 0;
    let mut too_deep: Option<String> = None;
    let mut over_budget = false;
    while let Some((prefix, links)) = queue.pop_front() {
        if listed == FOLDERS {
            over_budget = true;
            break;
        }
        listed += 1;
        let dir = match prefix.is_empty() {
            true => root.to_string(),
            false => join(root, &prefix),
        };
        let entries = match fs.entries(&dir) {
            Ok(entries) => entries.unwrap_or_default(),
            Err(_) => {
                found.push(Found {
                    relative: prefix,
                    unread: Some(Unread::Unlisted),
                    linked: links > 0,
                });
                continue;
            }
        };
        let mut folders = Vec::new();
        for entry in entries {
            let relative = match prefix.is_empty() {
                true => entry.name.clone(),
                false => format!("{prefix}/{}", entry.name),
            };
            match entry.kind {
                EntryKind::Dir => folders.push((relative, links)),
                EntryKind::File | EntryKind::Symlink if relative.ends_with(".md") => {
                    found.push(Found {
                        relative,
                        unread: None,
                        linked: links > 0,
                    });
                }
                EntryKind::Symlink if links < LINKS => folders.push((relative, links + 1)),
                EntryKind::Symlink => {
                    too_deep.get_or_insert(relative);
                }
                _ => {}
            }
        }
        queue.extend(folders);
    }
    let fails = match (over_budget, too_deep) {
        (true, _) => Some((String::new(), Unread::Budget)),
        (false, Some(relative)) => Some((relative, Unread::Links)),
        (false, None) => None,
    };
    found.extend(fails.map(|(relative, unread)| Found {
        relative,
        unread: Some(unread),
        linked: false,
    }));
    found.sort_by(|a, b| a.relative.cmp(&b.relative));
    found
}

/// Whether a markdown agent's front matter has a top-level key that sets permission rules; no
/// front matter has none. The kit reads front matter from a skill's `SKILL.md`, so the agent's
/// text goes in as one.
fn sets_rules(text: String) -> std::result::Result<bool, Position> {
    let file = SkillSpec {
        name: String::new(),
        files: vec![SkillFile {
            path: "SKILL.md".into(),
            content: text,
        }],
    };
    match front_matter(&file) {
        Ok(found) => Ok(found
            .other
            .iter()
            .any(|(key, _)| RIGHTS_KEYS.contains(&key.as_str()))),
        Err(FrontMatterProblem::Missing) => Ok(false),
        Err(FrontMatterProblem::Invalid { line, column }) => Err((line, column)),
    }
}
