//! What `import` finds for `hermes` (M7 spec §7.3): each named profile, its `SOUL.md`, Escadre's
//! settings block of `config.yaml` and the `channels.<c>` blocks of its `.env`, every value moved
//! to a variable. Read only. A file that can't be read blocks its profile only (DECISIONS 43, 73
//! R17), and listing goes on. `.env` lines outside Escadre's blocks are read by name only (R3).
//! No row quotes a value, and text from a profile's files only when it passes M1's name grammar
//! or doesn't look like a secret (DECISIONS 80).

use escadre_provider::kit::dotenv::{self, EnvLine};
use escadre_provider::kit::import::{
    NOT_SHOWN, SecretSlot, agent_name, follows_value_rules, instruction_body, is_literal,
    is_secret_name, is_variable, literal_url, literal_value, looks_secret, secret_flag,
    url_has_credential, variable_candidates,
};
use escadre_provider::kit::walk::{skills, unreadable};
use escadre_provider::{
    ChannelSpec, Diagnostic, EntryKind, Error, ImportedAgent, ImportedSecret, ListContext, Result,
    Secret, ToolSpec, Unsupported, read_block,
};

use crate::BLOCK;
use crate::inspect::opened_blocks;
use crate::paths::{is_name, root, tilde};
use crate::render::{SETTINGS, env_block};
use crate::settings::{self, Beyond, Node, Server, Settings};

const IN_SETTINGS: &str = "config.yaml (settings)";

/// The `.env` keys that open a channel, outside a block (§7.3).
const ACCESS: [&str; 5] = [
    "SLACK_BOT_TOKEN",
    "SLACK_APP_TOKEN",
    "SLACK_ALLOWED_USERS",
    "TELEGRAM_BOT_TOKEN",
    "TELEGRAM_ALLOWED_USERS",
];

/// Each directory under `R/profiles/` holding `SOUL.md`, `config.yaml` or `.env`, in the order
/// the file system gives them. A root Hermes can't use is `paths::root`'s diagnostic.
pub fn list(ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
    let fs = ctx.host.fs;
    let root = root(&ctx.host.home, &ctx.host.env).map_err(Error::Diagnostic)?;
    let profiles = format!("{}/profiles", root.trim_end_matches('/'));
    let mut agents = Vec::new();
    for entry in fs.entries(&profiles)?.unwrap_or_default() {
        if entry.kind == EntryKind::Symlink {
            // Never followed: Escadre writes a profile it can see whole (§7.2).
            let label = Profile::label_of(&entry.name);
            agents.push(ImportedAgent {
                warnings: vec![
                    Diagnostic::warning(
                        "hermes/profile-link",
                        format!("{label} is a symbolic link, so import doesn't list it"),
                    )
                    .with_fix(
                        "replace the link with the folder it points to, then rerun escadre import",
                    ),
                ],
                ..ImportedAgent::default()
            });
            continue;
        }
        if entry.kind != EntryKind::Dir {
            continue;
        }
        let dir = format!("{profiles}/{}", entry.name);
        // What can't be checked counts as there: the profile then says what it can't read.
        let has = |file: &str| fs.exists(&format!("{dir}/{file}")).unwrap_or(true);
        if !has("SOUL.md") && !has("config.yaml") && !has(".env") {
            continue;
        }
        let profile = Profile::new(ctx, agents.len() + 1, &entry.name, dir);
        agents.push(profile.agent());
    }
    Ok(agents)
}

/// One profile being listed.
struct Profile<'a> {
    ctx: &'a ListContext<'a>,
    /// Its directory name.
    name: &'a str,
    /// `P`.
    dir: String,
    /// `P` as messages show it.
    shown: String,
    /// How labels name it: `profile support`, or `profile` when its name looks like a secret.
    label: String,
    /// How fixes name it: its name when that's an agent name, else `this agent`.
    who: &'a str,
    hidden: bool,
    /// Its place in the listing, which names it when its name can't be shown.
    n: usize,
}

