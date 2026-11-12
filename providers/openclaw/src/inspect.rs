//! `inspect` (M4 spec §7.8): a read-only look at the host's OpenClaw setup, through `ctx.fs`
//! only. It never runs `openclaw` and never contacts the gateway. Messages name keys and files,
//! never a value from them.

use std::borrow::Cow;

use escadre_provider::kit::json_keys::{Syntax, is_plain_json, parse};
use escadre_provider::{
    AgentSpec, ChannelSpec, Diagnostic, Provider, ProviderContext, Result, Secret,
};
use serde_json::{Map, Value};

use crate::paths::{CONFIG_PATH, PROFILE, STATE_DIR, config_file, tilde, var};
use crate::{OpenClaw, is_marker};

/// The workspace files OpenClaw injects besides `AGENTS.md` (`MEMORY.md` is the agent's memory).
const INSTRUCTION_FILES: [&str; 4] = ["SOUL.md", "USER.md", "IDENTITY.md", "BOOTSTRAP.md"];
/// The keys that hold a channel's secrets.
const TOKEN_KEYS: [&str; 3] = ["botToken", "appToken", "signingSecret"];

pub fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
    let name = agent.name.as_str();
    let mut found = Vec::new();
    // A relative home fails `render` with its own diagnostic; there's no file to look at.
    if let Ok(config) = config_file(&ctx.home, &ctx.env) {
        let shown = tilde(&config, &ctx.home);
        // A missing or broken file stops the checks that read it, not the others.
        let parsed = match ctx.fs.read(&config)? {
            None => {
                found.push(
                    Diagnostic::error("openclaw/no-config", format!("can't find {shown}"))
                        .with_fix("set up OpenClaw on this machine first, then rerun"),
                );
                None
            }
            Some(text) => match parse(Some(&text), Syntax::Json5) {
                Err(e) => {
                    found.push(
                        Diagnostic::error("openclaw/parse", format!("can't read {shown}: {e}"))
                            .with_fix("fix that line, then rerun"),
                    );
                    None
                }
                Ok(doc) => Some((text, doc)),
            },
        };
        ambiguous(ctx, &mut found);
        if let Some((text, doc)) = &parsed {
            let file = File {
                agent,
                ctx,
                config: &config,
                shown: &shown,
                doc,
            };
            file.check(text, &mut found)?;
        }
    }
    instructions(agent, ctx, &mut found)?;
    Ok(found
        .into_iter()
        .map(|d| {
            d.with_agent(name)
                .with_path(vec!["agents".into(), name.into()])
        })
        .collect())
}

/// `openclaw/ambiguous-home`: which of the two wins isn't verified.
fn ambiguous(ctx: &ProviderContext, found: &mut Vec<Diagnostic>) {
    let set = |key| var(&ctx.env, key).is_some();
    if set(STATE_DIR) && set(PROFILE) && !set(CONFIG_PATH) {
        found.push(
            Diagnostic::error(
                "openclaw/ambiguous-home",
                "both OPENCLAW_STATE_DIR and OPENCLAW_PROFILE are set on this host",
            )
            .with_fix("unset one, or set OPENCLAW_CONFIG_PATH"),
        );
    }
}

/// `openclaw/workspace-instructions`: files OpenClaw injects that Escadre doesn't write.
fn instructions(
    agent: &AgentSpec,
    ctx: &ProviderContext,
    found: &mut Vec<Diagnostic>,
) -> Result<()> {
    let Some(workspace) = agent.workspace.as_deref() else {
        return Ok(());
    };
    let mut written = Vec::new();
    for file in INSTRUCTION_FILES {
        let content = ctx.fs.read(&format!("{workspace}/{file}"))?;
        if content.is_some_and(|c| !c.trim().is_empty()) {
            written.push(file);
        }
    }
    if !written.is_empty() {
        found.push(
            Diagnostic::warning(
                "openclaw/workspace-instructions",
                format!(
                    "{} in {}'s workspace add instructions that aren't in escadre.yaml",
                    written.join(", "),
                    agent.name
                ),
            )
            .with_fix("empty them, or move their content into the role file"),
        );
    }
    Ok(())
}

/// One OpenClaw config file, parsed.
struct Config<'a> {
    doc: Cow<'a, Map<String, Value>>,
    /// The path as messages show it.
    shown: String,
    /// The file Escadre writes for this agent.
    own: bool,
}

/// An account in a config: `channels.<type>.accounts.<key>`, or the single-account form
/// `channels.<type>` itself.
struct Account<'a> {
    dotted: String,
    key: Option<&'a str>,
    value: &'a Map<String, Value>,
}

