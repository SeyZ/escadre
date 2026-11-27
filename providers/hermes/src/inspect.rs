//! `inspect` (M5 spec §8.3): a read-only look at the host's Hermes setup, through `ctx.fs` only.
//! It never runs `hermes`. Messages name keys and files, never a value from them, and values are
//! compared only once they're resolved.

use escadre_provider::kit::dotenv::{self, EnvLine};
use escadre_provider::kit::import::HEADER;
use escadre_provider::kit::values::shared;
use escadre_provider::{
    AgentSpec, ChannelKind, ChannelSpec, Diagnostic, ProviderContext, Result, read_block,
    remove_block,
};

use crate::paths::{Profile, is_name, profile, tilde};
use crate::render::{SETTINGS, settings};
use crate::rights::{tool_variables, toolsets_off};
use crate::{BLOCK, materialized};

/// The host variables whose presence `inspect` reads (`Provider::env_presence`).
pub const PRESENCE: [&str; 13] = [
    EPHEMERAL,
    ALLOW_ALL,
    "SLACK_BOT_TOKEN",
    "SLACK_APP_TOKEN",
    "SLACK_ALLOWED_USERS",
    "TELEGRAM_BOT_TOKEN",
    "TELEGRAM_ALLOWED_USERS",
    "ANTHROPIC_API_KEY",
    "OPENROUTER_API_KEY",
    "OPENAI_API_KEY",
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "NOUS_API_KEY",
];
const EPHEMERAL: &str = "HERMES_EPHEMERAL_SYSTEM_PROMPT";
const ALLOW_ALL: &str = "GATEWAY_ALLOW_ALL_USERS";
/// The variables of [`PRESENCE`] that can change who the gateway answers, in the order they're
/// listed: the channel keys of M5 spec §4.3, then the allow-everyone flag.
const OVERRIDES: [&str; 6] = [
    "SLACK_BOT_TOKEN",
    "SLACK_APP_TOKEN",
    "SLACK_ALLOWED_USERS",
    "TELEGRAM_BOT_TOKEN",
    "TELEGRAM_ALLOWED_USERS",
    ALLOW_ALL,
];
/// The variables that hold a bot's tokens, compared with other profiles'.
const BOTS: [&str; 3] = ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN", "TELEGRAM_BOT_TOKEN"];
const SECRET_SUFFIXES: [&str; 4] = ["_KEY", "_TOKEN", "_SECRET", "_PASSWORD"];
const KINDS: [ChannelKind; 2] = [ChannelKind::Slack, ChannelKind::Telegram];

/// The `.env` keys Escadre writes for a channel of `kind` (M5 spec §4.3).
fn channel_keys(kind: ChannelKind) -> &'static [&'static str] {
    match kind {
        ChannelKind::Slack => &["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN", "SLACK_ALLOWED_USERS"],
        ChannelKind::Telegram => &["TELEGRAM_BOT_TOKEN", "TELEGRAM_ALLOWED_USERS"],
    }
}

/// Those of them that connect a bot.
fn bot_keys(kind: ChannelKind) -> &'static [&'static str] {
    match kind {
        ChannelKind::Slack => &["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"],
        ChannelKind::Telegram => &["TELEGRAM_BOT_TOKEN"],
    }
}

pub fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
    let name = agent.name.as_str();
    let mut found = Vec::new();
    // A relative home or a profile as home fails `render` with its own diagnostic.
    if let Ok(profile) = profile(name, &ctx.home, &ctx.env) {
        let env_text = ctx
            .fs
            .read(&format!("{}/.env", profile.dir))?
            .unwrap_or_default();
        let look = Look {
            agent,
            ctx,
            yours: Yours::in_profile(&env_text, &agent.channels),
            env_text,
            profile,
        };
        look.profile_and_config(&mut found)?;
        look.channels(&mut found)?;
        look.environment(&mut found);
        look.secrets_and_instructions(&mut found)?;
    }
    // Not a row of the table, and the same on every host (DECISIONS 55).
    found.extend(shared("hermes", agent, tool_variables(agent)));
    Ok(found
        .into_iter()
        .map(|d| {
            d.with_agent(name)
                .with_path(vec!["agents".into(), name.into()])
        })
        .collect())
}

