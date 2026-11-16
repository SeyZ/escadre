//! What `import` finds for `openclaw` (M7 spec §7.3): each entry of `agents.entries`, its
//! workspace, and the channels Escadre's bindings route to it, their tokens moved to variables.
//! No rights: OpenClaw's are rejected (M4 §7.4, DECISIONS 21). Read only; no row quotes a value,
//! and text from `openclaw.json` only when it passes M1's name grammar or doesn't look like a
//! secret (DECISIONS 80).

use escadre_provider::kit::import::{
    NOT_SHOWN, SecretSlot, agent_name, instruction_body, is_variable, looks_secret,
    variable_candidates,
};
use escadre_provider::kit::json_keys::{Pointer, Segment, Syntax, key_id, parse};
use escadre_provider::kit::walk::{skills, unreadable};
use escadre_provider::{
    ChannelSpec, Diagnostic, EntryKind, ImportedAgent, ImportedSecret, ListContext, Result, Secret,
    Unsupported,
};
use serde_json::{Map, Value};

use crate::is_marker;
use crate::paths::{config_file, tilde};

const KEEP_OUT: &str = "out of Escadre for now if they restrict it (sandbox and skills do); otherwise remove them, then rerun escadre import";

/// `^[a-z][a-z0-9-]{0,62}$`: M1's agent and channel names.
fn is_name(s: &str) -> bool {
    (1..=63).contains(&s.len())
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// A Slack channel ID as M4 checks it: `C` or `G`, then at least six uppercase letters or digits.
fn is_slack_channel(id: &str) -> bool {
    id.len() >= 7
        && id.starts_with(['C', 'G'])
        && id[1..]
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// A Telegram chat ID as M4 checks it: `-?[1-9][0-9]{0,18}`.
fn is_telegram_chat(id: &str) -> bool {
    let digits = id.strip_prefix('-').unwrap_or(id);
    (1..=19).contains(&digits.len())
        && digits.starts_with(|c: char| ('1'..='9').contains(&c))
        && digits.chars().all(|c| c.is_ascii_digit())
}

/// The keys a row may quote from the file, joined with `, ` (empty when none can be), and
/// ` (it looks like ...)` when it left out one that looks like a secret (DECISIONS 80).
fn quotable(keys: &[String]) -> (String, String) {
    let shown: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|k| !looks_secret(k))
        .collect();
    let hidden = match shown.len() < keys.len() {
        true => format!(" {NOT_SHOWN}"),
        false => String::new(),
    };
    (shown.join(", "), hidden)
}

/// `holds settings Escadre doesn't manage: a, b`, with only the keys [`quotable`] shows.
fn beyond(keys: &[String]) -> String {
    match quotable(keys) {
        (shown, hidden) if shown.is_empty() => {
            format!("holds settings Escadre doesn't manage{hidden}")
        }
        (shown, hidden) => format!("holds settings Escadre doesn't manage: {shown}{hidden}"),
    }
}

/// A token value that reads a variable, `${NAME}` or anything else holding `${`: whether it may
/// show a secret, in the name or in a default after `:-` (R6).
fn reference_looks_secret(value: &str) -> bool {
    looks_secret(
        &value
            .replace("${", " ")
            .replace('}', " ")
            .replace(":-", " "),
    )
}

fn k(s: &str) -> Segment {
    Segment::Key(s.to_string())
}

fn include(shown: &str, dotted: &str) -> Diagnostic {
    Diagnostic::error(
        "openclaw/include",
        format!(
            "{shown} uses $include in {dotted}, so Escadre can't see every agent, channel and binding"
        ),
    )
    .with_fix("move the included settings into openclaw.json")
}

/// Every entry of `agents.entries` in `C`, in file order. No `C`: none. A `C` that doesn't parse,
/// or `$include` on a path M4 writes: M4's diagnostic, and no candidate.
pub fn list(ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
    // A relative home names no file; `detect` and `inspect` say so.
    let Ok(config) = config_file(&ctx.host.home, &ctx.host.env) else {
        return Ok(Vec::new());
    };
    let Some(text) = ctx.host.fs.read(&config)? else {
        return Ok(Vec::new());
    };
    let shown = tilde(&config, &ctx.host.home);
    // M4's `openclaw/parse`: a line and a column, never text from the file.
    let doc = parse(Some(&text), Syntax::Json5).map_err(|e| {
        Diagnostic::error("openclaw/parse", format!("can't read {shown}: {e}"))
            .with_fix("fix that line, then rerun")
    })?;
    let object = |path: &[&str]| -> Option<&Map<String, Value>> {
        let mut at = &doc;
        for key in path {
            at = at.get(*key)?.as_object()?;
        }
        Some(at)
    };
    let mut on_the_way = vec![
        ("the top level".to_string(), Some(&doc)),
        ("agents".into(), object(&["agents"])),
        ("agents.entries".into(), object(&["agents", "entries"])),
        ("channels".into(), object(&["channels"])),
    ];
    for kind in ["slack", "telegram"] {
        on_the_way.push((format!("channels.{kind}"), object(&["channels", kind])));
        on_the_way.push((
            format!("channels.{kind}.accounts"),
            object(&["channels", kind, "accounts"]),
        ));
    }
    if let Some((dotted, _)) = on_the_way
        .iter()
        .find(|(_, m)| m.is_some_and(|m| m.contains_key("$include")))
    {
        return Err(include(&shown, dotted).into());
    }
    let has_include = |v: &Value| v.as_object().is_some_and(|m| m.contains_key("$include"));
    let bindings: Vec<Value> = match doc.get("bindings") {
        Some(Value::Array(list)) if list.iter().any(has_include) => {
            return Err(include(&shown, "bindings").into());
        }
        Some(Value::Array(list)) => list.clone(),
        Some(other) if has_include(other) => return Err(include(&shown, "bindings").into()),
        _ => Vec::new(),
    };
    let Some(entries) = object(&["agents", "entries"]) else {
        return Ok(Vec::new());
    };
    let file = File {
        ctx,
        config: &config,
        shown: &shown,
        doc: &doc,
        bindings: &bindings,
    };
    let mut agents = Vec::new();
    for (n, (id, entry)) in entries.iter().enumerate() {
        agents.push(file.agent(n + 1, id, entry)?);
    }
    Ok(agents)
}

/// `C`, parsed.
struct File<'a> {
    ctx: &'a ListContext<'a>,
    config: &'a str,
    /// `C` as messages show it.
    shown: &'a str,
    doc: &'a Map<String, Value>,
    bindings: &'a [Value],
}

