//! A read-only look at what Grok Build loads besides the agent's workspace (M8 spec §9.8, §2.5):
//! its config layers, the files it reads for Claude and Cursor compatibility, instructions and
//! skills from the home, the workspace and its parents up to the repository root, macOS managed
//! preferences, and the variables that change its settings. It reads through `ctx.fs` only,
//! never runs `grok`, and never reports a file state records for the agent.
//!
//! A file or folder it can't read is a row, never a failure: the error of the row that reads it
//! when it could undo one of the agent's rules, else `grok-build/unreadable`. Text quoted from
//! your files (rules, modes, server names) goes through the kit's secret check first, a Grok home
//! whose path looks like a secret is named through `GROK_HOME`, and `GROK_HOME` is read as Grok
//! Build reads it (`xai-dirs`): as it is, so a relative value is a folder of `W`, where `grok`
//! runs, and a `~` one may be too.

use escadre_provider::kit::diagnostics::{self, agent_path};
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret, quotable, quoted};
use escadre_provider::kit::inspect::{first_apply, is_recorded, other_skills};
use escadre_provider::kit::paths::{self, HomeVar, ancestors, join, lexical};
use escadre_provider::kit::rights::{Level, effective, level, unlisted};
use escadre_provider::{
    AgentSpec, BuiltinRight, Diagnostic, DirEntry, EntryKind, ProviderContext, Right,
};

use crate::NAME;
use crate::sources::{self, At, Settings};

/// The variable that moves Grok Build's home `H`.
pub(crate) const VAR: &str = "GROK_HOME";

/// The instruction files Grok Build reads in a directory, in its order (UG-RULES L17-26).
const INSTRUCTIONS: [&str; 6] = [
    "Agents.md",
    "Claude.md",
    "CLAUDE.md",
    "CLAUDE.local.md",
    "AGENT.md",
    "AGENTS.md",
];

/// The rules directories Grok Build scans in each project directory.
const RULES: [&str; 3] = [".grok/rules", ".claude/rules", ".cursor/rules"];

/// The stored modes in which Grok Build still asks before what the agent leaves to it.
const ASKING_MODES: [&str; 3] = ["default", "plan", "dontAsk"];

/// The macOS managed preferences domain Grok Build reads after `/etc/grok/requirements.toml`
/// (DECISIONS 116), as a file of `/Library/Managed Preferences` or of a user's folder there.
const PREFERENCES: &str = "/Library/Managed Preferences";
const PLIST: &str = "ai.x.grok.plist";

const CLAUDE_INSTRUCTIONS: &str =
    "empty it, or turn off grok-build's Claude compatibility for instructions";
const CURSOR_INSTRUCTIONS: &str =
    "empty it, or turn off grok-build's Cursor compatibility for instructions";

/// The fix of every row for a file that doesn't parse.
const FIX_LINE: &str = "fix that line, then rerun";

/// The fix of every row for something `inspect` couldn't open.
const READABLE: &str = "make it readable, then rerun escadre plan";

/// Grok Build's home `H`: `GROK_HOME`, or `<home>/.grok` (M8 spec §9.1). Grok Build reads a
/// non-empty `GROK_HOME` as written (`xai-dirs`, `resolve_grok_home_from`; DECISIONS 118, 119
/// (b)), so it isn't trimmed: only an absolute value, or one whose `~` expands to one, is a
/// path; anything else is `Relative`. `Unset` never comes back.
pub(crate) fn grok_home(ctx: &ProviderContext) -> HomeVar {
    let value = ctx.env.get(VAR).map_or("", String::as_str);
    if value.is_empty() {
        return HomeVar::Path(join(&ctx.home, ".grok"));
    }
    // Without a home, `~` can't be expanded: fail closed.
    if value.starts_with('~') && ctx.home.trim_end_matches('/').is_empty() {
        return HomeVar::Relative;
    }
    let expanded = paths::expand(value, &ctx.home);
    if !expanded.starts_with('/') {
        return HomeVar::Relative;
    }
    match expanded.trim_end_matches('/') {
        "" => HomeVar::Path("/".into()),
        trimmed => HomeVar::Path(trimmed.to_string()),
    }
}

/// §9.8's rows in its order, then the files it skipped and a relative `GROK_HOME` (§2.7). An
/// agent without a workspace gets nothing: `check` already stops it.
pub fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Vec<Diagnostic> {
    let Some(w) = agent.workspace.as_deref() else {
        return Vec::new();
    };
    let look = Look::new(agent, ctx, w.trim_end_matches('/'));
    let mut report = Report::default();
    look.permission_mode(&mut report);
    look.sandbox_bash(&mut report);
    look.tool_defined_twice(&mut report);
    look.user_rights(&mut report);
    look.config_overlay(&mut report);
    look.needs_trust(&mut report);
    look.user_tools(&mut report);
    look.compat_tools(&mut report);
    look.user_instructions(&mut report);
    look.workspace_instructions(&mut report);
    look.parent_instructions(&mut report);
    look.parent_config(&mut report);
    look.managed(&mut report);
    look.other_skills(&mut report);
    look.unreadable(&mut report);
    if look.relative {
        report.push(diagnostics::relative_home_read(NAME, &agent.name, VAR));
    }
    report.found
}

