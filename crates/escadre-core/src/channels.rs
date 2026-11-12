//! Channel checks that need neither state nor values (M4 spec §1, §3): the channel's own keys,
//! what agents listen to, and what the agent's provider says it can enforce.

use std::collections::HashSet;

use escadre_provider::{Capabilities, ChannelKind, ChannelSpec, Diagnostic, PathSegment, Support};

use crate::grammar::{is_variable_name, malformed_variable};
use crate::load::{RawChannel, RawId};

fn at(channel: &str, rest: &[PathSegment]) -> Vec<PathSegment> {
    let mut path = vec!["channels".into(), channel.into()];
    path.extend_from_slice(rest);
    path
}

/// The variable a secret key holds, or why it can't be used. Messages quote at most the
/// `${...}` part, never the text around it.
fn secret_variable(
    channel: &str,
    key: &str,
    value: &str,
    kind: ChannelKind,
) -> Result<String, Box<Diagnostic>> {
    let example = match (kind, key) {
        (ChannelKind::Slack, "app_token") => "SLACK_APP_TOKEN",
        (ChannelKind::Slack, _) => "SLACK_BOT_TOKEN",
        (ChannelKind::Telegram, _) => "TELEGRAM_BOT_TOKEN",
    };
    let path = at(channel, &[key.into()]);
    if !value.contains("${") {
        return Err(Box::new(
            Diagnostic::error(
                "channel/literal-secret",
                format!(
                    "channels.{channel}.{key} should be a variable, so the token stays out of your repo"
                ),
            )
            .with_fix(format!(
                "use {key}: ${{{example}}} and set its value in your environment or .env"
            ))
            .with_path(path),
        ));
    }
    if malformed_variable(value).is_some() {
        return Err(Box::new(
            Diagnostic::error(
                "channel/bad-variable",
                format!("malformed variable in channels.{channel}.{key}"),
            )
            .with_fix("use ${NAME} with uppercase letters, digits and underscores")
            .with_path(path),
        ));
    }
    if let Some(name) = value
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
        .filter(|name| is_variable_name(name))
    {
        return Ok(name.to_string());
    }
    // Text around the variable, or a `${` that never closes: name the first whole variable, or
    // the example when there's none.
    let shown = first_variable(value).unwrap_or(example);
    Err(Box::new(
        Diagnostic::error(
            "channel/bad-variable",
            format!("channels.{channel}.{key} should hold ${{{shown}}} and nothing else"),
        )
        .with_fix("remove the text around it, and keep the token in your environment or .env")
        .with_path(path),
    ))
}

/// The name of the first `${NAME}` in `value`.
fn first_variable(value: &str) -> Option<&str> {
    let start = value.find("${")? + 2;
    let end = value[start..].find('}')? + start;
    Some(&value[start..end])
}

/// `/^[CG][A-Z0-9]{6,}$/`, `/^[UW][A-Z0-9]{6,}$/` for Slack.
fn slack_id(id: &str, first: &[u8]) -> bool {
    let bytes = id.as_bytes();
    bytes.len() >= 7
        && first.contains(&bytes[0])
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
}

/// `/^-?[1-9][0-9]{0,18}$/` (chats), without the `-` for users.
fn telegram_id(id: &str, negative: bool) -> bool {
    let digits = match id.strip_prefix('-') {
        Some(rest) if negative => rest,
        _ => id,
    };
    let bytes = digits.as_bytes();
    (1..=19).contains(&bytes.len())
        && (b'1'..=b'9').contains(&bytes[0])
        && bytes.iter().all(u8::is_ascii_digit)
}

