//! The `openclaw` provider: an agent is one entry under `agents.entries` in OpenClaw's
//! `openclaw.json`, plus a workspace directory with its instructions and skills. Each channel it
//! listens to is an account under `channels.<type>.accounts` and the bindings that route that
//! account to the agent. Escadre owns those keys, writes the file like any other, and never talks
//! to a running gateway.
#![forbid(unsafe_code)]

mod check;
mod detect;
mod inspect;
mod list;
mod paths;
mod render;

use escadre_provider::kit::json_keys::{
    Pointer, Segment, Syntax, key_id, read_key, remove_key, split_key_id, write_key,
};
use escadre_provider::{
    AgentSpec, Capabilities, ChangeAction, ChannelKind, ChannelSupport, ChannelTypeSupport,
    DetectContext, Detection, Diagnostic, Error, HostInfo, ImportedAgent, ListContext, Provider,
    ProviderContext, Resource, Result, Starter, Support,
};

use crate::paths::{CONFIG_PATH, PROFILE, STATE_DIR, tilde};

pub struct OpenClaw;

impl Provider for OpenClaw {
    fn name(&self) -> &str {
        "openclaw"
    }

    fn env(&self) -> Vec<String> {
        vec![CONFIG_PATH.into(), STATE_DIR.into(), PROFILE.into()]
    }

    fn detect(&self, ctx: &DetectContext) -> Detection {
        detect::detect(ctx)
    }

    /// The entries of `agents.entries` and the channels Escadre's bindings route to them, their
    /// tokens moved to variables (M7 spec §7.3). Read only.
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        list::list(ctx)
    }

    /// M7 §4: the instruction rule for `AGENTS.md`, the text itself for everything else: its keys
    /// already read as M4's canonical text. Import only: `plan` and `drift` compare bytes.
    fn normalize(&self, id: &str, text: &str) -> Result<String> {
        Ok(
            if id.starts_with("file:") && !id.contains('#') && id.ends_with("/AGENTS.md") {
                escadre_provider::kit::import::instruction_normal_form(text)
            } else {
                text.to_string()
            },
        )
    }

    /// No rights: openclaw rejects every right (M4 §7.4, DECISIONS 21; M7 spec §6.2).
    fn starter(&self) -> Option<Starter> {
        Some(Starter {
            workspace: true,
            ..Starter::default()
        })
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        check::check(agent)
    }

    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        render::render(agent, host)
    }

    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        inspect::inspect(agent, ctx)
    }

    fn owns(&self, id: &str) -> bool {
        target(id).is_ok()
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        match target(id)? {
            Target::Key { config, at } => {
                read_key(ctx.fs.read(config)?.as_deref(), &at, Syntax::Json5)
                    .map_err(|e| in_config(e, config, ctx))
            }
            Target::File { path, .. } => ctx.fs.read(path),
        }
    }

    /// A key is a read-modify-write of the whole file, written (mode 600) only when it changed.
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        match target(&resource.id)? {
            Target::Key { config, at } => {
                let text = ctx.fs.read(config)?;
                let next = write_key(text.as_deref(), &at, &resource.content, Syntax::Json5)
                    .map_err(|e| in_config(e, config, ctx))?;
                if text.as_deref() == Some(next.as_str()) {
                    return Ok(());
                }
                ctx.fs.write_private(config, &next)
            }
            Target::File { path, .. } => ctx.fs.write(path, &resource.content),
        }
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        match target(id)? {
            Target::Key { config, at } => {
                let Some(text) = ctx.fs.read(config)? else {
                    return Ok(());
                };
                match remove_key(Some(&text), &at, Syntax::Json5)
                    .map_err(|e| in_config(e, config, ctx))?
                {
                    None => ctx.fs.remove(config, None),
                    Some(rest) if rest != text => ctx.fs.write_private(config, &rest),
                    Some(_) => Ok(()),
                }
            }
            Target::File { path, prune_up_to } => ctx.fs.remove(path, prune_up_to),
        }
    }

    fn capabilities(&self) -> Capabilities {
        let kind = |kind: ChannelKind, places: &str| ChannelTypeSupport {
            kind,
            listen: Support::Yes,
            places: Support::Experimental {
                feature: places.into(),
            },
            users: Support::No,
            dm_only: Support::No,
        };
        Capabilities {
            channels: Some(ChannelSupport {
                types: vec![
                    kind(ChannelKind::Slack, "Slack channel limits"),
                    kind(ChannelKind::Telegram, "Telegram chat limits"),
                ],
            }),
            ..Capabilities::default()
        }
    }

    /// Every channel's tokens, in `listens` order: the accounts hold them.
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for var in agent.channels.iter().flat_map(|c| c.secret_vars()) {
            if !names.iter().any(|n| n == var) {
                names.push(var.to_string());
            }
        }
        names
    }

    fn gateway_name(&self, _agent: &str) -> Result<Option<String>> {
        Ok(Some("the OpenClaw gateway".into()))
    }

    fn gateway_hint(&self, _agent: &str, _action: ChangeAction) -> Result<Option<String>> {
        Ok(Some(
            "restart the OpenClaw gateway so it loads the changes".into(),
        ))
    }

    /// For keys only; the file comes from the label (`C~ (…)`), which shows it as you know it.
    fn unmanaged_fix(&self, _agent: &AgentSpec, resource: &Resource) -> Result<Option<String>> {
        let Ok(Target::Key { config, .. }) = target(&resource.id) else {
            return Ok(None);
        };
        let shown = resource
            .label
            .strip_suffix(')')
            .and_then(|l| l.rsplit_once(" ("))
            .map_or(config, |(file, _)| file);
        Ok(Some(format!(
            "remove it from {shown}, or rename the agent or channel in escadre.yaml"
        )))
    }
}