impl<'a> Profile<'a> {
    fn new(ctx: &'a ListContext<'a>, n: usize, name: &'a str, dir: String) -> Profile<'a> {
        let named = is_name(name);
        let hidden = hides(name);
        Profile {
            ctx,
            name,
            shown: tilde(&dir, &ctx.host.home),
            dir,
            label: Profile::label_of(name),
            who: if named { name } else { "this agent" },
            hidden,
            n,
        }
    }

    /// `profile <name>`, or `profile` when the name can't be shown.
    fn label_of(name: &str) -> String {
        match hides(name) {
            true => "profile".into(),
            false => format!("profile {name}"),
        }
    }

    fn agent(&self) -> ImportedAgent {
        let fs = self.ctx.host.fs;
        let mut a = ImportedAgent {
            name: self.name.to_string(),
            identity: self.name.to_string(),
            native: self.label.clone(),
            name_is_native: true,
            ..ImportedAgent::default()
        };
        let mut rows: Vec<Unsupported> = Vec::new();
        if !is_name(self.name) {
            a.name = match self.hidden {
                true => format!("agent-{}", self.n),
                false => agent_name(self.name),
            };
            let message = match self.hidden {
                true => format!("has a name Escadre can't use as an agent name {NOT_SHOWN}"),
                false => "has a name Escadre can't use as an agent name".into(),
            };
            rows.push(Unsupported::new(&self.label, message));
        }
        let p = &self.dir;
        match fs.read(&format!("{p}/SOUL.md")) {
            Ok(Some(text)) => {
                a.role = instruction_body(&text).to_string();
                a.files.push(format!("file:{p}/SOUL.md"));
            }
            Ok(None) => rows.push(
                Unsupported::new("SOUL.md", "is missing, and Escadre writes the role there")
                    .with_fix("create it with the agent's instructions"),
            ),
            Err(_) => rows.push(unreadable("SOUL.md", EntryKind::File)),
        }
        match fs.read(&format!("{p}/config.yaml")) {
            Ok(text) => self.config(text.as_deref(), &mut a, &mut rows),
            Err(_) => rows.push(unreadable("config.yaml", EntryKind::File)),
        }
        let found = skills(fs, &format!("{p}/escadre-skills"), "escadre-skills");
        a.skills = found.skills;
        a.files.extend(found.ids);
        rows.extend(found.problems);
        if fs
            .entries(&format!("{p}/skills"))
            .is_ok_and(|e| e.is_some_and(|e| !e.is_empty()))
        {
            a.warnings.push(Diagnostic::warning(
                "hermes/own-skills",
                format!(
                    "{} has skills of its own in skills/, which stay as they are",
                    self.label
                ),
            ));
        }
        match fs.read(&format!("{p}/.env")) {
            Ok(Some(text)) => self.channels(&text, &mut a, &mut rows),
            Ok(None) => {}
            Err(_) => rows.push(unreadable(".env", EntryKind::File)),
        }
        if self.hidden {
            // Their `from` and ids would show the profile's name, and the core builds fixes from
            // ids (DECISIONS 87); the values still mask what's printed.
            a.secrets.clear();
            a.files.clear();
        }
        a.unsupported = rows;
        a
    }

    /// Escadre's settings block of `config.yaml`, `text`.
    fn config(&self, text: Option<&str>, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) {
        let copies = text.map_or(0, |t| opened_blocks(t).filter(|b| *b == SETTINGS).count());
        if copies > 1 {
            rows.push(twice("config.yaml", SETTINGS));
            return;
        }
        let block = match read_block(text, SETTINGS, &BLOCK) {
            Ok(Some(block)) => block,
            Ok(None) => {
                rows.push(Unsupported::new("config.yaml", "has no Escadre block").with_fix(
                    "put the lines # BEGIN escadre:settings and # END escadre:settings around the sections Escadre should manage (model with only default, terminal with only cwd, skills with only external_dirs, platform_toolsets, mcp_servers), or add the two lines at the end if there are none; the rest stays yours",
                ));
                return;
            }
            Err(_) => {
                rows.push(unended("config.yaml", SETTINGS));
                return;
            }
        };
        a.files
            .push(format!("file:{}/config.yaml#escadre:{SETTINGS}", self.dir));
        match settings::parse(&block) {
            Err(at) => {
                // The block's lines start after its BEGIN line: count from the file's first.
                let begin = text
                    .unwrap_or_default()
                    .split('\n')
                    .position(|l| l.trim() == format!("# BEGIN escadre:{SETTINGS}"))
                    .unwrap_or_default();
                rows.push(
                    Unsupported::new(
                        "config.yaml",
                        format!(
                            "isn't valid YAML (line {}, column {})",
                            begin + 1 + at.line,
                            at.column
                        ),
                    )
                    .with_fix("fix it, then rerun escadre import"),
                );
            }
            Ok(Node::Other) => rows.push(
                Unsupported::new(IN_SETTINGS, "isn't written the way Escadre writes it").with_fix(
                    "write it as top-level YAML keys, without flow style, anchors, tags or document markers, then rerun escadre import",
                ),
            ),
            Ok(root) => self.settings(&settings::settings(&root), a, rows),
        }
    }

    /// The block's sections back into the agent: the inverse of M5 §4.2.
    fn settings(&self, s: &Settings, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) {
        let who = self.who;
        if !s.other.is_empty() {
            let parens = match s.other.iter().any(|k| k == "model.provider") {
                true => {
                    " (for model.provider, move the whole model section out and leave model out of escadre.yaml)"
                }
                false => "",
            };
            rows.push(
                Unsupported::new(
                    IN_SETTINGS,
                    format!("holds settings Escadre doesn't manage{}", listed(&s.other)),
                )
                .with_fix(format!(
                    "move them out of the block{parens}, then rerun escadre import"
                )),
            );
        }
        a.model = s.model.clone();
        a.workspace = s.cwd.clone();
        if let Some(dirs) = &s.external_dirs
            && dirs.as_slice() != [format!("{}/escadre-skills", self.dir)]
        {
            rows.push(
                Unsupported::new(
                    IN_SETTINGS,
                    "lists skill directories other than escadre-skills",
                )
                .with_fix("move skills out of the block, then rerun escadre import"),
            );
        }
        if let Some(written) = &s.toolsets {
            match settings::toolsets_off(written) {
                Some(off) => {
                    // §7.2's order: shell, files.read, files.write, web.fetch, web.search.
                    let mut deny: Vec<&str> = Vec::new();
                    if off.contains(&"terminal") {
                        deny.push("shell");
                    }
                    if off.contains(&"file") {
                        deny.extend(["files.read", "files.write"]);
                    }
                    if off.contains(&"web") {
                        deny.extend(["web.fetch", "web.search"]);
                    }
                    a.rights.deny = deny.into_iter().map(String::from).collect();
                }
                None => rows.push(
                    Unsupported::new(IN_SETTINGS, "sets platform_toolsets Escadre can't express")
                        .with_fix(format!(
                            "move platform_toolsets out of the block, where it keeps working, then rerun escadre import; {who} is then imported without rights"
                        )),
                ),
            }
        }
        for (server, entry) in &s.servers {
            self.server(server, entry, a, rows);
        }
    }

    /// One `mcp_servers` entry as a tool, its literal `env` and header values moved to
    /// variables (§7.4: hermes writes them itself, so every one counts).
    fn server(
        &self,
        server: &str,
        entry: &std::result::Result<Server, Beyond>,
        a: &mut ImportedAgent,
        rows: &mut Vec<Unsupported>,
    ) {
        if !is_name(server) || matches!(server, "shell" | "files" | "web") {
            let shown = match looks_secret(server) {
                true => format!(" {NOT_SHOWN}"),
                false => format!(": {}", serde_json::Value::from(server)),
            };
            rows.push(
                Unsupported::new(
                    IN_SETTINGS,
                    format!("has a server name Escadre can't use{shown}"),
                )
                .with_fix(
                    "rename it with lowercase letters, digits and dashes (not shell, files or web)",
                ),
            );
            return;
        }
        let at = format!("mcp_servers.{server}");
        let beyond = |what: String| {
            Unsupported::new(
                IN_SETTINGS,
                format!("{at} uses settings Escadre doesn't manage{what}"),
            )
            .with_fix(format!(
                "leave {} out of Escadre for now if they restrict the server; otherwise move them out of the block, then rerun escadre import",
                self.who
            ))
        };
        let entry = match entry {
            Ok(entry) => entry,
            Err(Beyond::Keys(keys)) if !keys.iter().any(String::is_empty) => {
                rows.push(beyond(listed(keys)));
                return;
            }
            Err(Beyond::Both) => {
                rows.push(
                    Unsupported::new(IN_SETTINGS, format!("{at} sets both command and url"))
                        .with_fix("keep the one the server uses, then rerun escadre import"),
                );
                return;
            }
            Err(_) => {
                rows.push(beyond(": the whole entry".into()));
                return;
            }
        };
        let before = rows.len();
        let from =
            |what: &str, key: &str| format!("{}/config.yaml ({at}.{what}.{key})", self.shown);
        // A value that reads a variable: Escadre writes values there (M5 §6). It's quoted only
        // when it's one plain `${NAME}` that doesn't look like a secret (R6, DECISIONS 80).
        let reads = |what: &str, key: &str, value: &str| {
            let shown = match is_variable(value) && !looks_secret(&value[2..value.len() - 1]) {
                true => {
                    format!("{at} reads {what} {key} from {value}, and Escadre writes values there")
                }
                false => format!(
                    "{at} reads {what} {key} from a variable, and Escadre writes values there"
                ),
            };
            Unsupported::new(IN_SETTINGS, shown).with_fix(
                "put the value itself in its place (Escadre keeps config.yaml at mode 600), then rerun escadre import",
            )
        };
        // A key that looks like a secret is never shown, and never goes to `escadre.yaml`.
        let hidden_key = |what: &str| {
            Unsupported::new(
                IN_SETTINGS,
                format!("{at} has {what} that looks like it holds a secret, so it isn't shown"),
            )
            .with_fix("rename it, then rerun escadre import")
        };
        match entry {
            Server::Stdio { command, args, env } => {
                let line: Vec<String> = std::iter::once(command.clone())
                    .chain(args.iter().cloned())
                    .collect();
                // R9: a secret in the args is refused, naming only what `secret_flag` names.
                if let Some(flag) = secret_flag(&line) {
                    rows.push(
                        Unsupported::new(
                            IN_SETTINGS,
                            format!("{at} keeps a secret in its args: {flag}"),
                        )
                        .with_fix(
                            "pass it through an environment variable, then rerun escadre import",
                        ),
                    );
                }
                let mut kept = indexmap::IndexMap::new();
                let mut literals = Vec::new();
                for (key, value) in env {
                    if looks_secret(key) {
                        push_once(rows, hidden_key("an env key"));
                    } else if value.contains("${") {
                        rows.push(reads("env", key, value));
                    } else if value.is_empty() {
                        kept.insert(key.clone(), String::new());
                    } else if !is_secret_name(key) && !follows_value_rules(value) {
                        // DECISIONS 87: text no rule makes a secret stays text.
                        literals.push(literal_value(&format!("tools.{server}.env.{key}")));
                        kept.insert(key.clone(), value.clone());
                    } else {
                        let slot = SecretSlot::Env {
                            tool: server.to_string(),
                            key: key.clone(),
                        };
                        let var = take(a, &slot, value, from("env", key));
                        kept.insert(key.clone(), format!("${{{var}}}"));
                    }
                }
                if rows.len() > before {
                    return;
                }
                a.warnings.extend(literals);
                if args.iter().any(|arg| is_literal(arg)) {
                    a.warnings
                        .push(literal_value(&format!("tools.{server}.args")));
                }
                if command.starts_with('/') {
                    let message = match looks_secret(command) {
                        true => format!(
                            "tools.{server}.command runs a command by absolute path {NOT_SHOWN}"
                        ),
                        false => format!(
                            "tools.{server}.command is an absolute path ({command}), so it only works where that file exists"
                        ),
                    };
                    a.warnings.push(
                        Diagnostic::warning("import/absolute-command", message)
                            .with_fix("use the command's name if it's on PATH"),
                    );
                }
                a.tools.push(ToolSpec::Stdio {
                    name: server.to_string(),
                    command: command.clone(),
                    args: args.clone(),
                    env: kept,
                });
            }
            Server::Http { url, headers } => {
                if url_has_credential(url) {
                    rows.push(
                        Unsupported::new(IN_SETTINGS, format!("{at} has a credential in its url"))
                            .with_fix("move it to a header, then rerun escadre import"),
                    );
                }
                let mut kept = indexmap::IndexMap::new();
                let mut literals = Vec::new();
                for (header, value) in headers {
                    if looks_secret(header) {
                        push_once(rows, hidden_key("a header name"));
                        continue;
                    }
                    if value.contains("${") {
                        rows.push(reads("header", header, value));
                        continue;
                    }
                    if value.is_empty() {
                        kept.insert(header.clone(), String::new());
                        continue;
                    }
                    if !is_secret_name(header) && !follows_value_rules(value) {
                        literals.push(literal_value(&format!("tools.{server}.headers.{header}")));
                        kept.insert(header.clone(), value.clone());
                        continue;
                    }
                    let token = value
                        .strip_prefix("Bearer ")
                        .filter(|t| !t.is_empty() && header.eq_ignore_ascii_case("authorization"));
                    let written = match token {
                        Some(token) => {
                            let slot = SecretSlot::Bearer {
                                tool: server.to_string(),
                            };
                            let var = take(a, &slot, token, from("headers", header));
                            format!("Bearer ${{{var}}}")
                        }
                        None => {
                            let slot = SecretSlot::Header {
                                tool: server.to_string(),
                                header: header.clone(),
                            };
                            let var = take(a, &slot, value, from("headers", header));
                            format!("${{{var}}}")
                        }
                    };
                    kept.insert(header.clone(), written);
                }
                if rows.len() > before {
                    return;
                }
                a.warnings.extend(literals);
                a.warnings.extend(literal_url(server, url));
                a.tools.push(ToolSpec::Http {
                    name: server.to_string(),
                    url: url.clone(),
                    headers: kept,
                });
            }
        }
    }

    /// The `channels.<c>` blocks of `.env`, `text`, as channels, in block order (§7.2).
    fn channels(&self, text: &str, a: &mut ImportedAgent, rows: &mut Vec<Unsupported>) {
        let lines = dotenv::scan(text);
        if lines.iter().any(|l| l.name == "GATEWAY_ALLOW_ALL_USERS") {
            rows.push(
                Unsupported::new(
                    ".env",
                    "sets GATEWAY_ALLOW_ALL_USERS, and Escadre never opens a channel to everyone",
                )
                .with_fix(
                    "remove that line and list who may talk in SLACK_ALLOWED_USERS or TELEGRAM_ALLOWED_USERS",
                ),
            );
        }
        // §7.3's channel names for lines outside a block: `<profile>-slack`, `<profile>-telegram`.
        for (kind, around) in [
            (
                "SLACK_",
                "SLACK_BOT_TOKEN, SLACK_APP_TOKEN and SLACK_ALLOWED_USERS, in that order",
            ),
            ("TELEGRAM_", "TELEGRAM_BOT_TOKEN and TELEGRAM_ALLOWED_USERS"),
        ] {
            let outside = lines.iter().find(|l| {
                l.block.is_none() && l.name.starts_with(kind) && ACCESS.contains(&l.name.as_str())
            });
            if let Some(line) = outside {
                let c = format!("{}-{}", a.name, kind.trim_end_matches('_').to_lowercase());
                rows.push(
                    Unsupported::new(
                        ".env",
                        format!("sets {} outside an Escadre block", line.name),
                    )
                    .with_fix(format!(
                        "put the lines # BEGIN escadre:channels.{c} and # END escadre:channels.{c} around {around}"
                    )),
                );
            }
        }
        let mut blocks: Vec<&str> = Vec::new();
        for block in opened_blocks(text) {
            if !blocks.contains(&block) {
                blocks.push(block);
            }
        }
        for block in blocks {
            let Some(c) = block.strip_prefix("channels.").filter(|c| is_name(c)) else {
                let message = match looks_secret(&block.replace('.', " ")) {
                    true => {
                        format!("has an Escadre block whose name isn't channels.<name> {NOT_SHOWN}")
                    }
                    false => {
                        format!("has an Escadre block named {block}, which isn't channels.<name>")
                    }
                };
                rows.push(Unsupported::new(".env", message));
                continue;
            };
            if opened_blocks(text).filter(|b| *b == block).count() > 1 {
                rows.push(twice(".env", block));
                continue;
            }
            match read_block(Some(text), block, &BLOCK) {
                Ok(Some(written)) => self.channel(c, &written, text, &lines, a, rows),
                _ => rows.push(unended(".env", block)),
            }
        }
    }

    /// Block `channels.<c>` of `.env`, whose text is `text` and whose lines are `written`.
    fn channel(
        &self,
        c: &str,
        written: &str,
        text: &str,
        lines: &[EnvLine],
        a: &mut ImportedAgent,
        rows: &mut Vec<Unsupported>,
    ) {
        let block = format!("channels.{c}");
        let label = format!(".env ({block})");
        let names: Vec<String> = lines
            .iter()
            .filter(|l| l.block.as_deref() == Some(&block))
            .map(|l| l.name.clone())
            .collect();
        const SLACK: [&str; 3] = ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN", "SLACK_ALLOWED_USERS"];
        const TELEGRAM: [&str; 2] = ["TELEGRAM_BOT_TOKEN", "TELEGRAM_ALLOWED_USERS"];
        if !names
            .iter()
            .any(|n| SLACK.contains(&n.as_str()) || TELEGRAM.contains(&n.as_str()))
        {
            rows.push(
                Unsupported::new(&label, "holds none of the keys Escadre writes there").with_fix(
                    "add SLACK_BOT_TOKEN, SLACK_APP_TOKEN and SLACK_ALLOWED_USERS (or TELEGRAM_BOT_TOKEN and TELEGRAM_ALLOWED_USERS) to it, or remove the block",
                ),
            );
            return;
        }
        let slack = names.iter().any(|n| n.starts_with("SLACK_"));
        let (prefix, allowed, order, ids): (&str, &[&str], &str, &str) = match slack {
            true => (
                "SLACK",
                &SLACK,
                "SLACK_BOT_TOKEN, SLACK_APP_TOKEN, SLACK_ALLOWED_USERS",
                "member IDs",
            ),
            false => (
                "TELEGRAM",
                &TELEGRAM,
                "TELEGRAM_BOT_TOKEN, TELEGRAM_ALLOWED_USERS",
                "user IDs",
            ),
        };
        let extra: Vec<String> = names
            .iter()
            .filter(|n| !allowed.contains(&n.as_str()))
            .cloned()
            .collect();
        if !extra.is_empty() {
            rows.push(
                Unsupported::new(
                    &label,
                    format!("holds keys Escadre doesn't write there{}", listed(&extra)),
                )
                .with_fix("move them out of the block, one block per channel"),
            );
            return;
        }
        let value = |key: &str| dotenv::value_in(text, &block, key);
        let Some(users) = value(&format!("{prefix}_ALLOWED_USERS")) else {
            rows.push(
                Unsupported::new(
                    &label,
                    format!(
                        "has no {prefix}_ALLOWED_USERS, and Escadre's hermes channels need users"
                    ),
                )
                .with_fix(format!(
                    "add {prefix}_ALLOWED_USERS=<{ids}, comma-separated> to the block"
                )),
            );
            return;
        };
        if slack && value("SLACK_APP_TOKEN").is_none() {
            rows.push(
                Unsupported::new(
                    &label,
                    "has no SLACK_APP_TOKEN, and Escadre's Slack channels use Socket Mode",
                )
                .with_fix("add it to the block"),
            );
            return;
        }
        let bot = format!("{prefix}_BOT_TOKEN");
        if value(&bot).is_none() {
            rows.push(
                Unsupported::new(
                    &label,
                    format!("has no {bot}, and Escadre always writes it"),
                )
                .with_fix("add it to the block"),
            );
            return;
        }
        let users: Vec<String> = users
            .expose()
            .split(',')
            .map(|u| u.trim().to_string())
            .collect();
        let shown = &self.shown;
        let token = |key: &str, a: &mut ImportedAgent| -> String {
            let slot = SecretSlot::Channel {
                channel: c.to_string(),
                suffix: key.to_string(),
            };
            let found = value(key)
                .map(|v| v.expose().to_string())
                .unwrap_or_default();
            take(a, &slot, &found, format!("{shown}/.env ({block}: {key})"))
        };
        let spec = match slack {
            true => ChannelSpec::Slack {
                name: c.to_string(),
                token: token("SLACK_BOT_TOKEN", a),
                app_token: token("SLACK_APP_TOKEN", a),
                channel: None,
                users,
                dm_only: false,
            },
            false => ChannelSpec::Telegram {
                name: c.to_string(),
                token: token("TELEGRAM_BOT_TOKEN", a),
                chats: Vec::new(),
                users,
                dm_only: false,
            },
        };
        if env_block(&spec, &a.vars) != written {
            rows.push(
                Unsupported::new(&label, "isn't written the way Escadre writes it").with_fix(format!(
                    "write each line as NAME=value without export or quotes, users comma-separated without spaces, in the order {order}"
                )),
            );
            return;
        }
        // Users outside M4's grammar would be quoted by `validate`: name the key only.
        let (id, kind): (fn(&str) -> bool, _) = match slack {
            true => (is_slack_user, "a Slack member ID"),
            false => (is_telegram_user, "a Telegram user ID"),
        };
        if !spec.users().iter().all(|u| id(u)) {
            rows.push(
                Unsupported::new(
                    &label,
                    format!(
                        "lists a user in {prefix}_ALLOWED_USERS that isn't {kind}, and Escadre writes {ids} only"
                    ),
                )
                .with_fix(format!("leave {} out of Escadre for now", self.who)),
            );
            return;
        }
        a.channels.push(spec);
        a.files
            .push(format!("file:{}/.env#escadre:{block}", self.dir));
    }
}

/// A profile name that isn't an agent name and looks like a secret is never shown (DECISIONS 80).
fn hides(name: &str) -> bool {
    !is_name(name) && looks_secret(name)
}

/// A Slack member ID as M4 checks it: `U` or `W`, then at least six uppercase letters or digits.
fn is_slack_user(id: &str) -> bool {
    id.len() >= 7
        && id.starts_with(['U', 'W'])
        && id[1..]
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// A Telegram user ID as M4 checks it: `[1-9][0-9]{0,18}`.
fn is_telegram_user(id: &str) -> bool {
    (1..=19).contains(&id.len())
        && id.starts_with(|c: char| ('1'..='9').contains(&c))
        && id.chars().all(|c| c.is_ascii_digit())
}

/// The variable `value`, found at `from`, moves to: the first name §7.4 proposes for `slot`,
/// which never involves the agent's name, or that name with `_2`, `_3`, … when the agent already
/// holds another value under it. The core then picks each final name from `slot`.
fn take(a: &mut ImportedAgent, slot: &SecretSlot, value: &str, from: String) -> String {
    let first = variable_candidates("", slot)
        .into_iter()
        .next()
        .unwrap_or_default();
    let free = |name: &str| a.vars.get(name).is_none_or(|v| v.expose() == value);
    let name = match free(&first) {
        true => first,
        false => (2..)
            .map(|n| format!("{first}_{n}"))
            .find(|name| free(name))
            .unwrap_or_default(),
    };
    if !a.vars.contains_key(&name) {
        a.vars.insert(name.clone(), Secret::new(value.to_string()));
        a.secrets.push(ImportedSecret {
            name: name.clone(),
            from,
        });
    }
    name
}

/// `: a, b`, the keys a row lists from the file, leaving out any that looks like a secret, each
/// part of a nested key checked apart (DECISIONS 80), with [`NOT_SHOWN`] after them when one was
/// left out.
fn listed(keys: &[String]) -> String {
    let shown: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|k| !looks_secret(&k.replace('.', " ")))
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

/// `hermes/duplicate-block`'s wording as a row: `file` opens Escadre's block `block` twice.
fn twice(file: &str, block: &str) -> Unsupported {
    Unsupported::new(
        file,
        format!("holds Escadre's {block} block more than once"),
    )
    .with_fix("keep one copy and delete the others")
}

/// `file` opens Escadre's block `block` and never ends it.
fn unended(file: &str, block: &str) -> Unsupported {
    Unsupported::new(
        file,
        format!("has Escadre's {block} block without its END line"),
    )
    .with_fix(format!(
        "add # END escadre:{block} where the block ends, then rerun escadre import"
    ))
}