/// Checks one channel's own keys. `None` when it has an error; its diagnostics carry no agent.
pub(crate) fn check_channel(
    name: &str,
    raw: &RawChannel,
    out: &mut Vec<Diagnostic>,
) -> Option<ChannelSpec> {
    if !crate::grammar::is_name(name) {
        out.push(
            Diagnostic::error(
                "name/channel",
                format!("channel name \"{name}\" should use lowercase letters, digits and dashes"),
            )
            .with_path(at(name, &[])),
        );
        return None;
    }
    let kind = match raw.kind.as_str() {
        "slack" => ChannelKind::Slack,
        _ => ChannelKind::Telegram,
    };
    let before = out.len();
    let secret = |key: &str, value: &str, out: &mut Vec<Diagnostic>| {
        secret_variable(name, key, value, kind)
            .map_err(|d| out.push(*d))
            .ok()
    };
    let token = secret("token", &raw.token, out);
    let app_token = match &raw.app_token {
        Some(value) => secret("app_token", value, out),
        None => None,
    };

    let bad_id = |path: Vec<PathSegment>, message: String, fix: &str| {
        Diagnostic::error("channel/bad-id", message)
            .with_fix(fix)
            .with_path(path)
    };
    if let Some(channel) = &raw.channel
        && !slack_id(channel, b"CG")
    {
        out.push(bad_id(
            at(name, &["channel".into()]),
            format!("\"{channel}\" isn't a Slack channel ID"),
            "copy the ID from the channel's details in Slack, e.g. C0123456789",
        ));
    }
    let list = |key: &str, ids: &Option<Vec<RawId>>, out: &mut Vec<Diagnostic>| {
        let Some(ids) = ids else { return Vec::new() };
        if ids.is_empty() {
            out.push(
                Diagnostic::error(
                    "channel/empty-list",
                    format!("channels.{name}.{key} is empty"),
                )
                .with_fix(format!("list at least one, or remove {key}"))
                .with_path(at(name, &[key.into()])),
            );
            return Vec::new();
        }
        let mut seen: Vec<String> = Vec::new();
        for (i, id) in ids.iter().enumerate() {
            let text = id.text();
            let path = at(name, &[key.into(), i.into()]);
            let valid = match (kind, key) {
                (ChannelKind::Slack, _) => slack_id(&text, b"UW"),
                (ChannelKind::Telegram, "chats") => telegram_id(&text, true),
                (ChannelKind::Telegram, _) => telegram_id(&text, false),
            };
            if !valid {
                out.push(match (kind, key) {
                    (ChannelKind::Slack, _) => bad_id(
                        path,
                        format!("\"{text}\" isn't a Slack user ID"),
                        "copy the member ID from the person's Slack profile, e.g. U024BE7LH",
                    ),
                    (ChannelKind::Telegram, "chats") => bad_id(
                        path,
                        format!("\"{text}\" isn't a Telegram chat ID"),
                        "use the numeric ID, e.g. -1001234567890",
                    ),
                    (ChannelKind::Telegram, _) => bad_id(
                        path,
                        format!("\"{text}\" isn't a Telegram user ID"),
                        "use the numeric ID, e.g. 123456789",
                    ),
                });
                continue;
            }
            if seen.contains(&text) {
                out.push(
                    Diagnostic::error(
                        "channel/duplicate-id",
                        format!("{text} appears twice in channels.{name}.{key}"),
                    )
                    .with_path(path),
                );
                continue;
            }
            seen.push(text);
        }
        seen
    };
    let chats = list("chats", &raw.chats, out);
    let users = list("users", &raw.users, out);
    let dm_only = raw.dm_only.unwrap_or(false);
    let place = match kind {
        ChannelKind::Slack => raw.channel.is_some().then_some("channel"),
        ChannelKind::Telegram => raw.chats.is_some().then_some("chats"),
    };
    if let (true, Some(place)) = (dm_only, place) {
        out.push(
            Diagnostic::error(
                "channel/dm-only-place",
                format!("channels.{name} can't be dm_only and limited to a channel"),
            )
            .with_fix(format!("remove dm_only or {place}"))
            .with_path(at(name, &["dm_only".into()])),
        );
    }
    if out.len() > before {
        return None;
    }
    let token = token?;
    Some(match kind {
        ChannelKind::Slack => ChannelSpec::Slack {
            name: name.to_string(),
            token,
            app_token: app_token?,
            channel: raw.channel.clone(),
            users,
            dm_only,
        },
        ChannelKind::Telegram => ChannelSpec::Telegram {
            name: name.to_string(),
            token,
            chats,
            users,
            dm_only,
        },
    })
}

/// The key a channel's secret variable sits under, for paths.
pub(crate) fn secret_key(channel: &ChannelSpec, variable: &str) -> &'static str {
    match channel {
        ChannelSpec::Slack { app_token, .. } if app_token == variable => "app_token",
        _ => "token",
    }
}

/// `channel/shared-token` for every channel using a variable an earlier one uses, at the key
/// that reuses it. Also checks if a Slack channel uses the same variable for token and app_token.
/// No agent: the message names both channels (or the same channel twice).
pub(crate) fn shared_variables(channels: &[&ChannelSpec]) -> Vec<Diagnostic> {
    let mut found = Vec::new();
    let mut seen_paths: HashSet<(String, String)> = HashSet::new();

    // First check if any Slack channel uses the same variable for token and app_token
    for channel in channels {
        if let ChannelSpec::Slack {
            name,
            token,
            app_token,
            ..
        } = channel
            && token == app_token
        {
            let path_key = (name.clone(), "app_token".to_string());
            if seen_paths.insert(path_key) {
                found.push(
                    Diagnostic::error(
                        "channel/shared-token",
                        format!("channels {name} and {name} both use ${{{token}}}"),
                    )
                    .with_fix("give each channel its own bot")
                    .with_path(at(name, &["app_token".into()])),
                );
            }
        }
    }

    // Then check for variables shared between channels
    for (i, later) in channels.iter().enumerate() {
        for variable in later.secret_vars() {
            if let Some(earlier) = channels[..i]
                .iter()
                .find(|c| c.secret_vars().contains(&variable))
            {
                let key = secret_key(later, variable);
                let path_key = (later.name().to_string(), key.to_string());
                if seen_paths.insert(path_key) {
                    found.push(
                        Diagnostic::error(
                            "channel/shared-token",
                            format!(
                                "channels {} and {} both use ${{{variable}}}",
                                earlier.name(),
                                later.name()
                            ),
                        )
                        .with_fix("give each channel its own bot")
                        .with_path(at(later.name(), &[key.into()])),
                    );
                }
            }
        }
    }
    found
}