/// One of Escadre's bindings to the entry.
struct Route {
    kind: String,
    account: String,
    place: Option<String>,
    marker: String,
}

impl File<'_> {
    /// The `n`th entry, `id`, as a candidate with every reason it can't be imported as it is.
    fn agent(&self, n: usize, id: &str, entry: &Value) -> Result<ImportedAgent> {
        let fs = self.ctx.host.fs;
        let named = is_name(id);
        // An id that isn't a name and looks like a secret is never shown, not even as a name.
        let hidden = !named && looks_secret(id);
        let label = match hidden {
            true => "agents.entries".to_string(),
            false => format!("agents.entries.{id}"),
        };
        // How fixes name the agent: its id when that's a name.
        let who = match named {
            true => id,
            false => "this agent",
        };
        let mut rows: Vec<Unsupported> = Vec::new();
        let mut a = ImportedAgent {
            name: match (named, hidden) {
                (true, _) => id.to_string(),
                (false, false) => agent_name(id),
                (false, true) => format!("agent-{n}"),
            },
            identity: id.to_string(),
            native: label.clone(),
            name_is_native: true,
            ..ImportedAgent::default()
        };
        if !named {
            let message = match hidden {
                true => format!("has an id Escadre can't use as an agent name {NOT_SHOWN}"),
                false => "has an id Escadre can't use as an agent name".to_string(),
            };
            rows.push(Unsupported::new(&label, message).with_fix(
                "rename it and its bindings in openclaw.json with lowercase letters, digits and dashes",
            ));
        }
        let entry = entry.as_object().cloned().unwrap_or_default();
        let mut other: Vec<String> = Vec::new();
        for (key, value) in &entry {
            match (key.as_str(), value) {
                ("workspace" | "contextInjection", _) => {}
                ("model", Value::String(model)) => a.model = Some(model.clone()),
                ("model", Value::Object(model)) if model.contains_key("fallbacks") => rows.push(
                    Unsupported::new(
                        &label,
                        "has a model with fallbacks, and Escadre writes one model",
                    )
                    .with_fix("set model to a \"provider/model\" string"),
                ),
                ("model", _) => rows.push(
                    Unsupported::new(
                        &label,
                        "has its model as an object, and Escadre writes a \"provider/model\" string",
                    )
                    .with_fix("write it as \"provider/model\""),
                ),
                ("tools", _) => rows.push(
                    Unsupported::new(
                        &label,
                        "has a tool policy, and Escadre can't set rights on openclaw yet",
                    )
                    .with_fix(format!(
                        "leave {who} out of Escadre for now: removing the policy would let it use more tools"
                    )),
                ),
                // R18: the default agent answers unrouted messages; removing it is no fix.
                ("default", Value::Bool(true)) => rows.push(
                    Unsupported::new(&label, "holds settings Escadre doesn't manage: default")
                        .with_fix(format!("leave {who} out of Escadre for now")),
                ),
                _ => other.push(key.clone()),
            }
        }
        if !other.is_empty() {
            rows.push(
                Unsupported::new(&label, beyond(&other))
                    .with_fix(format!("leave {who} {KEEP_OUT}")),
            );
        }
        if entry.get("contextInjection").and_then(Value::as_str) != Some("always") {
            rows.push(
                Unsupported::new(
                    &label,
                    "has no contextInjection \"always\", and Escadre always writes it",
                )
                .with_fix("add \"contextInjection\": \"always\" to it, then rerun escadre import"),
            );
        }
        match entry.get("workspace").and_then(Value::as_str) {
            None => rows.push(
                Unsupported::new(&label, "has no workspace, and Escadre needs one")
                    .with_fix("add \"workspace\" to it"),
            ),
            Some(w) if !w.starts_with('/') => rows.push(
                Unsupported::new(
                    &label,
                    "has a relative workspace, and Escadre writes absolute paths",
                )
                .with_fix("make it absolute"),
            ),
            Some(w) => {
                let w = w.trim_end_matches('/').to_string();
                // DECISIONS 43: what can't be read blocks this entry only, and never says why.
                match fs.read(&format!("{w}/AGENTS.md")) {
                    Ok(Some(text)) => {
                        a.role = instruction_body(&text).to_string();
                        a.files.push(format!("file:{w}/AGENTS.md"));
                    }
                    Ok(None) => rows.push(
                        Unsupported::new(
                            "AGENTS.md",
                            "is missing, and Escadre writes the role there",
                        )
                        .with_fix("create it with the agent's instructions"),
                    ),
                    Err(_) => {
                        rows.push(unreadable("AGENTS.md", EntryKind::File));
                        a.files.push(format!("file:{w}/AGENTS.md"));
                    }
                }
                let found = skills(fs, &format!("{w}/skills"), "skills");
                a.skills = found.skills;
                a.files.extend(found.ids);
                rows.extend(found.problems);
                a.workspace = Some(w);
            }
        }
        // An id that isn't a name may hold a `#`, which no key id can: it's blocked above, and
        // the error would quote it.
        match key_id(
            self.config,
            &Pointer(vec![k("agents"), k("entries"), k(id)]),
        ) {
            Ok(key) => a.files.push(key),
            Err(_) if !named => {}
            Err(error) => return Err(error),
        }
        let routes = self.routes(id, who, &mut rows);
        self.channels(who, routes, &mut a, &mut rows)?;
        a.unsupported = rows;
        Ok(a)
    }

    /// Escadre's bindings to `id`, newest first (M4 §5 prepends them), and a row for each other
    /// binding to it that Escadre can't import.
    fn routes(&self, id: &str, who: &str, rows: &mut Vec<Unsupported>) -> Vec<Route> {
        let mut routes: Vec<Route> = Vec::new();
        for (i, binding) in self.bindings.iter().enumerate().rev() {
            let Some(binding) = binding.as_object() else {
                continue;
            };
            if binding.get("agentId").and_then(Value::as_str) != Some(id) {
                continue;
            }
            let at = format!("bindings[{i}]");
            let matched = binding
                .get("match")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let kind = matched
                .get("channel")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let account = matched.get("accountId").and_then(Value::as_str);
            let extra: Vec<String> = binding
                .keys()
                .filter(|k| !matches!(k.as_str(), "agentId" | "comment" | "match"))
                .chain(
                    matched
                        .keys()
                        .filter(|k| !matches!(k.as_str(), "accountId" | "channel" | "peer")),
                )
                .cloned()
                .collect();
            if !extra.is_empty() {
                let message = match quotable(&extra) {
                    (shown, hidden) if shown.is_empty() => {
                        format!("matches on settings Escadre doesn't manage{hidden}")
                    }
                    (shown, hidden) => {
                        format!("matches on {shown}, which Escadre doesn't manage{hidden}")
                    }
                };
                rows.push(Unsupported::new(&at, message).with_fix(format!(
                    "leave {who} out of Escadre for now: removing the condition would route more messages to it"
                )));
                continue;
            }
            if kind != "slack" && kind != "telegram" {
                let what = match kind.as_str() {
                    "" => "an account of no type".to_string(),
                    _ if looks_secret(&kind) => format!("an account of another type {NOT_SHOWN}"),
                    _ => format!("a {kind} account"),
                };
                rows.push(Unsupported::new(
                    &at,
                    format!("routes {what}, and Escadre manages slack and telegram channels only"),
                ));
                continue;
            }
            let place = match matched.get("peer") {
                None => None,
                Some(peer) => {
                    let wanted = if kind == "slack" { "channel" } else { "group" };
                    let found = peer.get("kind").and_then(Value::as_str).unwrap_or_default();
                    if found != wanted {
                        let what = match found {
                            "" => "no kind".to_string(),
                            _ if looks_secret(found) => {
                                format!("a kind Escadre doesn't write {NOT_SHOWN}")
                            }
                            _ => format!("kind {found}"),
                        };
                        rows.push(
                            Unsupported::new(&at, format!("matches a peer of {what}, and Escadre writes channel places (Slack) and group places (Telegram) only"))
                                .with_fix(format!("leave {who} out of Escadre for now")),
                        );
                        continue;
                    }
                    // M4's place grammars, so a place id can't show a secret anywhere.
                    let id = peer.get("id").and_then(Value::as_str).unwrap_or_default();
                    let (valid, what) = match kind.as_str() {
                        "slack" => (is_slack_channel(id), "a Slack channel ID"),
                        _ => (is_telegram_chat(id), "a Telegram chat ID"),
                    };
                    if !valid {
                        rows.push(
                            Unsupported::new(&at, format!("matches a peer id that isn't {what}"))
                                .with_fix(format!("leave {who} out of Escadre for now")),
                        );
                        continue;
                    }
                    Some(id.to_string())
                }
            };
            let comment = binding
                .get("comment")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let Some(marker) = comment.strip_prefix("escadre:") else {
                let Some(c) = account else {
                    rows.push(
                        Unsupported::new(
                            &at,
                            format!("routes {kind} to {who} without an accountId, and Escadre's bindings name one"),
                        )
                        .with_fix(format!("leave {who} out of Escadre for now")),
                    );
                    continue;
                };
                let (shown, its) = match looks_secret(c) {
                    false => (c, c),
                    true => (NOT_SHOWN, "<its accountId>"),
                };
                let add = match &place {
                    Some(_) => format!("\"escadre:{its}:<peer id>\""),
                    None => format!("\"escadre:{its}\""),
                };
                rows.push(
                    Unsupported::new(
                        &at,
                        format!("routes {kind} account {shown} to {who} without Escadre's comment"),
                    )
                    .with_fix(format!("add \"comment\": {add} to {at}")),
                );
                continue;
            };
            // Every later row may name the account, which the comment holds: never one that
            // looks like a secret (DECISIONS 80).
            if looks_secret(comment) {
                rows.push(
                    Unsupported::new(&at, format!("has Escadre's comment {NOT_SHOWN}"))
                        .with_fix("rename the account and its bindings in openclaw.json"),
                );
                continue;
            }
            let channel = marker.split(':').next().unwrap_or_default().to_string();
            let expected = match &place {
                Some(place) => format!("{channel}:{place}"),
                None => channel.clone(),
            };
            if account != Some(channel.as_str()) || !is_marker(comment) || marker != expected {
                rows.push(
                    Unsupported::new(
                        &at,
                        format!("has Escadre's comment {comment} but doesn't route account {channel}"),
                    )
                    .with_fix(
                        "set its comment to escadre:<its accountId>; a binding without accountId can't be imported",
                    ),
                );
                continue;
            }
            let defined = self
                .doc
                .get("channels")
                .and_then(|c| c.get(&kind))
                .and_then(|c| c.get("accounts"))
                .and_then(|a| a.get(&channel))
                .is_some();
            if !defined {
                rows.push(Unsupported::new(
                    &at,
                    format!(
                        "routes account {channel}, which channels.{kind}.accounts doesn't define"
                    ),
                ));
                continue;
            }
            routes.push(Route {
                kind,
                account: channel,
                place,
                marker: comment.to_string(),
            });
        }
        routes
    }

    /// One channel per account `routes` reach, in the order they first appear, its tokens moved
    /// to `vars`, and its account and bindings in `files`.
    fn channels(
        &self,
        who: &str,
        routes: Vec<Route>,
        a: &mut ImportedAgent,
        rows: &mut Vec<Unsupported>,
    ) -> Result<()> {
        let mut accounts: Vec<(String, String)> = Vec::new();
        for route in &routes {
            let key = (route.kind.clone(), route.account.clone());
            if !accounts.contains(&key) {
                accounts.push(key);
            }
        }
        for (kind, c) in accounts {
            let account_label = format!("channels.{kind}.accounts.{c}");
            // Its name passed the comment's secret check in `routes`, so rows can show it.
            if !is_name(&c) {
                rows.push(
                    Unsupported::new(
                        &account_label,
                        "has a name Escadre can't use as a channel name",
                    )
                    .with_fix("rename the account and its bindings in openclaw.json"),
                );
                continue;
            }
            let mine: Vec<&Route> = routes
                .iter()
                .filter(|r| r.kind == kind && r.account == c)
                .collect();
            let whole = mine.iter().any(|r| r.place.is_none());
            let places: Vec<String> = mine.iter().filter_map(|r| r.place.clone()).collect();
            if whole && !places.is_empty() {
                rows.push(
                    Unsupported::new(
                        "bindings",
                        format!("route {kind} account {c} both as a whole and by place"),
                    )
                    .with_fix(
                        "remove the binding without match.peer (its places stay), then rerun escadre import",
                    ),
                );
                continue;
            }
            if kind == "slack" && places.len() > 1 {
                rows.push(
                    Unsupported::new(
                        "bindings",
                        format!(
                            "route slack account {c} to {} channels, and an Escadre Slack channel holds one",
                            places.len()
                        ),
                    )
                    .with_fix("keep one of those bindings, then rerun escadre import"),
                );
                continue;
            }
            let account = self.doc["channels"][&kind]["accounts"][&c]
                .as_object()
                .cloned()
                .unwrap_or_default();
            let keys: &[(&str, &str)] = match kind.as_str() {
                "slack" => &[
                    ("botToken", "SLACK_BOT_TOKEN"),
                    ("appToken", "SLACK_APP_TOKEN"),
                ],
                _ => &[("botToken", "TELEGRAM_BOT_TOKEN")],
            };
            let other: Vec<String> = account
                .keys()
                .filter(|key| !keys.iter().any(|(k, _)| k == key))
                .cloned()
                .collect();
            if !other.is_empty() {
                rows.push(
                    Unsupported::new(
                        &account_label,
                        beyond(&other),
                    )
                    .with_fix(format!(
                        "leave {who} out of Escadre for now: Escadre can't limit openclaw senders, and removing these could let more people in"
                    )),
                );
                continue;
            }
            if kind == "slack" && !account.contains_key("appToken") {
                rows.push(
                    Unsupported::new(
                        &account_label,
                        "has no appToken, and Escadre's Slack channels use Socket Mode",
                    )
                    .with_fix("add appToken, then rerun escadre import"),
                );
                continue;
            }
            // Each token under the first name §7.4 proposes; the core renames it if it's taken.
            let mut found: Vec<(String, String, String)> = Vec::new();
            let mut broken = false;
            for (key, suffix) in keys {
                let var = variable_candidates(
                    "",
                    &SecretSlot::Channel {
                        channel: c.clone(),
                        suffix: suffix.to_string(),
                    },
                )
                .into_iter()
                .next()
                .unwrap_or_default();
                match account.get(*key) {
                    Some(Value::String(v)) if v.trim_start().starts_with("${") => {
                        // A plain `${NAME}` is shown; anything else (a default after `:-`
                        // is often a token itself, R6) isn't.
                        let message = match (is_variable(v), reference_looks_secret(v)) {
                            (true, false) => {
                                format!("reads {key} from {v}, and Escadre writes the token itself")
                            }
                            (_, true) => format!(
                                "reads {key} from a variable, and Escadre writes the token itself {NOT_SHOWN}"
                            ),
                            (false, false) => format!(
                                "reads {key} from a variable, and Escadre writes the token itself"
                            ),
                        };
                        rows.push(
                            Unsupported::new(&account_label, message)
                                .with_fix("put the token in its place, then rerun escadre import"),
                        );
                        broken = true;
                    }
                    Some(Value::String(v)) => found.push((key.to_string(), var, v.clone())),
                    None => {
                        rows.push(
                            Unsupported::new(
                                &account_label,
                                format!("has no {key}, and Escadre writes the token itself"),
                            )
                            .with_fix(format!("add {key}, then rerun escadre import")),
                        );
                        broken = true;
                    }
                    Some(_) => {
                        rows.push(
                            Unsupported::new(
                                &account_label,
                                format!("keeps {key} in a file or a secret reference, and Escadre writes the token itself"),
                            )
                            .with_fix(format!("put the token itself in {key}, then rerun escadre import")),
                        );
                        broken = true;
                    }
                }
            }
            if broken {
                continue;
            }
            let vars: Vec<String> = found.iter().map(|(_, var, _)| var.clone()).collect();
            for (key, var, value) in found {
                a.vars.insert(var.clone(), Secret::new(value));
                a.secrets.push(ImportedSecret {
                    name: var,
                    from: format!("{} ({account_label}.{key})", self.shown),
                });
            }
            a.channels.push(match kind.as_str() {
                "slack" => ChannelSpec::Slack {
                    name: c.clone(),
                    token: vars[0].clone(),
                    app_token: vars[1].clone(),
                    channel: places.first().cloned(),
                    users: Vec::new(),
                    dm_only: false,
                },
                _ => ChannelSpec::Telegram {
                    name: c.clone(),
                    token: vars[0].clone(),
                    chats: places.clone(),
                    users: Vec::new(),
                    dm_only: false,
                },
            });
            a.files.push(key_id(
                self.config,
                &Pointer(vec![k("channels"), k(&kind), k("accounts"), k(&c)]),
            )?);
            for route in mine {
                a.files.push(key_id(
                    self.config,
                    &Pointer(vec![
                        k("bindings"),
                        Segment::Select {
                            member: "comment".into(),
                            value: route.marker.clone(),
                        },
                    ]),
                )?);
            }
        }
        Ok(())
    }
}
