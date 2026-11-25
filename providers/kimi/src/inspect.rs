//! What Kimi Code loads for the agent besides what Escadre writes (M8 spec §8.8, §2.5): MCP
//! servers, agent files, instructions and skills of Kimi's home `K`, of your home and of the
//! repository around `W`. It reads through `ctx.fs` only, never runs `kimi` and never writes.
//!
//! Every row is a warning but `kimi/shared-value`. A file that doesn't parse is
//! `kimi/unreadable` with its line and column, and one it can't read, list or check is
//! `kimi/unreadable` too, never a failure. Server names from your files go through the kit's
//! secret check first, a `K` whose path looks like a secret is named by its variable, and a
//! relative `KIMI_CODE_HOME` is read in `W`, where Kimi opens it.

use escadre_provider::kit::diagnostics::{
    agent_path, experimental, relative_home_read, unreadable,
};
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret, quotable};
use escadre_provider::kit::inspect::{first_apply, is_recorded, other_skills};
use escadre_provider::kit::json_keys::{Syntax, value_at};
use escadre_provider::kit::paths::{HomeVar, ancestors, home_var, join, lexical, shown, up_to};
use escadre_provider::kit::skills::{FrontMatterProblem, front_matter};
use escadre_provider::kit::values::shared;
use escadre_provider::{
    AgentSpec, Diagnostic, DirEntry, EntryKind, ProviderContext, SkillFile, SkillSpec,
};
use serde_json::Value;

use crate::{MCP_JSON, rights, tools};

/// The variable that moves `K`.
const VAR: &str = "KIMI_CODE_HOME";

/// The fix of every row for something `inspect` couldn't open.
const READABLE: &str = "make it readable, then rerun escadre plan";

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

/// A place Kimi's home `K` may be.
struct Home {
    path: String,
    /// Read in `W`: a relative `KIMI_CODE_HOME`, or one starting with `~`, which Kimi doesn't
    /// expand.
    literal: bool,
    /// Its path looks like a secret, so rows name it through `KIMI_CODE_HOME` (DECISIONS 98 (f)).
    hidden: bool,
}

/// What one `inspect` reads, and the rows it gives so far, in order.
struct Look<'a> {
    agent: &'a AgentSpec,
    ctx: &'a ProviderContext<'a>,
    /// The agent's workspace `W`.
    w: &'a str,
    homes: Vec<Home>,
    /// `~/.agents`, which Kimi reads from your own home whatever `K` is.
    generic: String,
    /// The repository root `R`, when there is one and it isn't `W`.
    root: Option<String>,
    found: Vec<Diagnostic>,
}

pub(crate) fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Vec<Diagnostic> {
    // Without a workspace Kimi loads nothing for the agent, and `check` says so.
    let Some(w) = agent.workspace.as_deref() else {
        return Vec::new();
    };
    let mut look = Look {
        agent,
        ctx,
        w: w.trim_end_matches('/'),
        homes: Vec::new(),
        generic: join(&ctx.home, ".agents"),
        root: None,
        found: Vec::new(),
    };
    look.homes = look.kimi_homes();
    look.root = look.repo_root().filter(|root| root != look.w);
    look.mcp_files();
    look.secrets();
    look.agents();
    look.skills_root();
    look.instructions();
    look.skills();
    if first_apply(ctx) {
        let name = agent.name.as_str();
        look.found.push(experimental(
            "kimi",
            name,
            "workspaces it hasn't been asked to trust",
            &format!(
                "after apply, start {name} as kimi --agent-file shows, trust the folder if it asks, and check its tools"
            ),
            agent_path(name, &[]),
        ));
    }
    // A folder two rows reach (`K` in `W`, say) gives its row once.
    let mut rows: Vec<Diagnostic> = Vec::new();
    for row in look.found {
        if !rows.contains(&row) {
            rows.push(row);
        }
    }
    rows
}