/// `hermes/duplicate-block`: `file` (as messages show it) opens Escadre's block `block` more than
/// once. Escadre edits the first copy and Hermes reads the last line of a key, so another copy
/// could win over what Escadre writes. `read`, `write` and `remove` refuse with it too.
pub fn duplicate_block(file: &str, block: &str) -> Diagnostic {
    Diagnostic::error(
        "hermes/duplicate-block",
        format!("{file} holds Escadre's {block} block more than once"),
    )
    .with_fix("keep one copy and delete the others")
}

/// The name of each block `text` opens, one per `# BEGIN escadre:<name>` line, matched the way
/// M3's blocks match it.
pub fn opened_blocks(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n')
        .filter_map(|line| line.trim().strip_prefix("# BEGIN escadre:"))
        .filter(|name| !name.is_empty())
}

/// The channel of a block Escadre writes in a profile's `.env`: `<c>` for `channels.<c>`, `<c>` a
/// channel name.
fn channel_of(block: &str) -> Option<&str> {
    block
        .strip_prefix("channels.")
        .filter(|channel| is_name(channel))
}

/// The channel type of a §4.3 key.
fn kind_of(key: &str) -> Option<ChannelKind> {
    KINDS
        .into_iter()
        .find(|kind| channel_keys(*kind).contains(&key))
}

/// What a `channels.<c>` block holds of the keys Escadre writes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Holds {
    /// None of them.
    Nothing,
    /// Keys of this type only, each once: what Escadre writes.
    Kind(ChannelKind),
    /// Both types' keys, or a key twice: nothing Escadre writes.
    Other,
}

/// What block `block` holds, from the assignments of its file.
fn holds(lines: &[EnvLine], block: &str) -> Holds {
    let mut names: Vec<&str> = Vec::new();
    let mut kinds: Vec<ChannelKind> = Vec::new();
    for line in lines.iter().filter(|l| l.block.as_deref() == Some(block)) {
        if names.contains(&line.name.as_str()) {
            return Holds::Other;
        }
        names.push(&line.name);
        if let Some(kind) = kind_of(&line.name)
            && !kinds.contains(&kind)
        {
            kinds.push(kind);
        }
    }
    match kinds[..] {
        [] => Holds::Nothing,
        [kind] => Holds::Kind(kind),
        _ => Holds::Other,
    }
}

/// Which of `lines`, the assignments of a profile's `.env` whose text opens the blocks `opened`,
/// Escadre writes, for an agent listening to `channels` (none for another profile's file).
/// Escadre writes one type's §4.3 keys, each once, in a `channels.<c>` block, so a block that
/// mixes types or repeats a key is yours. The block of a channel the agent no longer listens to,
/// or of its channel before a type change, is one the plan removes or rewrites, so Escadre's;
/// except that while the file holds the agent's own block for a type, that type's keys in any
/// other block are yours, since Escadre removes a block before it writes another of its type
/// (DECISIONS 57). Every other line is yours, in a block or not: Hermes reads them all.
fn written(lines: &[EnvLine], opened: &[&str], channels: &[ChannelSpec]) -> Vec<bool> {
    // The types of the agent's own blocks in the file, but for a block whose keys are all of the
    // other type: that one is from before its channel changed type.
    let live: Vec<ChannelKind> = channels
        .iter()
        .filter(|c| {
            let block = format!("channels.{}", c.name());
            opened.contains(&block.as_str())
                && !matches!(holds(lines, &block), Holds::Kind(kind) if kind != c.kind())
        })
        .map(|c| c.kind())
        .collect();
    lines
        .iter()
        .map(|line| {
            let Some(block) = line.block.as_deref() else {
                return false;
            };
            let (Some(channel), Some(kind)) = (channel_of(block), kind_of(&line.name)) else {
                return false;
            };
            if holds(lines, block) == Holds::Other {
                return false;
            }
            let own = channels
                .iter()
                .any(|c| c.name() == channel && c.kind() == kind);
            own || !live.contains(&kind)
        })
        .collect()
}

/// Your assignments in a `.env`: every line Escadre doesn't write.
struct Yours {
    lines: Vec<EnvLine>,
    /// Those lines alone, so `dotenv::value` reads the last value you assign.
    text: String,
}

impl Yours {
    /// Your lines of a profile's `.env`, for an agent listening to `channels` (none for another
    /// profile's file).
    fn in_profile(text: &str, channels: &[ChannelSpec]) -> Yours {
        let lines = dotenv::scan(text);
        let opened: Vec<&str> = opened_blocks(text).collect();
        let escadres = written(&lines, &opened, channels);
        let yours = lines
            .into_iter()
            .zip(escadres)
            .filter(|(_, escadres)| !escadres)
            .map(|(line, _)| line)
            .collect();
        Yours::of(text, yours)
    }