/// What a resource id names.
enum Target<'a> {
    /// A key Escadre owns in the OpenClaw config at `config`.
    Key { config: &'a str, at: Pointer },
    /// A workspace file. Removing it prunes the parents left empty, up to `prune_up_to`.
    File {
        path: &'a str,
        prune_up_to: Option<&'a str>,
    },
}

/// Accepts only the ids `render` produces: `file:<W>/AGENTS.md`, `file:<W>/skills/<skill>/<path>`,
/// and in an absolute config `C`: `file:C#/agents/entries/<a>`,
/// `file:C#/channels/<slack|telegram>/accounts/<c>` and
/// `file:C#/bindings/[comment=escadre:<c>]` or `[comment=escadre:<c>:<place>]`, written exactly as
/// `key_id` writes them. Only key ids hold a `#`. `W` is absolute with no empty, `.` or `..`
/// segment.
fn target(id: &str) -> Result<Target<'_>> {
    let refuse = || Error::Message(format!("openclaw doesn't manage {id}"));
    let path = id.strip_prefix("file:").ok_or_else(refuse)?;
    if !path.contains('#') {
        return file_target(path).ok_or_else(refuse);
    }
    let (config, at) = split_key_id(id)?.ok_or_else(refuse)?;
    if config.starts_with('/') && is_escadre_key(&at) && key_id(config, &at)? == id {
        Ok(Target::Key { config, at })
    } else {
        Err(refuse())
    }
}

/// Removing `AGENTS.md` prunes nothing, so a workspace under a `skills` directory is never
/// removed. A skill file prunes up to what precedes the last `/skills/`: the workspace, or a
/// directory inside it.
fn file_target(path: &str) -> Option<Target<'_>> {
    let normal = path.strip_prefix('/').is_some_and(|rest| {
        !rest
            .split('/')
            .any(|segment| matches!(segment, "" | "." | ".."))
    });
    if !normal {
        return None;
    }
    if path
        .strip_suffix("/AGENTS.md")
        .is_some_and(|w| !w.is_empty())
    {
        return Some(Target::File {
            path,
            prune_up_to: None,
        });
    }
    const SKILLS: &str = "/skills/";
    let skill_file = path
        .match_indices(SKILLS)
        .any(|(i, _)| i > 0 && path[i + SKILLS.len()..].contains('/'));
    if !skill_file {
        return None;
    }
    let last = path.rfind(SKILLS)?;
    Some(Target::File {
        path,
        prune_up_to: Some(&path[..last]),
    })
}

/// The pointers `render` writes: an agent's entry, a channel's account, and its bindings.
fn is_escadre_key(at: &Pointer) -> bool {
    let is = |segment: &Segment, want: &str| matches!(segment, Segment::Key(k) if k == want);
    let named = |segment: &Segment| matches!(segment, Segment::Key(k) if !k.is_empty());
    match &at.0[..] {
        [agents, entries, agent] => is(agents, "agents") && is(entries, "entries") && named(agent),
        [channels, kind, accounts, channel] => {
            is(channels, "channels")
                && [ChannelKind::Slack, ChannelKind::Telegram]
                    .iter()
                    .any(|k| is(kind, k.as_str()))
                && is(accounts, "accounts")
                && named(channel)
        }
        [bindings, Segment::Select { member, value }] => {
            is(bindings, "bindings") && member == "comment" && is_marker(value)
        }
        _ => false,
    }
}

/// `escadre:<c>` or `escadre:<c>:<place>`: channel names and places hold no `:`.
fn is_marker(value: &str) -> bool {
    value.strip_prefix("escadre:").is_some_and(|rest| {
        let parts: Vec<&str> = rest.split(':').collect();
        parts.len() <= 2 && parts.iter().all(|part| !part.is_empty())
    })
}

/// A `json_keys` error about `config`: a parse error reads `can't read <C~>: line L, column C`
/// (or `should hold a JSON object`), any other names the file after its own message. Neither
/// quotes the file.
fn in_config(error: Error, config: &str, ctx: &ProviderContext) -> Error {
    let shown = tilde(config, &ctx.home);
    match error {
        Error::Message(m) if m.starts_with("line ") || m == "should hold a JSON object" => {
            Error::Message(format!("can't read {shown}: {m}"))
        }
        Error::Message(m) => Error::Message(format!("{m} in {shown}")),
        other => other,
    }
}