/// What `inspect` found, and the files that don't parse that a row already reported.
#[derive(Default)]
struct Report {
    found: Vec<Diagnostic>,
    covered: Vec<String>,
}

impl Report {
    fn push(&mut self, diagnostic: Diagnostic) {
        self.found.push(diagnostic);
    }
}

/// Which compatibility turns a file's MCP servers on.
#[derive(Clone, Copy)]
enum Compat {
    Claude,
    Cursor,
}

/// Why a file can't be checked.
#[derive(Clone, Copy)]
enum Unread {
    /// It doesn't parse there.
    At(At),
    /// Reading it failed.
    Failed,
}

/// One file `inspect` read, parsed or not.
struct File {
    path: String,
    settings: Result<Settings, Unread>,
}

/// A place Grok Build's home `H` may be.
struct Home {
    path: String,
    /// Read in `W`: a relative `GROK_HOME`, or one starting with `~`, which Grok Build doesn't
    /// expand.
    literal: bool,
    /// Its path looks like a secret, so rows name it through `GROK_HOME` (DECISIONS 98 (f)).
    hidden: bool,
}

/// A config layer (§9.1), and the home it belongs to (`None` for the system ones).
struct Layer {
    file: File,
    home: Option<usize>,
    /// `H/config.toml`, the user config.
    user: bool,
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

/// What an allow rule lets the agent do without asking that it relies on Grok Build asking about.
enum Widens {
    /// `Bash…`: shell commands, the first word of its command when it has one.
    Shell(String),
    /// `Edit…`.
    FilesWrite,
    /// `WebFetch…`, which `grok-build` can't allow.
    WebFetch,
    /// `MCPTool(<s>__*)` on the agent's server.
    Server(String),
    /// `MCPTool(<s>__<t>)` on one tool of the agent's server.
    Tool(String, String),
}

/// The files `inspect` read for the agent.
struct Look<'a> {
    agent: &'a AgentSpec,
    ctx: &'a ProviderContext<'a>,
    w: &'a str,
    home: String,
    /// Where `H` may be, first the one §2.5 reads.
    homes: Vec<Home>,
    /// `GROK_HOME` isn't an absolute path.
    relative: bool,
    /// The config layers that exist, lowest first (§9.1), each home's at its rank.
    layers: Vec<Layer>,
    compat: Vec<(File, Compat)>,
    /// The ancestors of `W` up to the repository root, nearest first.
    parents: Vec<String>,
    /// Their `.grok/config.toml`, where they have one.
    parent_configs: Vec<File>,
    /// `W/.claude/settings.local.json`.
    local: Option<File>,
    /// The `.git` entries it couldn't check while looking for the repository root.
    unchecked: Vec<String>,
}

fn mcp(server: &str, name: &str) -> Right {
    Right::Mcp {
        tool: server.into(),
        name: name.into(),
    }
}

/// `: a, b`, the names of `texts` a row may quote (empty when none can be), and ` NOT_SHOWN`
/// when [`quotable`] left one out, for a row that goes on after them.
fn names<S: AsRef<str>>(texts: &[S]) -> (String, String) {
    let (listed, hidden) = quotable(texts);
    match listed.is_empty() {
        true => (String::new(), hidden),
        false => (format!(": {listed}"), hidden),
    }
}