impl Look<'_> {
    fn name(&self) -> &str {
        &self.agent.name
    }

    /// A warning on the agent, at `["agents", a]`.
    fn warn(&mut self, code: &str, message: String, fix: impl Into<String>) {
        let name = self.name();
        let row = Diagnostic::warning(code, message)
            .with_fix(fix)
            .with_agent(name)
            .with_path(agent_path(name, &[]));
        self.found.push(row);
    }

    /// Where `K` is (§8.1): `KIMI_CODE_HOME`, or `<home>/.kimi-code`. Kimi takes the variable as
    /// it is (`bootstrap.ts` L168-174), so a value that isn't absolute, a blank one included,
    /// warns `kimi/relative-home` and is read in `W`, where Kimi runs and opens it, with its `.`
    /// and `..` resolved (DECISIONS 105 (b), 109, 114 (c)); one that starts with `~` is read
    /// against your home and, since Kimi doesn't expand it, as the folder `~` in `W` too.
    fn kimi_homes(&mut self) -> Vec<Home> {
        let ctx = self.ctx;
        let raw = ctx.env.get(VAR).map_or("", |value| value.trim());
        let in_w = lexical(&join(self.w, raw));
        // Kimi reads a set but blank value as the folder it runs in: `??` only skips an unset
        // one (DECISIONS 114 (c)).
        let blank = ctx
            .env
            .get(VAR)
            .is_some_and(|value| value.trim().is_empty());
        let home = match blank {
            true => HomeVar::Relative,
            false => home_var(ctx, VAR),
        };
        let places = match home {
            HomeVar::Unset => vec![(join(&ctx.home, ".kimi-code"), false)],
            HomeVar::Path(path) if raw.starts_with('~') => vec![(path, false), (in_w, true)],
            HomeVar::Path(path) => vec![(path, false)],
            HomeVar::Relative => {
                let row = relative_home_read("kimi", self.name(), VAR);
                self.found.push(row);
                vec![(in_w, true)]
            }
        };
        places
            .into_iter()
            .map(|(path, literal)| Home {
                hidden: looks_secret(&shown(ctx, &path)),
                path,
                literal,
            })
            .collect()
    }

    /// How rows name `path`: as `kit::paths::shown` gives it or, under a hidden `K`, by what it
    /// is in `KIMI_CODE_HOME`.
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
            label.push_str(&format!(", read in {}'s workspace", self.name()));
        }
        Named {
            label,
            hidden: true,
        }
    }

    /// `kimi/unreadable`: `can't <verb> <path>, so Escadre skipped its checks`.
    fn skipped(&mut self, verb: &str, path: &str, folder: bool) {
        let named = self.named(path, folder);
        let message = format!(
            "can't {verb} {}, so Escadre skipped its checks",
            named.label
        );
        self.warn("kimi/unreadable", named.says(message), READABLE);
    }

    /// `kimi/unreadable` for the file at `path`, which doesn't parse at `line` and `column`.
    fn unparsed(&mut self, path: &str, line: usize, column: usize) {
        let named = self.named(path, false);
        let row = unreadable("kimi", self.name(), &named.label, line, column);
        self.found.push(Diagnostic {
            message: named.says(row.message.clone()),
            ..row
        });
    }

    /// The file at `path`; `None` when there's none, or when it can't be read, which is a row.
    fn read(&mut self, path: &str) -> Option<String> {
        match self.ctx.fs.read(path) {
            Ok(text) => text,
            Err(_) => {
                self.skipped("read", path, false);
                None
            }
        }
    }

    /// The entries of `dir`; none when it doesn't exist, or when it can't be listed, which is a
    /// row.
    fn entries(&mut self, dir: &str) -> Vec<DirEntry> {
        match self.ctx.fs.entries(dir) {
            Ok(entries) => entries.unwrap_or_default(),
            Err(_) => {
                self.skipped("list", dir, true);
                Vec::new()
            }
        }
    }

    /// The repository root `R` (§2.5): the nearest of `W` and its ancestors holding a `.git`. A
    /// `.git` it can't check is a row and passed over.
    fn repo_root(&mut self) -> Option<String> {
        for dir in std::iter::once(self.w.to_string()).chain(ancestors(self.w)) {
            let git = join(&dir, ".git");
            match self.ctx.fs.exists(&git) {
                Ok(true) => return Some(dir),
                Ok(false) => {}
                Err(_) => self.skipped("check", &git, false),
            }
        }
        None
    }

    /// `kimi/other-tools` for `K/mcp.json`, then `<P>/.mcp.json`, with `P` the repository root
    /// or `W` itself (§8.1).
    fn mcp_files(&mut self) {
        let mut files: Vec<String> = self
            .homes
            .iter()
            .map(|home| join(&home.path, "mcp.json"))
            .collect();
        files.push(join(self.root.as_deref().unwrap_or(self.w), ".mcp.json"));
        for file in files {
            self.other_tools(&file);
        }
    }

    /// `kimi/other-tools` for the servers the MCP file at `path` defines and Escadre doesn't
    /// write itself (a later file replaces a server of the same name, §8.1), in file order, those
    /// that look like a secret left out (DECISIONS 80, R13).
    fn other_tools(&mut self, path: &str) {
        if is_recorded(self.ctx, path) {
            return;
        }
        let Some(text) = self.read(path).filter(|text| !text.trim().is_empty()) else {
            return;
        };
        let value = match value_at(&text, Syntax::Json) {
            Ok(value) => value,
            Err((line, column)) => return self.unparsed(path, line, column),
        };
        let agent = self.agent;
        let ours = |server: &str| {
            agent
                .tools
                .iter()
                .any(|tool| tool.name() == server && rights::written(&agent.rights, server))
        };
        let servers: Vec<&str> = value
            .get("mcpServers")
            .and_then(Value::as_object)
            .into_iter()
            .flat_map(|servers| servers.keys())
            .map(String::as_str)
            .filter(|server| !ours(server))
            .collect();
        if servers.is_empty() {
            return;
        }
        let (listed, hidden) = names(&servers);
        let file = self.named(path, false);
        let message = format!(
            "{} also starts MCP servers for {}{listed} (their tools stay off unless escadre.yaml allows them){hidden}",
            file.label,
            self.name()
        );
        self.warn(
            "kimi/other-tools",
            file.says(message),
            "remove them there, or add them to escadre.yaml",
        );
    }

    /// `kimi/plaintext-secrets` for the values `mcp.json` holds, then `kimi/shared-value` for
    /// two of them with one value (R25, DECISIONS 55, 56).
    fn secrets(&mut self) {
        let written = tools::materialized(self.agent);
        if written.is_empty() {
            return;
        }
        let name = self.name().to_string();
        // DECISIONS 114 (a): a name that looks like a secret is left out.
        let (listed, hidden) = names(&written);
        self.warn(
            "kimi/plaintext-secrets",
            format!(
                "{MCP_JSON} in {name}'s workspace stores secrets in plaintext{listed}, and {name} can read it with its own file tools{hidden}"
            ),
            "keep the workspace private (Escadre writes the file with mode 600 and lists it in .kimi-code/.gitignore)",
        );
        let rows = shared("kimi", self.agent, written.iter().map(String::as_str));
        self.found.extend(rows);
    }

    /// `kimi/agent-override` for every agent file that replaces a built-in agent, in `K/agents/`,
    /// `~/.agents/agents/`, then `W/.kimi-code/agents/` (but Escadre's own) and
    /// `W/.agents/agents/`; then `kimi/other-agents` for each of those two holding one.
    fn agents(&mut self) {
        let name = self.name().to_string();
        let mut user: Vec<String> = self
            .homes
            .iter()
            .map(|home| join(&home.path, "agents"))
            .collect();
        user.push(join(&self.generic, "agents"));
        for dir in user {
            for file in self.agent_files(&dir, None) {
                let path = join(&dir, &file);
                let label = self.named(&path, false);
                let message = label.says(format!(
                    "{} replaces one of kimi's built-in agents for every project on this machine",
                    label.label
                ));
                self.agent_override(&path, message);
            }
        }
        let own = format!("{name}.md");
        let mut others = Vec::new();
        for (dir, skip) in [
            (".kimi-code/agents", Some(own.as_str())),
            (".agents/agents", None),
        ] {
            let files = self.agent_files(&join(self.w, dir), skip);
            for file in &files {
                let path = format!("{}/{dir}/{file}", self.w);
                let message = format!(
                    "{dir}/{file} replaces one of kimi's built-in agents in {name}'s workspace"
                );
                self.agent_override(&path, message);
            }
            if !files.is_empty() {
                others.push(
                    Diagnostic::warning(
                        "kimi/other-agents",
                        format!(
                            "{dir} in {name}'s workspace holds agents escadre.yaml doesn't describe: {}",
                            files.join(", ")
                        ),
                    )
                    .with_fix(format!(
                        "remove them, or start only {name}'s file with --agent-file"
                    ))
                    .with_agent(&name)
                    .with_path(agent_path(&name, &[])),
                );
            }
        }
        self.found.append(&mut others);
    }

    /// The agent files in `dir` and the folders below it, relative to `dir`, in name order
    /// (R28): files and symlinks whose name is longer than `.md` and ends with it, but `skip`
    /// (Escadre's own, directly in `dir`) and those state records. Links aren't followed.
    fn agent_files(&mut self, dir: &str, skip: Option<&str>) -> Vec<String> {
        let mut found = Vec::new();
        let mut folders = vec![String::new()];
        while let Some(folder) = folders.pop() {
            let at = match folder.is_empty() {
                true => dir.to_string(),
                false => join(dir, &folder),
            };
            for entry in self.entries(&at) {
                let file = match folder.is_empty() {
                    true => entry.name.clone(),
                    false => format!("{folder}/{}", entry.name),
                };
                match entry.kind {
                    EntryKind::Dir => folders.push(file),
                    EntryKind::File | EntryKind::Symlink
                        if entry.name.len() > ".md".len()
                            && entry.name.ends_with(".md")
                            && Some(file.as_str()) != skip
                            && !is_recorded(self.ctx, &join(dir, &file)) =>
                    {
                        found.push(file)
                    }
                    _ => {}
                }
            }
        }
        found.sort();
        found
    }

    /// `kimi/agent-override` (with `message`) when the agent file at `path` sets `override: true`,
    /// or `kimi/unreadable` when its front matter doesn't parse. Front matter is read as a skill's.
    fn agent_override(&mut self, path: &str, message: String) {
        let Some(content) = self.read(path) else {
            return;
        };
        let file = SkillSpec {
            name: String::new(),
            files: vec![SkillFile {
                path: "SKILL.md".into(),
                content,
            }],
        };
        let front = match front_matter(&file) {
            Ok(front) => front,
            Err(FrontMatterProblem::Missing) => return,
            Err(FrontMatterProblem::Invalid { line, column }) => {
                return self.unparsed(path, line, column);
            }
        };
        let replaces = front
            .other
            .iter()
            .rev()
            .find(|(key, _)| key == "override")
            .is_some_and(|(_, value)| matches!(value.as_str(), "true" | "True" | "TRUE"));
        if replaces {
            self.warn(
                "kimi/agent-override",
                message,
                "review it, since Escadre doesn't manage agent files",
            );
        }
    }

    /// `kimi/skills-root` for an agent with skills whose workspace is inside a repository.
    fn skills_root(&mut self) {
        let Some(root) = self
            .root
            .as_deref()
            .filter(|_| !self.agent.skills.is_empty())
        else {
            return;
        };
        let name = self.name();
        let message = format!(
            "{} is inside the repository {}, and kimi may look for skills there instead",
            shown(self.ctx, self.w),
            shown(self.ctx, root)
        );
        let fix = format!(
            "give {name} a workspace that is its own repository root, or check its skills after apply"
        );
        self.warn("kimi/skills-root", message, fix);
    }

    /// `kimi/user-instructions` for `K/AGENTS.md` and the first of `~/.agents/AGENTS.md` and
    /// `agents.md`; then `kimi/workspace-instructions` for each of `W` and its ancestors up to
    /// `R`, nearest first: its `.kimi-code/AGENTS.md`, and the first of its `AGENTS.md` and
    /// `agents.md`. A file both reach (`~/.kimi-code/AGENTS.md` when the home is `R`) is named
    /// once.
    fn instructions(&mut self) {
        let name = self.name().to_string();
        let w = self.w;
        let mut named: Vec<String> = Vec::new();
        let mut user = Vec::new();
        let homes: Vec<String> = self.homes.iter().map(|home| home.path.clone()).collect();
        for k in &homes {
            user.extend(self.loaded(k, &["AGENTS.md"]));
        }
        let generic = self.generic.clone();
        user.extend(self.loaded(&generic, &["AGENTS.md", "agents.md"]));
        for path in user {
            if named.contains(&path) {
                continue;
            }
            let file = self.named(&path, false);
            let message = format!(
                "{} adds instructions to every agent on this machine",
                file.label
            );
            self.warn(
                "kimi/user-instructions",
                file.says(message),
                "empty it, or move its content into a role file",
            );
            named.push(path);
        }
        let root = self.root.clone();
        for dir in std::iter::once(w.to_string()).chain(up_to(w, root.as_deref())) {
            let brand = self.loaded(&join(&dir, ".kimi-code"), &["AGENTS.md"]);
            let plain = self.loaded(&dir, &["AGENTS.md", "agents.md"]);
            for path in brand.into_iter().chain(plain) {
                if named.contains(&path) {
                    continue;
                }
                let message = match path.strip_prefix(&format!("{w}/")) {
                    Some(file) => format!(
                        "{file} in {name}'s workspace adds instructions that aren't in escadre.yaml"
                    ),
                    None => format!("{} also gives {name} instructions", shown(self.ctx, &path)),
                };
                self.warn(
                    "kimi/workspace-instructions",
                    message,
                    "move its content into the role file, then delete it",
                );
                named.push(path);
            }
        }
    }

    /// The instruction file Kimi loads from `dir` among `names`: the first one, by exact name in
    /// its listing (§2.5), that isn't blank. A file state records is Escadre's, or goes once the
    /// switch is applied, so the next one counts instead.
    fn loaded(&mut self, dir: &str, names: &[&str]) -> Option<String> {
        let listed = self.entries(dir);
        for file in names {
            let path = join(dir, file);
            let is_file = listed.iter().any(|entry| {
                entry.name == *file && matches!(entry.kind, EntryKind::File | EntryKind::Symlink)
            });
            if !is_file || is_recorded(self.ctx, &path) {
                continue;
            }
            if self.read(&path).is_some_and(|text| !text.trim().is_empty()) {
                return Some(path);
            }
        }
        None
    }

    /// `kimi/other-skills` for `W/.agents/skills/`, `<R>/.agents/skills/`, `K/skills/` and
    /// `~/.agents/skills/`, each folder once. Escadre writes none of them.
    fn skills(&mut self) {
        let mut sources = vec![join(self.w, ".agents/skills")];
        sources.extend(self.root.iter().map(|root| join(root, ".agents/skills")));
        sources.extend(self.homes.iter().map(|home| join(&home.path, "skills")));
        sources.push(join(&self.generic, "skills"));
        let mut seen: Vec<String> = Vec::new();
        for dir in sources {
            if seen.contains(&dir) {
                continue;
            }
            let named = self.named(&dir, true);
            // `K/skills` is named like `K`'s other files, even when `K` is in `W`.
            let in_home = self
                .homes
                .iter()
                .any(|home| join(&home.path, "skills") == dir);
            match other_skills("kimi/other-skills", self.ctx, self.agent, &dir, &[]) {
                Ok(None) => {}
                Ok(Some(row)) if !named.hidden && !in_home => self.found.push(row),
                Ok(Some(row)) => {
                    let skills = row
                        .message
                        .split_once("doesn't describe: ")
                        .map_or("", |(_, skills)| skills);
                    let message = format!(
                        "{} adds skills escadre.yaml doesn't describe: {skills}",
                        named.label
                    );
                    self.found.push(Diagnostic {
                        message: named.says(message),
                        ..row
                    });
                }
                Err(_) => self.skipped("list", &dir, true),
            }
            seen.push(dir);
        }
    }
}

/// `: a, b`, the names of `texts` a row may quote (empty when none can be), and ` NOT_SHOWN`
/// when [`quotable`] left one out, for a row that ends with it after more text.
fn names<S: AsRef<str>>(texts: &[S]) -> (String, String) {
    let (listed, hidden) = quotable(texts);
    match listed.is_empty() {
        true => (String::new(), hidden),
        false => (format!(": {listed}"), hidden),
    }
}