struct File<'a> {
    agent: &'a AgentSpec,
    ctx: &'a ProviderContext<'a>,
    config: &'a str,
    shown: &'a str,
    doc: &'a Map<String, Value>,
}

impl File<'_> {
    fn check(&self, text: &str, found: &mut Vec<Diagnostic>) -> Result<()> {
        let agent = self.agent;
        let name = agent.name.as_str();
        let shown = self.shown;
        let kinds = self.kinds();

        // `$include` on the way to a key Escadre writes.
        let mut on_the_way: Vec<(String, Option<&Map<String, Value>>)> = vec![
            ("the top level".into(), Some(self.doc)),
            ("agents".into(), object(self.doc, &["agents"])),
            (
                "agents.entries".into(),
                object(self.doc, &["agents", "entries"]),
            ),
        ];
        if !kinds.is_empty() {
            on_the_way.push(("channels".into(), object(self.doc, &["channels"])));
        }
        for kind in &kinds {
            on_the_way.push((
                format!("channels.{kind}"),
                object(self.doc, &["channels", kind]),
            ));
            on_the_way.push((
                format!("channels.{kind}.accounts"),
                object(self.doc, &["channels", kind, "accounts"]),
            ));
        }
        for (dotted, map) in on_the_way {
            if map.is_some_and(|m| m.contains_key("$include")) {
                found.push(
                    Diagnostic::error(
                        "openclaw/include",
                        format!(
                            "{shown} uses $include in {dotted}, so Escadre can't see every agent, channel and binding"
                        ),
                    )
                    .with_fix("move the included settings into openclaw.json"),
                );
            }
        }
        // Check bindings for $include when agent has channels.
        if !kinds.is_empty()
            && let Some(bindings) = self.doc.get("bindings")
        {
            match bindings {
                Value::Object(obj) if obj.contains_key("$include") => {
                    found.push(
                        Diagnostic::error(
                            "openclaw/include",
                            format!(
                                "{shown} uses $include in bindings, so Escadre can't see every agent, channel and binding"
                            ),
                        )
                        .with_fix("move the included settings into openclaw.json"),
                    );
                }
                Value::Array(arr) => {
                    for binding in arr {
                        if let Value::Object(obj) = binding
                            && obj.contains_key("$include")
                        {
                            found.push(
                                Diagnostic::error(
                                    "openclaw/include",
                                    format!(
                                        "{shown} uses $include in bindings, so Escadre can't see every agent, channel and binding"
                                    ),
                                )
                                .with_fix("move the included settings into openclaw.json"),
                            );
                            break;
                        }
                    }
                }
                _ => {}
            }
        }

        // Explicit ownership.
        let explicit = object(self.doc, &["agents"])
            .and_then(|a| a.get("ownership"))
            .and_then(Value::as_str)
            == Some("explicit");
        if !explicit && !agent.channels.is_empty() {
            found.push(
                Diagnostic::error(
                    "openclaw/needs-ownership",
                    format!(
                        "{name} listens to channels, so OpenClaw needs agents.ownership set to \"explicit\""
                    ),
                )
                .with_fix(format!(
                    "add \"ownership\": \"explicit\" under agents in {shown} (channels you set up yourself then need a binding too)"
                )),
            );
        }
        let has_default = object(self.doc, &["agents", "entries"]).is_some_and(|entries| {
            entries
                .values()
                .any(|e| e.get("default") == Some(&Value::Bool(true)))
        });
        if !explicit && agent.channels.is_empty() && !has_default {
            found.push(
                Diagnostic::error(
                    "openclaw/needs-ownership",
                    format!(
                        "OpenClaw needs agents.ownership set to \"explicit\" before Escadre adds agents to {shown}"
                    ),
                )
                .with_fix(
                    "add \"ownership\": \"explicit\" under agents, or mark your main agent \"default\": true",
                ),
            );
        }

        // Bindings of yours that can take an Escadre account's messages.
        if let Some(Value::Array(bindings)) = self.doc.get("bindings") {
            for (i, binding) in bindings.iter().enumerate() {
                if is_escadre_binding(binding) {
                    continue;
                }
                let matched = binding.get("match");
                let field = |key: &str| matched.and_then(|m| m.get(key));
                let Some(kind) = field("channel").and_then(Value::as_str) else {
                    continue;
                };
                let account = field("accountId");
                for channel in agent.channels.iter().filter(|c| c.kind().as_str() == kind) {
                    let c = channel.name();
                    let takes = match account {
                        None => true,
                        Some(Value::String(id)) => id == "*" || id == c,
                        Some(_) => false,
                    };
                    if takes {
                        found.push(
                            Diagnostic::error(
                                "openclaw/binding-conflict",
                                format!(
                                    "bindings[{i}] in {shown} can also take messages for {kind} account {c}"
                                ),
                            )
                            .with_fix("remove it, or limit its match to another accountId"),
                        );
                    }
                }
            }
        }

        // Settings next to Escadre's accounts, which they might reach.
        if let Some(first) = kinds.first() {
            let fix = |kind: &str| {
                format!(
                    "move them under channels.{kind}.accounts.<name>, so they can't reach Escadre's accounts"
                )
            };
            if let Some(defaults) =
                object(self.doc, &["channels", "defaults"]).filter(|d| !d.is_empty())
            {
                let keys: Vec<&str> = defaults.keys().map(String::as_str).collect();
                found.push(
                    Diagnostic::error(
                        "openclaw/channel-settings",
                        format!(
                            "channels.defaults in {shown} sets {}, and Escadre adds accounts next to them",
                            keys.join(", ")
                        ),
                    )
                    .with_fix(fix(first)),
                );
            }
            for kind in &kinds {
                let Some(settings) = object(self.doc, &["channels", kind]) else {
                    continue;
                };
                let keys: Vec<&str> = settings
                    .keys()
                    .map(String::as_str)
                    .filter(|k| *k != "accounts" && *k != "defaultAccount")
                    .collect();
                if !keys.is_empty() {
                    found.push(
                        Diagnostic::error(
                            "openclaw/channel-settings",
                            format!(
                                "channels.{kind} in {shown} sets {} directly, and Escadre adds accounts next to them",
                                keys.join(", ")
                            ),
                        )
                        .with_fix(fix(kind)),
                    );
                }
            }
        }

        // The agent's bots in another account, here or in another OpenClaw home.
        let mut unchecked = Vec::new();
        if !agent.channels.is_empty() {
            let docs = self.docs(found)?;
            for channel in &agent.channels {
                for doc in &docs {
                    for account in accounts(doc, channel.kind().as_str()) {
                        if self.is_exempt(doc, channel.kind().as_str(), &account) {
                            continue;
                        }
                        let at = format!("{} in {}", account.dotted, doc.shown);
                        if self.same_bot(channel, account.value) {
                            found.push(
                                Diagnostic::error(
                                    "openclaw/shared-bot",
                                    format!(
                                        "{at} uses the same bot as channels.{}",
                                        channel.name()
                                    ),
                                )
                                .with_fix("remove that account, or declare it in escadre.yaml"),
                            );
                        } else if hides_its_token(account.value) {
                            unchecked.push(
                                Diagnostic::warning(
                                    "openclaw/unchecked-account",
                                    format!("{at} keeps its token where Escadre can't compare it"),
                                )
                                .with_fix(format!(
                                    "make sure it isn't the bot behind channels.{}",
                                    channel.name()
                                )),
                            );
                        }
                    }
                }
            }
        }
        found.append(&mut unchecked);

        if !is_plain_json(text) {
            found.push(
                Diagnostic::warning(
                    "openclaw/comments",
                    format!(
                        "{shown} has comments or JSON5 syntax, and apply rewrites it as plain JSON"
                    ),
                )
                .with_fix("keep notes elsewhere (OpenClaw's own writes drop them too)"),
            );
        }
        if let Some(servers) = object(self.doc, &["mcp", "servers"]).filter(|s| !s.is_empty()) {
            let names: Vec<&str> = servers.keys().map(String::as_str).collect();
            found.push(
                Diagnostic::warning(
                    "openclaw/user-tools",
                    format!(
                        "{shown} loads MCP servers for every agent, {name} included: {}",
                        names.join(", ")
                    ),
                )
                .with_fix(format!(
                    "remove them from {shown} if {name} shouldn't have them"
                )),
            );
        }
        if object(self.doc, &["tools", "elevated"]).and_then(|e| e.get("enabled"))
            == Some(&Value::Bool(true))
        {
            found.push(
                Diagnostic::warning(
                    "openclaw/elevated",
                    format!(
                        "tools.elevated is on, so some senders can run elevated commands through {name}"
                    ),
                )
                .with_fix(format!("set tools.elevated.enabled to false in {shown}")),
            );
        }
        if object(self.doc, &["agents", "defaults"]).is_some_and(|d| d.contains_key("tools")) {
            found.push(
                Diagnostic::warning(
                    "openclaw/default-tools",
                    format!("agents.defaults.tools in {shown} also applies to {name}"),
                )
                .with_fix("move those rules into escadre.yaml, or remove them"),
            );
        }
        let mut plaintext: Vec<String> = OpenClaw.materializes(agent);
        plaintext.extend(self.other_plaintext());
        if !plaintext.is_empty() {
            found.push(
                Diagnostic::warning(
                    "openclaw/plaintext-secrets",
                    format!(
                        "{shown} stores secrets in plaintext: {}",
                        plaintext.join(", ")
                    ),
                )
                .with_fix("keep it readable only by you (Escadre writes it with mode 600)"),
            );
        }
        Ok(())
    }

    /// The channel types the agent listens to, first use first.
    fn kinds(&self) -> Vec<&'static str> {
        let mut kinds = Vec::new();
        for kind in self.agent.channels.iter().map(|c| c.kind().as_str()) {
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        kinds
    }

    /// This config, then `openclaw.json` in every other `.openclaw` or `.openclaw-<name>`
    /// directory of the home. A file that doesn't parse can't be compared and is left out.
    /// An unreadable home emits a warning but doesn't fail the inspection.
    fn docs(&self, found: &mut Vec<Diagnostic>) -> Result<Vec<Config<'_>>> {
        let mut docs = vec![Config {
            doc: Cow::Borrowed(self.doc),
            shown: self.shown.to_string(),
            own: true,
        }];
        let home = self.ctx.home.trim_end_matches('/');
        let own_dir = self.config.rsplit_once('/').map_or("", |(dir, _)| dir);
        let Some(entries) = self.ctx.fs.list_dir(home)? else {
            return Ok(docs);
        };
        for entry in entries {
            if entry != ".openclaw" && !entry.starts_with(".openclaw-") {
                continue;
            }
            let dir = format!("{home}/{entry}");
            if dir == own_dir {
                continue;
            }
            // Skip entries that aren't directories.
            if self.ctx.fs.list_dir(&dir)?.is_none() {
                continue;
            }
            let path = format!("{dir}/openclaw.json");
            let text = match self.ctx.fs.read(&path) {
                Ok(Some(t)) => t,
                Ok(None) => continue,
                Err(_) => {
                    found.push(
                        Diagnostic::warning(
                            "openclaw/unchecked-home",
                            format!(
                                "{} can't be read, so Escadre can't check it for the same bot",
                                tilde(&dir, &self.ctx.home)
                            ),
                        )
                        .with_fix("check its permissions, or remove it if it's unused"),
                    );
                    continue;
                }
            };
            if let Ok(doc) = parse(Some(&text), Syntax::Json5) {
                docs.push(Config {
                    doc: Cow::Owned(doc),
                    shown: tilde(&path, &self.ctx.home),
                    own: false,
                });
            }
        }
        Ok(docs)
    }

    /// The agent's own accounts in its file, and accounts an Escadre binding routes anywhere,
    /// are never "another account".
    fn is_exempt(&self, doc: &Config, kind: &str, account: &Account) -> bool {
        let Some(key) = account.key else { return false };
        let own = doc.own
            && self
                .agent
                .channels
                .iter()
                .any(|c| c.kind().as_str() == kind && c.name() == key);
        own || routed_by_escadre(&doc.doc, kind, key)
    }

    /// True when `account` holds one of `channel`'s secrets: the same value (when it's
    /// resolved), or `${NAME}` with the same variable.
    fn same_bot(&self, channel: &ChannelSpec, account: &Map<String, Value>) -> bool {
        let tokens: Vec<&str> = TOKEN_KEYS
            .iter()
            .filter_map(|k| account.get(*k).and_then(Value::as_str))
            .collect();
        channel.secret_vars().into_iter().any(|var| {
            let reference = format!("${{{var}}}");
            let value = self
                .agent
                .vars
                .get(var)
                .filter(|s| !s.is_placeholder())
                .map(Secret::expose);
            tokens.iter().any(|t| *t == reference || Some(*t) == value)
        })
    }

    /// Plaintext secrets in this file besides the agent's: channel tokens that aren't exactly
    /// `${NAME}` (top level of a type, or an account that isn't Escadre's), and MCP server
    /// environment values. Dotted, in file order.
    fn other_plaintext(&self) -> Vec<String> {
        let mut keys = Vec::new();
        let plain = |v: &Value| v.as_str().is_some_and(|s| !is_reference(s));
        let own = Config {
            doc: Cow::Borrowed(self.doc),
            shown: self.shown.to_string(),
            own: true,
        };
        for (root, value) in self.doc {
            match (root.as_str(), value) {
                ("channels", Value::Object(types)) => {
                    for (kind, settings) in types {
                        let Value::Object(settings) = settings else {
                            continue;
                        };
                        // Iterate settings in file order, checking each key.
                        for (key, val) in settings {
                            if TOKEN_KEYS.contains(&key.as_str()) && plain(val) {
                                keys.push(format!("channels.{kind}.{key}"));
                            } else if key == "accounts" {
                                // Handle accounts at their position in the file.
                                if let Value::Object(accounts) = val {
                                    for (account_key, account) in accounts {
                                        let Value::Object(account_value) = account else {
                                            continue;
                                        };
                                        let account_obj = Account {
                                            dotted: format!(
                                                "channels.{kind}.accounts.{account_key}"
                                            ),
                                            key: Some(account_key),
                                            value: account_value,
                                        };
                                        if self.is_exempt(&own, kind, &account_obj) {
                                            continue;
                                        }
                                        for token_key in TOKEN_KEYS {
                                            if account_value.get(token_key).is_some_and(plain) {
                                                keys.push(format!(
                                                    "{}.{token_key}",
                                                    account_obj.dotted
                                                ));
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                ("mcp", Value::Object(mcp)) => {
                    let Some(Value::Object(servers)) = mcp.get("servers") else {
                        continue;
                    };
                    for (server, config) in servers {
                        let Some(Value::Object(env)) = config.get("env") else {
                            continue;
                        };
                        for (key, value) in env {
                            if plain(value) {
                                keys.push(format!("mcp.servers.{server}.env.{key}"));
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        keys
    }
}

/// The accounts of `kind` in `doc`, file order: the single-account form first (when it holds a
/// token), then each of `channels.<kind>.accounts`.
fn accounts<'a>(doc: &'a Config, kind: &str) -> Vec<Account<'a>> {
    let mut found = Vec::new();
    let Some(settings) = object(&doc.doc, &["channels", kind]) else {
        return found;
    };
    if TOKEN_KEYS
        .iter()
        .chain(["tokenFile"].iter())
        .any(|k| settings.contains_key(*k))
    {
        found.push(Account {
            dotted: format!("channels.{kind}"),
            key: None,
            value: settings,
        });
    }
    if let Some(Value::Object(accounts)) = settings.get("accounts") {
        for (key, account) in accounts {
            if let Value::Object(value) = account {
                found.push(Account {
                    dotted: format!("channels.{kind}.accounts.{key}"),
                    key: Some(key),
                    value,
                });
            }
        }
    }
    found
}

/// True when a binding whose `comment` starts with `escadre:` routes account `key` of `kind`.
fn routed_by_escadre(doc: &Map<String, Value>, kind: &str, key: &str) -> bool {
    let Some(Value::Array(bindings)) = doc.get("bindings") else {
        return false;
    };
    bindings.iter().filter(|b| is_escadre_binding(b)).any(|b| {
        let matched = b.get("match");
        let field = |k: &str| matched.and_then(|m| m.get(k)).and_then(Value::as_str);
        field("channel") == Some(kind) && field("accountId") == Some(key)
    })
}

fn is_escadre_binding(binding: &Value) -> bool {
    binding
        .get("comment")
        .and_then(Value::as_str)
        .is_some_and(is_marker)
}

/// A token Escadre can't compare: kept in a file, behind $include, or a reference object instead
/// of a string.
fn hides_its_token(account: &Map<String, Value>) -> bool {
    account.contains_key("tokenFile")
        || account.contains_key("$include")
        || TOKEN_KEYS
            .iter()
            .any(|k| account.get(*k).is_some_and(|v| !v.is_string()))
}

/// `${NAME}` and nothing else, `NAME` matching `^[A-Z_][A-Z0-9_]*$`.
fn is_reference(s: &str) -> bool {
    s.strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .is_some_and(|name| {
            !name.is_empty()
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name
                    .chars()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        })
}

/// The object at `keys` below `doc`, `None` when a step is missing or isn't an object.
fn object<'a>(doc: &'a Map<String, Value>, keys: &[&str]) -> Option<&'a Map<String, Value>> {
    let mut node = doc;
    for key in keys {
        node = node.get(*key)?.as_object()?;
    }
    Some(node)
}
