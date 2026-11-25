//! The `hermes` provider: an agent is one named Hermes profile, `~/.hermes/profiles/<agent>`.
//! Escadre writes the profile's persona, its own blocks of `config.yaml` and `.env`, and the
//! agent's skills. It never runs `hermes` and never starts its gateway.
#![forbid(unsafe_code)]

mod check;
mod detect;
mod inspect;
mod list;
mod paths;
mod render;
mod rights;
pub mod settings;
pub mod yaml;

use escadre_provider::{
    AgentSpec, BlockSyntax, Capabilities, ChangeAction, ChannelKind, ChannelSupport,
    ChannelTypeSupport, DetectContext, Detection, Diagnostic, Error, HostInfo, ImportedAgent,
    ListContext, Provider, ProviderContext, Resource, Result, Starter, Support, read_block,
    remove_block, write_block,
};

use crate::paths::{HERMES_HOME, is_name, is_profile, tilde};
use crate::render::SETTINGS;
use crate::rights::tool_variables;

pub struct Hermes;

/// Markers of Escadre's blocks in `config.yaml` and `.env`: both comment with `#`.
pub(crate) const BLOCK: BlockSyntax = BlockSyntax { comment: "#" };

impl Provider for Hermes {
    fn name(&self) -> &str {
        "hermes"
    }

    fn env(&self) -> Vec<String> {
        vec![HERMES_HOME.into()]
    }

    fn detect(&self, ctx: &DetectContext) -> Detection {
        detect::detect(ctx)
    }

    /// The named profiles under `R/profiles/` (M7 spec §7.3).
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        list::list(ctx)
    }

    /// M7 §4: the instruction rule for `SOUL.md`, the model rule for the settings block's
    /// content, the text itself for skill files (and any id that could be one) and `.env`
    /// blocks. Import only: `plan` and `drift` compare bytes.
    fn normalize(&self, id: &str, text: &str) -> Result<String> {
        Ok(if id.ends_with("/config.yaml#escadre:settings") {
            settings::normalize(text)
        } else if !id.contains('#') && !id.contains("/escadre-skills/") && id.ends_with("/SOUL.md")
        {
            escadre_provider::kit::import::instruction_normal_form(text)
        } else {
            text.to_string()
        })
    }

    /// No workspace and no rights: allowing writes nothing on hermes, and denying is
    /// experimental (M5 §5; M7 spec §6.2).
    fn starter(&self) -> Option<Starter> {
        Some(Starter::default())
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        check::check(agent)
    }

    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        render::render(agent, host)
    }

    /// M5 spec §8.3's rows, then two tool variables with one value (DECISIONS 55). Reads
    /// through `ctx.fs` only and writes nothing.
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        inspect::inspect(agent, ctx)
    }

    fn owns(&self, id: &str) -> bool {
        target(id).is_ok()
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        match target(id)? {
            Target::Block { path, name } => {
                let text = ctx.fs.read(path)?;
                refuse_duplicates(text.as_deref(), path, name, ctx)?;
                read_block(text.as_deref(), name, &BLOCK)
            }
            Target::File { path, .. } => ctx.fs.read(path),
        }
    }

    /// Every file of the profile is private: Hermes keeps credentials and memories next to them.
    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        match target(&resource.id)? {
            Target::Block { path, name } => {
                let text = ctx.fs.read(path)?;
                refuse_duplicates(text.as_deref(), path, name, ctx)?;
                let next = write_block(text.as_deref(), name, &resource.content, &BLOCK)?;
                ctx.fs.write_private(path, &next)
            }
            Target::File { path, .. } => ctx.fs.write_private(path, &resource.content),
        }
    }

    /// Takes a block out and writes the rest, or removes the file when nothing else is left.
    /// Nothing is written when the file or the block is already gone. The profile stays.
    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        let (path, name) = match target(id)? {
            Target::Block { path, name } => (path, name),
            Target::File { path, prune_up_to } => return ctx.fs.remove(path, prune_up_to),
        };
        let Some(text) = ctx.fs.read(path)? else {
            return Ok(());
        };
        refuse_duplicates(Some(&text), path, name, ctx)?;
        match remove_block(Some(&text), name, &BLOCK)? {
            None => ctx.fs.remove(path, None),
            Some(rest) if rest != text => ctx.fs.write_private(path, &rest),
            Some(_) => Ok(()),
        }
    }

    fn capabilities(&self) -> Capabilities {
        let kind = |kind| ChannelTypeSupport {
            kind,
            listen: Support::Experimental {
                feature: "channels through one gateway per profile".into(),
            },
            places: Support::No,
            users: Support::Required,
            dm_only: Support::No,
        };
        Capabilities {
            channels: Some(ChannelSupport {
                types: vec![kind(ChannelKind::Slack), kind(ChannelKind::Telegram)],
            }),
            ..Capabilities::default()
        }
    }

    /// The channels' tokens in `listens` order, then the variables of each kept tool's `env` and
    /// `headers` values, in agent order, each name once.
    fn materializes(&self, agent: &AgentSpec) -> Vec<String> {
        materialized(agent)
    }

    fn env_presence(&self) -> Vec<String> {
        inspect::PRESENCE.map(String::from).to_vec()
    }

    fn gateway_name(&self, agent: &str) -> Result<Option<String>> {
        Ok(Some(format!(
            "{agent}'s hermes gateway (hermes -p {agent} gateway)"
        )))
    }

    fn gateway_hint(&self, agent: &str, action: ChangeAction) -> Result<Option<String>> {
        Ok(Some(match action {
            ChangeAction::Create => format!("start its gateway with hermes -p {agent} gateway"),
            ChangeAction::Update => {
                format!("restart its gateway to load the changes: hermes -p {agent} gateway")
            }
            ChangeAction::Destroy => {
                format!("stop the gateway you started with hermes -p {agent} gateway")
            }
        }))
    }

    fn unmanaged_fix(&self, agent: &AgentSpec, _resource: &Resource) -> Result<Option<String>> {
        Ok(Some(format!(
            "remove it, or rename {} so Escadre gets a profile of its own",
            agent.name
        )))
    }
}