impl<'a> Look<'a> {
    fn new(agent: &'a AgentSpec, ctx: &'a ProviderContext<'a>, w: &'a str) -> Look<'a> {
        let mut look = Look {
            agent,
            ctx,
            w,
            home: ctx.home.trim_end_matches('/').to_string(),
            homes: Vec::new(),
            relative: false,
            layers: Vec::new(),
            compat: Vec::new(),
            parents: Vec::new(),
            parent_configs: Vec::new(),
            local: None,
            unchecked: Vec::new(),
        };
        look.homes = look.grok_homes();
        look.layers = look.read_layers();
        for (path, kind) in [
            (join(&look.home, ".claude.json"), Compat::Claude),
            (join(w, ".mcp.json"), Compat::Claude),
            (join(w, ".cursor/mcp.json"), Compat::Cursor),
        ] {
            if let Some(file) = look.read(&path, sources::mcp_json) {
                look.compat.push((file, kind));
            }
        }
        let root = look.repo_root();
        look.parents = paths::up_to(w, root.as_deref());
        let users = look.user_paths();
        for parent in look.parents.clone() {
            let path = join(&parent, ".grok/config.toml");
            // A repository at the home holds the user config, which is already a layer.
            if !users.contains(&path)
                && let Some(file) = look.read(&path, sources::toml)
            {
                look.parent_configs.push(file);
            }
        }
        look.local = look.read(
            &join(w, ".claude/settings.local.json"),
            sources::claude_settings,
        );
        look
    }

    /// Where `H` is: `GROK_HOME`, or `<home>/.grok`. Grok Build takes the variable as it is
    /// (`xai-dirs`, `resolve_grok_home_from`), so one that isn't absolute warns
    /// `grok-build/relative-home` and is read in `W`, where `grok` runs, with its `.` and `..`
    /// resolved (DECISIONS 105 (b), 109); one that starts with `~` is read against your home
    /// and, since Grok Build doesn't expand it, as the folder `~` in `W` too (DECISIONS 114 (b)).
    fn grok_homes(&mut self) -> Vec<Home> {
        let ctx = self.ctx;
        let raw = ctx.env.get(VAR).map_or("", String::as_str);
        let in_w = || lexical(&join(self.w, raw));
        let places = match grok_home(ctx) {
            HomeVar::Path(path) if raw.starts_with('~') => vec![(path, false), (in_w(), true)],
            HomeVar::Path(path) => vec![(path, false)],
            HomeVar::Unset => vec![(join(&ctx.home, ".grok"), false)],
            HomeVar::Relative => {
                self.relative = true;
                vec![(in_w(), true)]
            }
        };
        places
            .into_iter()
            .map(|(path, literal)| Home {
                hidden: looks_secret(&paths::shown(ctx, &path)),
                path,
                literal,
            })
            .collect()
    }

    /// The layers of §9.1 that exist, lowest first: `/etc/grok/managed_config.toml`, then each
    /// home's `managed_config.toml`, `config.toml` and `requirements.toml`, then
    /// `/etc/grok/requirements.toml`.
    fn read_layers(&self) -> Vec<Layer> {
        let mut places = vec![(
            paths::system(self.ctx, "/etc/grok/managed_config.toml"),
            None,
        )];
        for name in ["managed_config.toml", "config.toml", "requirements.toml"] {
            for (i, home) in self.homes.iter().enumerate() {
                places.push((join(&home.path, name), Some(i)));
            }
        }
        places.push((paths::system(self.ctx, "/etc/grok/requirements.toml"), None));
        let users = self.user_paths();
        places
            .into_iter()
            .filter_map(|(path, home)| {
                let user = users.contains(&path);
                self.read(&path, sources::toml)
                    .map(|file| Layer { file, home, user })
            })
            .collect()
    }

    /// Each home's user config, `H/config.toml`.
    fn user_paths(&self) -> Vec<String> {
        self.homes
            .iter()
            .map(|home| join(&home.path, "config.toml"))
            .collect()
    }

    /// The file at `path`, parsed with `parse`. `None` when it's missing, or when state records
    /// it for the agent, so it's never foreign. One it can't read is kept as such.
    fn read(&self, path: &str, parse: fn(&str) -> Result<Settings, At>) -> Option<File> {
        if is_recorded(self.ctx, path) {
            return None;
        }
        let settings = match self.ctx.fs.read(path) {
            Ok(None) => return None,
            Ok(Some(text)) => parse(&text).map_err(Unread::At),
            Err(_) => Err(Unread::Failed),
        };
        Some(File {
            path: path.to_string(),
            settings,
        })
    }

    /// The repository root `R` (§2.5): the nearest of `W` and its ancestors holding a `.git`. A
    /// `.git` it can't check may be one, so without a root above it, the farthest of those is
    /// taken, which only reads more parents.
    fn repo_root(&mut self) -> Option<String> {
        let mut maybe = None;
        for dir in std::iter::once(self.w.to_string()).chain(ancestors(self.w)) {
            let git = join(&dir, ".git");
            match self.ctx.fs.exists(&git) {
                Ok(true) => return Some(dir),
                Ok(false) => {}
                Err(_) => {
                    self.unchecked.push(git);
                    maybe = Some(dir);
                }
            }
        }
        maybe
    }

    fn name(&self) -> &str {
        &self.agent.name
    }

    /// How rows name `path`: as `kit::paths::shown` gives it or, under a hidden `H`, by what it
    /// is in `GROK_HOME`.
    fn named(&self, path: &str, folder: bool) -> Named {
        let under = self
            .homes
            .iter()
            .filter(|home| home.hidden)
            .find_map(|home| {
                let rest = path.strip_prefix(home.path.as_str())?;
                (rest.is_empty() || rest.starts_with('/'))
                    .then(|| (rest.trim_start_matches('/'), home.literal))
            });
        let Some((rest, literal)) = under else {
            return Named {
                label: paths::shown(self.ctx, path),
                hidden: false,
            };
        };
        let mut label = match (rest.is_empty(), folder) {
            (true, _) => format!("the folder {VAR} names"),
            (false, true) => format!("the {rest} folder in {VAR}"),
            (false, false) => format!("the {rest} in {VAR}"),
        };
        if literal {
            label.push_str(&format!(", read in {}'s workspace", self.name()));
        }
        Named {
            label,
            hidden: true,
        }
    }

    fn error(&self, code: &str, message: String, fix: impl Into<String>) -> Diagnostic {
        Diagnostic::error(format!("{NAME}/{code}"), message)
            .with_fix(fix)
            .with_agent(self.name())
            .with_path(agent_path(self.name(), &[]))
    }

    fn warning(&self, code: &str, message: String, fix: impl Into<String>) -> Diagnostic {
        Diagnostic::warning(format!("{NAME}/{code}"), message)
            .with_fix(fix)
            .with_agent(self.name())
            .with_path(agent_path(self.name(), &[]))
    }

    /// `grok-build/unreadable`: `can't <verb> <path>, so Escadre skipped its checks`.
    fn skipped(&self, report: &mut Report, verb: &str, path: &str, folder: bool) {
        let named = self.named(path, folder);
        let message = format!(
            "can't {verb} {}, so Escadre skipped its checks",
            named.label
        );
        report.push(self.warning("unreadable", named.says(message), READABLE));
    }

    /// The entries of `dir`; none when it doesn't exist, or when it can't be listed, which is a
    /// row.
    fn entries(&self, report: &mut Report, dir: &str) -> Vec<DirEntry> {
        match self.ctx.fs.entries(dir) {
            Ok(entries) => entries.unwrap_or_default(),
            Err(_) => {
                self.skipped(report, "list", dir, true);
                Vec::new()
            }
        }
    }

    /// The names of [`INSTRUCTIONS`] that `dir` holds, by exact name (§2.5); none when it can't
    /// be listed, which is a row.
    fn instruction_files(&self, report: &mut Report, dir: &str) -> Vec<String> {
        match paths::exact_names(self.ctx.fs, dir, &INSTRUCTIONS) {
            Ok(names) => names,
            Err(_) => {
                self.skipped(report, "list", dir, true);
                Vec::new()
            }
        }
    }

    /// `code`'s error for `file`, which Escadre can't read, so it can't tell `what`.
    fn cant_tell(&self, report: &mut Report, code: &str, file: &File, unread: Unread, what: &str) {
        let named = self.named(&file.path, false);
        let (message, fix) = match unread {
            Unread::At(at) => (
                format!(
                    "can't read {}: line {}, column {}, so Escadre can't tell {what}",
                    named.label, at.line, at.column
                ),
                FIX_LINE,
            ),
            Unread::Failed => (
                format!("can't read {}, so Escadre can't tell {what}", named.label),
                READABLE,
            ),
        };
        report.push(self.error(code, named.says(message), fix));
        report.covered.push(file.path.clone());
    }

    /// The built-in `right` is unlisted, so the agent relies on Grok Build asking before it
    /// (`shell`, `files.write`, `web.fetch`).
    fn leaves(&self, right: BuiltinRight) -> bool {
        level(&self.agent.rights, &Right::Builtin(right)) == Level::Unlisted
    }

    /// "Relies on asking" (§9.8): an MCP right at `ask`, or `shell`, `files.write`, `web.fetch`
    /// or an MCP tool left unlisted.
    fn relies_on_asking(&self) -> bool {
        let is_mcp = |right: &Right| matches!(right, Right::Mcp { .. });
        [
            BuiltinRight::Shell,
            BuiltinRight::FilesWrite,
            BuiltinRight::WebFetch,
        ]
        .into_iter()
        .any(|right| self.leaves(right))
            || self.agent.rights.ask.iter().any(is_mcp)
            || unlisted(self.agent).iter().any(is_mcp)
    }

    /// The agent relies on asking before the tool `name` of its server `server`.
    fn asks_tool(&self, server: &str, name: &str) -> bool {
        matches!(
            effective(&self.agent.rights, &mcp(server, name)),
            Level::Ask | Level::Unlisted
        )
    }

    /// The agent relies on asking before some tool of its server `server`.
    fn asks_server(&self, server: &str) -> bool {
        self.asks_tool(server, "*")
            || self
                .agent
                .rights
                .ask
                .iter()
                .any(|right| matches!(right, Right::Mcp { tool, .. } if tool == server))
    }

    /// The agent's tools it has a right on at `ask` or `deny` (§2.7 "restricts"; `grok-build`
    /// writes nothing for an unlisted tool), in agent order.
    fn restricted(&self) -> Vec<&str> {
        let rights = &self.agent.rights;
        self.agent
            .tools
            .iter()
            .map(|tool| tool.name())
            .filter(|name| {
                rights
                    .ask
                    .iter()
                    .chain(&rights.deny)
                    .any(|right| matches!(right, Right::Mcp { tool, .. } if tool == name))
            })
            .collect()
    }

    /// The servers of `servers` that aren't the agent's tools.
    fn others<'s>(&self, servers: &'s [String]) -> Vec<&'s str> {
        servers
            .iter()
            .map(String::as_str)
            .filter(|server| !self.agent.tools.iter().any(|tool| tool.name() == *server))
            .collect()
    }

    /// The user configs, `H/config.toml` of each home.
    fn user_files(&self) -> impl Iterator<Item = &File> {
        self.layers
            .iter()
            .filter(|layer| layer.user)
            .map(|layer| &layer.file)
    }

    /// The layers in the order Grok Build stacks them for each place `H` may be: the system
    /// ones and that home's.
    fn stacks(&self) -> Vec<Vec<usize>> {
        (0..self.homes.len())
            .map(|i| {
                self.layers
                    .iter()
                    .enumerate()
                    .filter(|(_, layer)| layer.home.is_none_or(|home| home == i))
                    .map(|(at, _)| at)
                    .collect()
            })
            .collect()
    }

    /// Whether `dir` holds a file or a symlink, at any depth, that state doesn't record. Links
    /// count as files and are never followed; a folder it can't list is a row.
    fn holds_files(&self, report: &mut Report, dir: &str) -> bool {
        let mut stack = vec![dir.to_string()];
        while let Some(here) = stack.pop() {
            for entry in self.entries(report, &here) {
                let path = join(&here, &entry.name);
                match entry.kind {
                    EntryKind::Dir => stack.push(path),
                    EntryKind::File | EntryKind::Symlink if !is_recorded(self.ctx, &path) => {
                        return true;
                    }
                    _ => {}
                }
            }
        }
        false
    }

    /// The last layer that sets `permission_mode` wins (in each stack, when `H` may be in two
    /// places); a mode but `default`, `plan` and `dontAsk` runs some of what the agent relies on
    /// asking for.
    fn permission_mode(&self, report: &mut Report) {
        if !self.relies_on_asking() {
            return;
        }
        let winners: Vec<usize> = self
            .stacks()
            .into_iter()
            .filter_map(|stack| {
                stack.into_iter().rev().find(|&at| {
                    self.layers[at]
                        .file
                        .settings
                        .as_ref()
                        .is_ok_and(|settings| !settings.modes.is_empty())
                })
            })
            .collect();
        for (at, layer) in self.layers.iter().enumerate() {
            let file = &layer.file;
            let settings = match &file.settings {
                Err(unread) => {
                    let what = "which mode it starts grok-build in";
                    self.cant_tell(report, "permission-mode", file, *unread, what);
                    continue;
                }
                Ok(settings) if winners.contains(&at) => settings,
                Ok(_) => continue,
            };
            let Some(mode) = settings
                .modes
                .iter()
                .find(|mode| !ASKING_MODES.contains(&mode.as_str()))
            else {
                continue;
            };
            let what_runs = match mode.as_str() {
                "acceptEdits" => "edits run without asking",
                "bypassPermissions" => "only some ask rules hold",
                "auto" => "a safety check decides instead of you",
                _ => "Escadre can't tell what runs without asking",
            };
            let named = self.named(&file.path, false);
            let name = self.name();
            let message = match quoted(mode) {
                Some(mode) => format!(
                    "{} starts grok-build in {mode} mode, where {what_runs}, so {name} may change files without asking",
                    named.label
                ),
                None => format!(
                    "{} starts grok-build in a mode where {what_runs}, so {name} may change files without asking {NOT_SHOWN}",
                    named.label
                ),
            };
            report.push(self.error(
                "permission-mode",
                named.says(message),
                format!(
                    "remove permission_mode from {}, or allow those rights in escadre.yaml",
                    named.label
                ),
            ));
        }
    }

    /// While `shell` is unlisted: a sandbox profile on (the last layer's, or `GROK_SANDBOX`'s)
    /// skips bash prompts unless the last layer that sets `auto_allow_bash` sets it to `false`.
    fn sandbox_bash(&self, report: &mut Report) {
        if !self.leaves(BuiltinRight::Shell) {
            return;
        }
        for layer in &self.layers {
            if let Err(unread) = &layer.file.settings {
                let what = "whether grok-build skips bash prompts";
                self.cant_tell(report, "sandbox-bash", &layer.file, *unread, what);
            }
        }
        let variable = self
            .ctx
            .env
            .get("GROK_SANDBOX")
            .map(|value| value.trim())
            .is_some_and(|value| !value.is_empty() && value != "off");
        let skips = self.stacks().into_iter().any(|stack| {
            let parsed: Vec<&Settings> = stack
                .into_iter()
                .filter_map(|at| self.layers[at].file.settings.as_ref().ok())
                .collect();
            let profile = parsed
                .iter()
                .rev()
                .find_map(|settings| settings.profile.as_deref())
                .is_some_and(|profile| profile != "off");
            let prompts = parsed
                .iter()
                .rev()
                .find_map(|settings| settings.auto_allow_bash)
                == Some(false);
            (profile || variable) && !prompts
        });
        if skips {
            let user = self.named(&join(&self.homes[0].path, "config.toml"), false);
            report.push(self.error(
                "sandbox-bash",
                format!(
                    "grok-build skips bash prompts while its sandbox is on (sandbox.auto_allow_bash), so {} may run shell commands without asking",
                    self.name()
                ),
                format!(
                    "set auto_allow_bash = false under [sandbox] in {}, or allow shell in escadre.yaml",
                    user.label
                ),
            ));
        }
    }

    /// `H/config.toml`, the compat sources and the parents' `.grok/config.toml`, each tool the
    /// agent restricts in agent order.
    fn tool_defined_twice(&self, report: &mut Report) {
        let restricted = self.restricted();
        if restricted.is_empty() {
            return;
        }
        let files = self
            .user_files()
            .chain(self.compat.iter().map(|(file, _)| file))
            .chain(&self.parent_configs);
        for file in files {
            match &file.settings {
                Err(unread) => {
                    let what = "which MCP servers it defines";
                    self.cant_tell(report, "tool-defined-twice", file, *unread, what);
                }
                Ok(settings) => {
                    let named = self.named(&file.path, false);
                    for tool in &restricted {
                        if settings.servers.iter().any(|server| server == tool) {
                            let row = diagnostics::tool_defined_twice(
                                NAME,
                                self.name(),
                                &named.label,
                                tool,
                            );
                            report.push(Diagnostic {
                                message: named.says(row.message.clone()),
                                ..row
                            });
                        }
                    }
                }
            }
        }
    }

    /// The allow rules of the layers, the parents' `.grok/config.toml` and
    /// `W/.claude/settings.local.json`, in that order and each once: an error for each that can
    /// match what the agent relies on asking for, then one warning for the others. A rule that
    /// looks like a secret is never quoted (R13).
    fn user_rights(&self, report: &mut Report) {
        let relies = self.relies_on_asking();
        let files = self
            .layers
            .iter()
            .map(|layer| &layer.file)
            .chain(&self.parent_configs)
            .chain(&self.local);
        let mut seen: Vec<&str> = Vec::new();
        let mut others = Vec::new();
        for file in files {
            let settings = match &file.settings {
                Err(unread) if relies => {
                    self.cant_tell(report, "user-rights", file, *unread, "what it allows");
                    continue;
                }
                Err(_) => continue,
                Ok(settings) => settings,
            };
            for rule in &settings.allows {
                if seen.contains(&rule.as_str()) {
                    continue;
                }
                seen.push(rule);
                match self.widens(rule) {
                    Some(widens) => report.push(self.widening(rule, widens)),
                    None => others.push(rule.as_str()),
                }
            }
        }
        if !others.is_empty() {
            let (shown, hidden) = quotable(&others);
            let message = match shown.is_empty() {
                true => format!("your grok-build config also allows other rules{hidden}"),
                false => format!("your grok-build config also allows: {shown}{hidden}"),
            };
            report.push(self.warning(
                "user-rights",
                message,
                "remove them, or deny them in escadre.yaml",
            ));
        }
    }

    /// The `grok-build/user-rights` error for `rule`, which `widens`; quoted only when it doesn't
    /// look like a secret.
    fn widening(&self, rule: &str, widens: Widens) -> Diagnostic {
        let name = self.name();
        let shell = "remove it there, or allow shell in escadre.yaml".to_string();
        let files = "remove it there, or allow files.write in escadre.yaml".to_string();
        let there = "remove it there".to_string();
        let server_fix =
            |server: &str| format!("remove it there, or allow {server}.* in escadre.yaml");
        let Some(rule) = quoted(rule) else {
            let (runs, fix) = match widens {
                Widens::Shell(_) => ("run shell commands".to_string(), shell),
                Widens::FilesWrite => ("edit files".into(), files),
                Widens::WebFetch => ("fetch web pages".into(), there),
                Widens::Server(server) => (format!("use {server}'s tools"), server_fix(&server)),
                Widens::Tool(server, _) => (format!("use one of {server}'s tools"), there),
            };
            return self.error(
                "user-rights",
                format!(
                    "your grok-build config allows a rule {NOT_SHOWN}, so {name} may {runs} without asking"
                ),
                fix,
            );
        };
        let (runs, fix) = match widens {
            Widens::Shell(word) => {
                // The rule passed the secret check, and the word is one of its parts.
                let word = if word.is_empty() { "shell" } else { &word };
                (format!("runs {word} commands"), shell)
            }
            Widens::FilesWrite => ("edits files".into(), files),
            Widens::WebFetch => ("fetches web pages".into(), there),
            Widens::Server(server) => (format!("uses {server}'s tools"), server_fix(&server)),
            Widens::Tool(server, tool) => (
                format!("uses {server}.{tool}"),
                format!("remove it there, or allow {server}.{tool} in escadre.yaml"),
            ),
        };
        self.error(
            "user-rights",
            format!("your grok-build config allows {rule}, so {name} {runs} without asking"),
            fix,
        )
    }

    /// What `rule` lets the agent do without asking that it relies on Grok Build asking about,
    /// or `None` when it matches none of that.
    fn widens(&self, rule: &str) -> Option<Widens> {
        if rule.starts_with("Bash") && self.leaves(BuiltinRight::Shell) {
            let command = rule.strip_prefix("Bash(").unwrap_or_default().trim_start();
            let word: String = command
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
                .collect();
            return Some(Widens::Shell(word));
        }
        if rule.starts_with("Edit") && self.leaves(BuiltinRight::FilesWrite) {
            return Some(Widens::FilesWrite);
        }
        if rule.starts_with("WebFetch") && self.leaves(BuiltinRight::WebFetch) {
            return Some(Widens::WebFetch);
        }
        // A bare `MCPTool` is a tool-wide wildcard (DECISIONS 119 (a)).
        let inside = match rule {
            "MCPTool" => "*",
            _ => rule.strip_prefix("MCPTool(")?,
        };
        let inside = inside.strip_suffix(')').unwrap_or(inside);
        let (server, tool) = inside.split_once("__").unwrap_or((inside, "*"));
        let glob = |text: &str| text.is_empty() || text.contains(['*', '?', '[']);
        self.agent
            .tools
            .iter()
            .map(|t| t.name())
            .filter(|name| glob(server) || *name == server)
            .find_map(|name| {
                if glob(tool) {
                    self.asks_server(name)
                        .then(|| Widens::Server(name.to_string()))
                } else {
                    self.asks_tool(name, tool)
                        .then(|| Widens::Tool(name.to_string(), tool.to_string()))
                }
            })
    }

    fn config_overlay(&self, report: &mut Report) {
        if !self.relies_on_asking() {
            return;
        }
        for var in ["GROK_CONFIG", "GROK_CONFIG_PATH"] {
            if self.ctx.env_present.contains(var) {
                report.push(self.error(
                    "config-overlay",
                    format!(
                        "{var} is set on this host, and it can change grok-build's settings in ways Escadre can't check"
                    ),
                    "unset it where you run grok",
                ));
            }
        }
    }

    fn needs_trust(&self, report: &mut Report) {
        if first_apply(self.ctx) {
            report.push(self.warning(
                "needs-trust",
                format!(
                    "grok-build loads {}'s AGENTS.md, skills and MCP servers only once you trust {}",
                    self.name(),
                    paths::shown(self.ctx, self.w)
                ),
                "trust the folder when grok asks, or start it with grok --trust",
            ));
        }
    }

    /// Each user config's servers that aren't the agent's tools, those that look like a secret
    /// left out (R13).
    fn user_tools(&self, report: &mut Report) {
        for file in self.user_files() {
            let Ok(settings) = &file.settings else {
                continue;
            };
            let others = self.others(&settings.servers);
            if others.is_empty() {
                continue;
            }
            let (listed, hidden) = names(&others);
            let named = self.named(&file.path, false);
            let message = format!("your grok-build config also loads MCP servers{listed}{hidden}");
            report.push(self.warning(
                "user-tools",
                named.says(message),
                format!(
                    "remove them from {}, or add them to escadre.yaml",
                    named.label
                ),
            ));
        }
    }

    fn compat_tools(&self, report: &mut Report) {
        for (file, compat) in &self.compat {
            let Ok(settings) = &file.settings else {
                continue;
            };
            let others = self.others(&settings.servers);
            if others.is_empty() {
                continue;
            }
            let tool = match compat {
                Compat::Claude => "Claude",
                Compat::Cursor => "Cursor",
            };
            let (listed, hidden) = names(&others);
            let named = self.named(&file.path, false);
            let message = format!(
                "grok-build also loads MCP servers from {}{listed}{hidden}",
                named.label
            );
            report.push(self.warning(
                "compat-tools",
                named.says(message),
                format!(
                    "remove them there, or turn off grok-build's {tool} compatibility for MCP servers"
                ),
            ));
        }
    }

    /// The home's rules directories, each `H/rules/` first, then the instruction files of
    /// `~/.claude/` that hold something.
    fn user_instructions(&self, report: &mut Report) {
        let adds = |file: &Named| {
            file.says(format!(
                "{} adds instructions to every grok-build agent on this machine",
                file.label
            ))
        };
        for (dir, fix) in self.user_rules() {
            if self.holds_files(report, &dir) {
                let named = self.named(&dir, true);
                report.push(self.warning("user-instructions", adds(&named), fix));
            }
        }
        let claude = join(&self.home, ".claude");
        let listed = self.entries(report, &claude);
        for name in INSTRUCTIONS {
            let path = join(&claude, name);
            let is_file = listed.iter().any(|entry| {
                entry.name == name && matches!(entry.kind, EntryKind::File | EntryKind::Symlink)
            });
            if !is_file || is_recorded(self.ctx, &path) {
                continue;
            }
            match self.ctx.fs.read(&path) {
                Ok(Some(text)) if !text.trim().is_empty() => {
                    let named = self.named(&path, false);
                    report.push(self.warning(
                        "user-instructions",
                        adds(&named),
                        CLAUDE_INSTRUCTIONS,
                    ));
                }
                Ok(_) => {}
                Err(_) => self.skipped(report, "read", &path, false),
            }
        }
    }

    /// Each `H/rules/`, then `~/.claude/rules/` and `~/.cursor/rules/`, each folder once, with
    /// the fix each one's warning gives.
    fn user_rules(&self) -> Vec<(String, &'static str)> {
        let mut dirs: Vec<(String, &'static str)> = Vec::new();
        let own = self.homes.iter().map(|home| {
            (
                join(&home.path, "rules"),
                "empty it, or move its content into a role file",
            )
        });
        let compat = [
            (join(&self.home, ".claude/rules"), CLAUDE_INSTRUCTIONS),
            (join(&self.home, ".cursor/rules"), CURSOR_INSTRUCTIONS),
        ];
        for (dir, fix) in own.chain(compat) {
            if !dirs.iter().any(|(seen, _)| *seen == dir) {
                dirs.push((dir, fix));
            }
        }
        dirs
    }

    /// The instruction files of `W` other than Escadre's `AGENTS.md`, by exact name, then its
    /// rules directories that hold files.
    fn workspace_instructions(&self, report: &mut Report) {
        let adds = |what: &str| {
            self.warning(
                "workspace-instructions",
                format!(
                    "{what} in {}'s workspace adds instructions that aren't in escadre.yaml",
                    self.name()
                ),
                "delete it, or move its content into the role file",
            )
        };
        for name in self.instruction_files(report, self.w) {
            if name != "AGENTS.md" && !is_recorded(self.ctx, &join(self.w, &name)) {
                report.push(adds(&name));
            }
        }
        for rules in RULES {
            if self.holds_files(report, &join(self.w, rules)) {
                report.push(adds(rules));
            }
        }
    }

    /// Each parent up to the repository root, nearest first: its instruction files by exact
    /// name, then its rules directories that hold files. A rules directory the home's row
    /// already checks isn't checked again.
    fn parent_instructions(&self, report: &mut Report) {
        let user_rules = self.user_rules();
        let gives = |path: &str| {
            let named = self.named(path, false);
            let message = format!("{} also gives {} instructions", named.label, self.name());
            self.warning(
                "parent-instructions",
                named.says(message),
                format!("move it, or move {}'s workspace", self.name()),
            )
        };
        for parent in &self.parents {
            for name in self.instruction_files(report, parent) {
                let path = join(parent, &name);
                if !is_recorded(self.ctx, &path) {
                    report.push(gives(&path));
                }
            }
            for rules in RULES {
                let dir = join(parent, rules);
                if !user_rules.iter().any(|(user, _)| *user == dir)
                    && self.holds_files(report, &dir)
                {
                    report.push(gives(&dir));
                }
            }
        }
    }

    fn parent_config(&self, report: &mut Report) {
        for file in &self.parent_configs {
            let named = self.named(&file.path, false);
            let message = format!("{} also applies to {}", named.label, self.name());
            report.push(self.warning(
                "parent-config",
                named.says(message),
                "move its settings into escadre.yaml, or remove it",
            ));
        }
    }

    /// Every layer but a user config is a managed config or a `requirements.toml`; then the
    /// macOS managed preferences, which `inspect` can't read (DECISIONS 116).
    fn managed(&self, report: &mut Report) {
        for layer in self.layers.iter().filter(|layer| !layer.user) {
            let named = self.named(&layer.file.path, false);
            let message = format!(
                "{} holds managed settings that can override what Escadre writes",
                named.label
            );
            report.push(self.warning(
                "managed",
                named.says(message),
                "review them with whoever manages this machine",
            ));
        }
        let prefs = paths::system(self.ctx, PREFERENCES);
        self.preferences(report, &join(&prefs, PLIST));
        for entry in self.entries(report, &prefs) {
            if matches!(entry.kind, EntryKind::Dir | EntryKind::Symlink) {
                self.preferences(report, &join(&join(&prefs, &entry.name), PLIST));
            }
        }
    }

    /// `grok-build/managed` when the managed preferences file `plist` exists: an exists check
    /// only, since it's a binary plist (DECISIONS 116).
    fn preferences(&self, report: &mut Report, plist: &str) {
        match self.ctx.fs.exists(plist) {
            Ok(true) => {}
            Ok(false) => return,
            Err(_) => return self.skipped(report, "check", plist, false),
        }
        let shown = paths::shown(self.ctx, plist);
        // A user's folder name could look like a secret.
        let (file, hidden) = match looks_secret(&shown) {
            true => (
                format!("a user's {PLIST} in {PREFERENCES}"),
                format!(" {NOT_SHOWN}"),
            ),
            false => (shown, String::new()),
        };
        report.push(self.warning(
            "managed",
            format!(
                "{file} holds managed settings that can override what Escadre writes, and Escadre can't read them{hidden}"
            ),
            "review them with whoever manages this machine",
        ));
    }

    /// `W/.claude/skills/`, `W/.cursor/skills/`, each `H/skills/` and `<home>/.agents/skills/`,
    /// each folder once. A home's is named like its other files.
    fn other_skills(&self, report: &mut Report) {
        let mut dirs = vec![
            join(self.w, ".claude/skills"),
            join(self.w, ".cursor/skills"),
        ];
        let own: Vec<String> = self
            .homes
            .iter()
            .map(|home| join(&home.path, "skills"))
            .collect();
        dirs.extend(own.iter().cloned());
        dirs.push(join(&self.home, ".agents/skills"));
        let code = format!("{NAME}/other-skills");
        let mut seen: Vec<String> = Vec::new();
        for dir in dirs {
            if seen.contains(&dir) {
                continue;
            }
            match other_skills(&code, self.ctx, self.agent, &dir, &[]) {
                Ok(None) => {}
                Ok(Some(row)) if !own.contains(&dir) => report.push(row),
                Ok(Some(row)) => {
                    let named = self.named(&dir, true);
                    let skills = row
                        .message
                        .split_once("doesn't describe: ")
                        .map_or("", |(_, skills)| skills);
                    let message = format!(
                        "{} adds skills escadre.yaml doesn't describe: {skills}",
                        named.label
                    );
                    report.push(Diagnostic {
                        message: named.says(message),
                        ..row
                    });
                }
                Err(_) => self.skipped(report, "list", &dir, true),
            }
            seen.push(dir);
        }
    }

    /// `grok-build/unreadable` for each file that doesn't parse or can't be read and that no row
    /// reported, in the order `inspect` read them, then for each `.git` it couldn't check.
    fn unreadable(&self, report: &mut Report) {
        let files = self
            .layers
            .iter()
            .map(|layer| &layer.file)
            .chain(self.compat.iter().map(|(file, _)| file))
            .chain(&self.parent_configs)
            .chain(&self.local);
        for file in files {
            let Err(unread) = &file.settings else {
                continue;
            };
            if report.covered.contains(&file.path) {
                continue;
            }
            match unread {
                Unread::At(at) => {
                    let named = self.named(&file.path, false);
                    let row = diagnostics::unreadable(
                        NAME,
                        self.name(),
                        &named.label,
                        at.line,
                        at.column,
                    );
                    report.push(Diagnostic {
                        message: named.says(row.message.clone()),
                        ..row
                    });
                }
                Unread::Failed => self.skipped(report, "read", &file.path, false),
            }
        }
        for git in &self.unchecked {
            self.skipped(report, "check", git, false);
        }
    }
}