    /// Every line of the default profile's `.env`, where Escadre never writes.
    fn every(text: &str) -> Yours {
        Yours::of(text, dotenv::scan(text))
    }

    /// `lines` of `text`.
    fn of(text: &str, lines: Vec<EnvLine>) -> Yours {
        let raw: Vec<&str> = text.split('\n').collect();
        // `scan` numbers the lines of this same split from 1.
        let text = lines
            .iter()
            .filter_map(|line| raw.get(line.line - 1).copied())
            .collect::<Vec<_>>()
            .join("\n");
        Yours { lines, text }
    }

    /// `name` has a non-empty value in your last line for it.
    fn set(&self, name: &str) -> bool {
        dotenv::value(&self.text, name).is_some()
    }
}

/// What one `inspect` call reads.
struct Look<'a> {
    agent: &'a AgentSpec,
    ctx: &'a ProviderContext<'a>,
    profile: Profile,
    /// `P/.env`, empty when it's missing.
    env_text: String,
    /// Your lines of `P/.env`.
    yours: Yours,
}

impl Look<'_> {
    /// `path` as messages show it.
    fn shown(&self, path: &str) -> String {
        tilde(path, &self.ctx.home)
    }

    /// `P/<relative>`.
    fn in_profile(&self, relative: &str) -> String {
        format!("{}/{relative}", self.profile.dir)
    }

    /// `R/<relative>`.
    fn in_root(&self, relative: &str) -> String {
        format!("{}/{relative}", self.profile.root.trim_end_matches('/'))
    }

    /// The kinds of channel the agent listens to, Slack first.
    fn kinds(&self) -> Vec<ChannelKind> {
        KINDS
            .into_iter()
            .filter(|kind| self.agent.channels.iter().any(|c| c.kind() == *kind))
            .collect()
    }

    /// `hermes/duplicate-block` once for each `channels.<c>` block `P/.env` opens more than once,
    /// in file order, for a channel the agent no longer listens to. The agent's own blocks are
    /// resources the plan reads, and `read` refuses them with the same diagnostic.
    fn duplicates(&self, found: &mut Vec<Diagnostic>) {
        let stale = |block: &str| {
            channel_of(block).is_some_and(|c| !self.agent.channels.iter().any(|o| o.name() == c))
        };
        let mut seen: Vec<&str> = Vec::new();
        let mut reported: Vec<&str> = Vec::new();
        for block in opened_blocks(&self.env_text).filter(|block| stale(block)) {
            if !seen.contains(&block) {
                seen.push(block);
            } else if !reported.contains(&block) {
                found.push(duplicate_block(
                    &self.shown(&self.in_profile(".env")),
                    block,
                ));
                reported.push(block);
            }
        }
    }

    /// `hermes/unchecked-home`: Escadre can't read `path`, so it can't compare it.
    fn unchecked(&self, path: &str, fix: &str) -> Diagnostic {
        Diagnostic::warning(
            "hermes/unchecked-home",
            format!(
                "{} can't be read, so Escadre can't check it for the same bot",
                self.shown(path)
            ),
        )
        .with_fix(fix)
    }

    /// Rows 1 to 4: the profile itself, Escadre's block of `config.yaml`, and the root config.
    fn profile_and_config(&self, found: &mut Vec<Diagnostic>) -> Result<()> {
        let fs = self.ctx.fs;
        let name = self.agent.name.as_str();
        if !fs.exists(&self.profile.dir)? {
            found.push(
                Diagnostic::warning(
                    "hermes/experimental",
                    "Escadre's hermes support for profiles created without hermes profile create is experimental",
                )
                .with_fix(format!(
                    "after apply, run hermes -p {name} once to check that it starts"
                )),
            );
        }
        let config_file = self.in_profile("config.yaml");
        let config = fs.read(&config_file)?;
        let has_block = config
            .as_deref()
            .is_some_and(|text| matches!(read_block(Some(text), SETTINGS, &BLOCK), Ok(Some(_))));
        if !has_block {
            found.push(
                Diagnostic::warning(
                    "hermes/experimental",
                    "Escadre's hermes support for sharing config.yaml with Hermes is experimental",
                )
                .with_fix(format!(
                    "after apply, check that hermes -p {name} starts and that escadre drift stays clean"
                )),
            );
        }
        if let Some(text) = &config {
            let yours = top_level_keys(&outside_block(text));
            for (key, _) in settings(self.agent, &self.profile.dir) {
                if yours.contains(&key) {
                    let from = match key.as_str() {
                        "terminal" => "workspace",
                        "platform_toolsets" => "rights.deny",
                        "mcp_servers" => "tools",
                        other => other,
                    };
                    found.push(
                        Diagnostic::error(
                            "hermes/config-conflict",
                            format!(
                                "{} already sets {key} outside Escadre's block",
                                self.shown(&config_file)
                            ),
                        )
                        .with_fix(format!(
                            "remove it there, or leave {from} out of escadre.yaml"
                        )),
                    );
                }
            }
        }
        if !self.agent.channels.is_empty() {
            let root_config = self.in_root("config.yaml");
            if let Some(text) = fs.read(&root_config)? {
                let keys = top_level_keys(&text);
                if keys
                    .iter()
                    .any(|k| k == "multiplex_profiles" || k == "profile_routes")
                {
                    let shown = self.shown(&root_config);
                    found.push(
                        Diagnostic::error(
                            "hermes/multiplexed",
                            format!(
                                "{shown} routes profiles through one gateway, so {name}'s bot could be served twice"
                            ),
                        )
                        .with_fix(format!(
                            "remove multiplex_profiles and profile_routes from {shown}"
                        )),
                    );
                }
            }
        }
        Ok(())
    }

    /// Rows 5 to 9: the bots and the people the profile's gateway could answer.
    fn channels(&self, found: &mut Vec<Diagnostic>) -> Result<()> {
        let name = self.agent.name.as_str();
        let env_file = self.shown(&self.in_profile(".env"));
        self.duplicates(found);
        let kinds = self.kinds();
        let mut controlled: Vec<&str> = kinds
            .iter()
            .flat_map(|k| channel_keys(*k))
            .copied()
            .collect();
        if !kinds.is_empty() {
            controlled.push(ALLOW_ALL);
        }
        let mut reported: Vec<&str> = Vec::new();
        for line in &self.yours.lines {
            let key = line.name.as_str();
            if controlled.contains(&key) && !reported.contains(&key) {
                found.push(
                    Diagnostic::error(
                        "hermes/env-conflict",
                        format!("{env_file} already sets {key} outside Escadre's block"),
                    )
                    .with_fix("remove that line"),
                );
                reported.push(key);
            }
        }
        for kind in KINDS {
            if kinds.contains(&kind) {
                continue;
            }
            let connected: Vec<&str> = bot_keys(kind)
                .iter()
                .copied()
                .filter(|key| self.yours.set(key))
                .collect();
            if !connected.is_empty() {
                found.push(
                    Diagnostic::error(
                        "hermes/user-channel",
                        format!(
                            "{env_file} also connects {} ({}), which isn't in escadre.yaml",
                            kind.as_str(),
                            connected.join(", ")
                        ),
                    )
                    .with_fix("remove it, or declare that channel in escadre.yaml"),
                );
            }
        }
        // How Hermes reads the flag isn't verified: anything that could turn it on counts.
        let whatsapp = dotenv::value(&self.yours.text, "WHATSAPP_ENABLED").is_some_and(|v| {
            !["false", "0", "no", "off"]
                .iter()
                .any(|off| v.expose().eq_ignore_ascii_case(off))
        });
        let strict = !toolsets_off(self.agent).is_empty();
        for (platform, key, on) in [
            (
                "discord",
                "DISCORD_BOT_TOKEN",
                self.yours.set("DISCORD_BOT_TOKEN"),
            ),
            ("whatsapp", "WHATSAPP_ENABLED", whatsapp),
        ] {
            if !on {
                continue;
            }
            let message =
                format!("{env_file} also connects {platform} ({key}), which isn't in escadre.yaml");
            let d = if strict {
                Diagnostic::error("hermes/user-channel", message)
            } else {
                Diagnostic::warning("hermes/user-channel", message)
            };
            found.push(d.with_fix(format!(
                "remove it, so every channel {name} answers is in escadre.yaml"
            )));
        }
        if !self.agent.channels.is_empty() {
            let mut paired = false;
            for store in ["pairing", "platforms/pairing"] {
                paired |= self.ctx.fs.exists(&self.in_profile(store))?;
            }
            if paired {
                found.push(
                    Diagnostic::error(
                        "hermes/pairing",
                        format!(
                            "profile {name} has paired users, who may get answers without being in users"
                        ),
                    )
                    .with_fix(format!(
                        "delete {} (or platforms/pairing), or list those people in users",
                        self.shown(&self.in_profile("pairing"))
                    )),
                );
            }
        }
        self.tokens_in_use(found)
    }

    /// Row 9: the default profile's `.env` and every other profile's, compared in memory with
    /// each channel's resolved secrets. What can't be read, a file or the directory of profiles,
    /// warns `hermes/unchecked-home` and the scan goes on (DECISIONS 51).
    fn tokens_in_use(&self, found: &mut Vec<Diagnostic>) -> Result<()> {
        let fs = self.ctx.fs;
        let mut secrets: Vec<(&str, Vec<&str>)> = Vec::new();
        for channel in &self.agent.channels {
            let values: Vec<&str> = channel
                .secret_vars()
                .into_iter()
                .filter_map(|var| self.agent.vars.get(var))
                .filter(|secret| !secret.is_placeholder())
                .map(|secret| secret.expose())
                .collect();
            if !values.is_empty() {
                secrets.push((channel.name(), values));
            }
        }
        if secrets.is_empty() {
            return Ok(());
        }
        self.compare(&self.in_root(".env"), &secrets, Yours::every, found);
        let profiles = self.in_root("profiles");
        // Over SSH a directory you can't list reads as no directory at all, though it exists.
        let others = match fs.list_dir(&profiles) {
            Ok(Some(others)) => others,
            Ok(None) if matches!(fs.exists(&profiles), Ok(false)) => Vec::new(),
            Ok(None) | Err(_) => {
                let fix = "check its permissions, so Escadre can compare your other profiles";
                found.push(self.unchecked(&profiles, fix));
                Vec::new()
            }
        };
        let theirs = |text: &str| Yours::in_profile(text, &[]);
        for other in others {
            if other == self.agent.name {
                continue;
            }
            let dir = format!("{profiles}/{other}");
            let file = format!("{dir}/.env");
            // A file, or a directory without `.env`, is skipped. One that can't be listed (or,
            // over SSH, lists as no directory) may still let its `.env` be read.
            let read_env = match fs.list_dir(&dir) {
                Ok(Some(entries)) => entries.iter().any(|e| e == ".env"),
                Ok(None) => !matches!(fs.exists(&file), Ok(false)),
                Err(_) => true,
            };
            if read_env {
                self.compare(&file, &secrets, theirs, found);
            }
        }
        Ok(())
    }

    /// `hermes/token-in-use` for each channel whose secrets are the bot of `file`, read as
    /// `yours` gives its lines.
    fn compare(
        &self,
        file: &str,
        secrets: &[(&str, Vec<&str>)],
        yours: impl Fn(&str) -> Yours,
        found: &mut Vec<Diagnostic>,
    ) {
        let text = match self.ctx.fs.read(file) {
            Ok(Some(text)) => text,
            Ok(None) => return,
            Err(_) => {
                let fix = "check its permissions, or remove it if it's unused";
                found.push(self.unchecked(file, fix));
                return;
            }
        };
        let theirs = yours(&text);
        let bots: Vec<_> = BOTS
            .iter()
            .filter_map(|key| dotenv::value(&theirs.text, key))
            .collect();
        for (channel, values) in secrets {
            if bots.iter().any(|bot| values.contains(&bot.expose())) {
                found.push(
                    Diagnostic::error(
                        "hermes/token-in-use",
                        format!(
                            "{} uses the same bot as channels.{channel}",
                            self.shown(file)
                        ),
                    )
                    .with_fix(format!(
                        "remove it there, so only {} answers on that bot",
                        self.agent.name
                    )),
                );
            }
        }
    }

    /// Rows 10 and 11: the host's environment, and a system prompt from outside escadre.yaml.
    fn environment(&self, found: &mut Vec<Diagnostic>) {
        let present = &self.ctx.env_present;
        let overriding: Vec<&str> = OVERRIDES
            .into_iter()
            .filter(|name| present.contains(*name))
            .collect();
        if !overriding.is_empty() {
            let (verb, them) = if overriding.len() == 1 {
                ("is", "it")
            } else {
                ("are", "them")
            };
            found.push(
                Diagnostic::warning(
                    "hermes/env-override",
                    format!(
                        "{} {verb} set in this host's environment and can override the profile's .env",
                        overriding.join(", ")
                    ),
                )
                .with_fix(format!("unset {them} where you start the gateway")),
            );
        }
        if present.contains(EPHEMERAL) || self.yours.set(EPHEMERAL) {
            found.push(
                Diagnostic::warning(
                    "hermes/ephemeral-prompt",
                    format!(
                        "{EPHEMERAL} is set, so {} can run with instructions that aren't in escadre.yaml",
                        self.agent.name
                    ),
                )
                .with_fix("unset it in the environment and in the profile's .env"),
            );
        }
    }

    /// Rows 12 to 15: plaintext secrets, skills and instructions Hermes also loads, credentials.
    fn secrets_and_instructions(&self, found: &mut Vec<Diagnostic>) -> Result<()> {
        let fs = self.ctx.fs;
        let name = self.agent.name.as_str();
        let dir = self.shown(&self.profile.dir);
        let yours = &self.yours.lines;
        let auth = fs.exists(&self.in_profile("auth.json"))?;
        let mut names = materialized(self.agent);
        for line in yours {
            let secret = SECRET_SUFFIXES.iter().any(|s| line.name.ends_with(s));
            if secret && !line.empty && !names.contains(&line.name) {
                names.push(line.name.clone());
            }
        }
        if auth {
            names.push("auth.json".into());
        }
        if !names.is_empty() {
            found.push(
                Diagnostic::warning(
                    "hermes/plaintext-secrets",
                    format!(
                        "profile {name} stores secrets in plaintext: {}",
                        names.join(", ")
                    ),
                )
                .with_fix(format!(
                    "keep {dir} readable only by you (Escadre writes its files there with mode 600)"
                )),
            );
        }
        for skill in &self.agent.skills {
            let local = self.in_profile(&format!("skills/{}", skill.name));
            if fs.exists(&local)? {
                found.push(
                    Diagnostic::warning(
                        "hermes/skill-shadowed",
                        format!(
                            "{} hides the {} skill from escadre.yaml",
                            self.shown(&local),
                            skill.name
                        ),
                    )
                    .with_fix("delete it, or rename one of the two skills"),
                );
            }
        }
        if let Some(workspace) = &self.agent.workspace {
            let agents_md = fs.read(&format!("{workspace}/AGENTS.md"))?;
            if agents_md.is_some_and(|text| !text.starts_with(HEADER)) {
                found.push(
                    Diagnostic::warning(
                        "hermes/workspace-agents",
                        format!(
                            "AGENTS.md in {name}'s workspace may add instructions that aren't in escadre.yaml"
                        ),
                    )
                    .with_fix("move its content into the role file, or delete it"),
                );
            }
        }
        let key_in_file = yours
            .iter()
            .any(|line| !line.empty && line.name.ends_with("_API_KEY"));
        let key_on_host = PRESENCE
            .iter()
            .filter(|n| n.ends_with("_API_KEY"))
            .any(|n| self.ctx.env_present.contains(*n));
        if !key_in_file && !auth && !key_on_host {
            found.push(
                Diagnostic::warning(
                    "hermes/no-credentials",
                    format!("profile {name} has no model API key or sign-in yet"),
                )
                .with_fix(format!(
                    "add your API key to {dir}/.env, outside Escadre's block"
                )),
            );
        }
        Ok(())
    }
}

/// `text` without Escadre's block; all of it when the block has no END line.
fn outside_block(text: &str) -> String {
    match remove_block(Some(text), SETTINGS, &BLOCK) {
        Ok(rest) => rest.unwrap_or_default(),
        Err(_) => text.to_string(),
    }
}

/// The keys of the lines at column 0 that start a mapping entry: `key:`, `"key":` or `'key':`,
/// the colon followed by a blank or the end of the line.
fn top_level_keys(text: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for line in text.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let (key, rest) = match line.chars().next() {
            None | Some('#' | ' ' | '\t') => continue,
            Some(quote @ ('"' | '\'')) => match line[1..].find(quote) {
                Some(end) => (&line[1..end + 1], &line[end + 2..]),
                None => continue,
            },
            Some(_) => match line.find(':') {
                Some(colon) => (line[..colon].trim_end(), &line[colon..]),
                None => continue,
            },
        };
        let Some(after) = rest.trim_start_matches([' ', '\t']).strip_prefix(':') else {
            continue;
        };
        if after.is_empty() || after.starts_with([' ', '\t']) {
            keys.push(key.to_string());
        }
    }
    keys
}