/// What [`Hermes::materializes`] returns.
fn materialized(agent: &AgentSpec) -> Vec<String> {
    let mut names: Vec<String> = Vec::new();
    let channels = agent.channels.iter().flat_map(|c| c.secret_vars());
    for name in channels.chain(tool_variables(agent)) {
        if !names.iter().any(|n| n == name) {
            names.push(name.to_string());
        }
    }
    names
}

/// Refuses to read or edit a file that opens block `name` more than once
/// (`hermes/duplicate-block`), even in a run that doesn't inspect the agent (`drift`, a destroy, a
/// switch to another provider): Escadre edits the first copy, and Hermes would read the lines of
/// the last.
fn refuse_duplicates(
    text: Option<&str>,
    path: &str,
    name: &str,
    ctx: &ProviderContext,
) -> Result<()> {
    let copies = text.map_or(0, |text| {
        inspect::opened_blocks(text)
            .filter(|block| *block == name)
            .count()
    });
    if copies > 1 {
        return Err(Error::from(inspect::duplicate_block(
            &tilde(path, &ctx.home),
            name,
        )));
    }
    Ok(())
}

/// What a resource id names.
enum Target<'a> {
    /// Escadre's block `name` of the profile's `config.yaml` or `.env`, at `path`.
    Block { path: &'a str, name: &'a str },
    /// `SOUL.md` or a skill file. Removing a skill file prunes the parents left empty, up to
    /// `prune_up_to`.
    File {
        path: &'a str,
        prune_up_to: Option<&'a str>,
    },
}

/// Accepts only the ids `render` produces for an agent `check` accepts, in a profile `P` that
/// `paths::is_profile` accepts: `file:P/SOUL.md`, `file:P/config.yaml#escadre:settings`,
/// `file:P/.env#escadre:channels.<c>` with `<c>` a channel name, and
/// `file:P/escadre-skills/<skill>/<path>`, whose `<skill>/<path>` has no empty, `.` or `..`
/// segment and no `#`. Each shape is read from its end, so a `#` in Hermes's root never makes a
/// file read as a block (DECISIONS 50).
fn target(id: &str) -> Result<Target<'_>> {
    let refuse = || Error::Message(format!("hermes doesn't manage {id}"));
    let path = id.strip_prefix("file:").ok_or_else(refuse)?;
    let in_profile = |file: &str, suffix: &str| file.strip_suffix(suffix).is_some_and(is_profile);
    // Neither block name holds a `#`, so a block's fragment starts at the last `#escadre:`.
    if let Some((file, name)) = path.rsplit_once("#escadre:") {
        let block = match name.strip_prefix("channels.") {
            Some(channel) => is_name(channel) && in_profile(file, "/.env"),
            None => name == SETTINGS && in_profile(file, "/config.yaml"),
        };
        if block {
            return Ok(Target::Block { path: file, name });
        }
    }
    if in_profile(path, "/SOUL.md") {
        return Ok(Target::File {
            path,
            prune_up_to: None,
        });
    }
    const SKILLS: &str = "/escadre-skills/";
    let skill_file = path
        .match_indices(SKILLS)
        .any(|(i, _)| is_profile(&path[..i]) && is_skill_file(&path[i + SKILLS.len()..]));
    // Pruning stops at what precedes the last `/escadre-skills/`: the profile, or a directory in
    // it, never above it. `SOUL.md` prunes nothing.
    if skill_file && let Some(last) = path.rfind(SKILLS) {
        return Ok(Target::File {
            path,
            prune_up_to: Some(&path[..last]),
        });
    }
    Err(refuse())
}

/// `<skill>/<path>` as `render` writes it: two segments or more, none empty, `.` or `..`, and no
/// `#` (`hermes/skill-hash`).
fn is_skill_file(rest: &str) -> bool {
    rest.contains('/')
        && rest
            .split('/')
            .all(|s| !matches!(s, "" | "." | "..") && !s.contains('#'))
}