/// What `provider` (named `p`) can't do with the channels `agent` listens to, from its declared
/// capabilities: `<p>/no-channels`, `<p>/channel-*` errors and `<p>/experimental` warnings.
/// `with_channels` lists the built-in providers that declare channels, for the fix.
pub(crate) fn capability_diagnostics(
    p: &str,
    capabilities: &Capabilities,
    agent: &str,
    listens: &[(usize, &ChannelSpec)],
    with_channels: &[String],
) -> Vec<Diagnostic> {
    let listen_path = |i: Option<usize>| {
        let mut path: Vec<PathSegment> = vec!["agents".into(), agent.into(), "listens".into()];
        path.extend(i.map(PathSegment::from));
        path
    };
    let Some(support) = &capabilities.channels else {
        if listens.is_empty() {
            return Vec::new();
        }
        let fix = match with_channels {
            [] => "remove listens".to_string(),
            names => format!(
                "remove listens, or move {agent} to a provider with channels: {}",
                names.join(", ")
            ),
        };
        return vec![
            Diagnostic::error(
                format!("{p}/no-channels"),
                format!("{p} agents can't listen to channels"),
            )
            .with_fix(fix)
            .with_agent(agent)
            .with_path(listen_path(None)),
        ];
    };
    let mut found = Vec::new();
    let experimental = |feature: &str, fix: String, path: Vec<PathSegment>| {
        Diagnostic::warning(
            format!("{p}/experimental"),
            format!("{p} support for {feature} is experimental"),
        )
        .with_fix(fix)
        .with_agent(agent)
        .with_path(path)
    };
    for (i, channel) in listens {
        let c = channel.name();
        let kind = channel.kind();
        // Listening is `Yes` or `Experimental`; any other level can't listen, failing closed.
        let Some(types) = support
            .get(kind)
            .filter(|t| matches!(t.listen, Support::Yes | Support::Experimental { .. }))
        else {
            found.push(
                Diagnostic::error(
                    format!("{p}/channel-type"),
                    format!("{p} can't listen to {} channels", kind.as_str()),
                )
                .with_fix(format!(
                    "remove {c} from listens, or move {agent} to a provider that can"
                ))
                .with_agent(agent)
                .with_path(listen_path(Some(*i))),
            );
            continue;
        };
        if let Support::Experimental { feature } = &types.listen {
            found.push(experimental(
                feature,
                format!("test it after apply, or remove {c} from listens"),
                listen_path(Some(*i)),
            ));
        }
        let place_key = match kind {
            ChannelKind::Slack => "channel",
            ChannelKind::Telegram => "chats",
        };
        let keys = [
            (place_key, !channel.places().is_empty(), &types.places),
            ("users", !channel.users().is_empty(), &types.users),
            ("dm_only", channel.dm_only(), &types.dm_only),
        ];
        for (key, set, level) in keys {
            let path = at(c, &[key.into()]);
            let move_fix =
                format!("remove {key} from channels.{c}, or move {agent} to a provider that can");
            match (set, level) {
                (true, Support::No) => {
                    let (code, message) = match (key, kind) {
                        ("users", _) => (
                            "channel-users",
                            format!("{p} can't limit who talks to a channel"),
                        ),
                        ("dm_only", _) => (
                            "channel-dm-only",
                            format!("{p} can't limit a channel to direct messages"),
                        ),
                        (_, ChannelKind::Slack) => (
                            "channel-place",
                            format!("{p} can't keep a Slack bot to one channel"),
                        ),
                        (_, ChannelKind::Telegram) => (
                            "channel-place",
                            format!("{p} can't limit a Telegram bot to some chats"),
                        ),
                    };
                    found.push(
                        Diagnostic::error(format!("{p}/{code}"), message)
                            .with_fix(move_fix)
                            .with_agent(agent)
                            .with_path(path),
                    );
                }
                (true, Support::Experimental { feature }) => found.push(experimental(
                    feature,
                    format!("test it after apply, or remove {key} from channels.{c}"),
                    path,
                )),
                (false, Support::Required) if key == "users" => {
                    let example = match kind {
                        ChannelKind::Slack => "U024BE7LH",
                        ChannelKind::Telegram => "123456789",
                    };
                    found.push(
                        Diagnostic::error(
                            format!("{p}/channel-needs-users"),
                            format!("{p} answers nobody on {c} unless you list users"),
                        )
                        .with_fix(format!(
                            "add users to channels.{c}, e.g. users: [{example}]"
                        ))
                        .with_agent(agent)
                        .with_path(at(c, &[])),
                    );
                }
                _ => {}
            }
        }
    }
    found
}
