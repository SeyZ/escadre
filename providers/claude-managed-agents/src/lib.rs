//! The `claude-managed-agents` provider: an agent is one Claude Managed Agents agent in your
//! Anthropic account, created and updated through the API. Escadre finds its agents by a metadata
//! tag on every read, never runs one and never starts a session.
#![forbid(unsafe_code)]

mod account;
mod check;
mod document;
mod list;
mod projection;
mod rights;
pub mod skills;
#[cfg(feature = "testing")]
pub mod testing;
mod write;

use std::sync::{Mutex, MutexGuard};

use escadre_provider::http::Method;
use escadre_provider::kit::json_keys::canonical;
use escadre_provider::{
    AgentSpec, ChangeAction, DetectContext, Detection, Diagnostic, Error, HostInfo, ImportedAgent,
    ListContext, Provider, ProviderContext, Resource, Result,
};

use crate::account::Listing;
pub use document::{agent_of, id_of};

/// The provider's name, which starts each of its codes.
const P: &str = "claude-managed-agents";

/// The provider. Built-in only: `crates/escadre` registers its API service. It lists each
/// account once per command (keyed by its key variable and base URL) and keeps the listing up
/// to date with its own writes, so a command sends each `GET` once.
#[derive(Default)]
pub struct ClaudeManagedAgents {
    state: Mutex<State>,
}

/// An account: its key variable and base URL.
type Key = (String, String);

#[derive(Default)]
struct State {
    /// Each account listed so far, in the order it was listed; a failed listing fails the same
    /// way for the rest of the command.
    listed: Vec<(Key, std::result::Result<Listing, Error>)>,
    /// Warnings of the writes and removes since the last `take_warnings`.
    warnings: Vec<Diagnostic>,
}

impl ClaudeManagedAgents {
    fn lock(&self) -> MutexGuard<'_, State> {
        // Nothing panics while holding the lock.
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Runs `f` on `ctx`'s account listing, listing it first if this command hasn't yet. Two
    /// listings that share an agent id are one workspace: `same-workspace`.
    fn with_listing<T>(
        &self,
        ctx: &ProviderContext,
        f: impl FnOnce(&mut Listing, &mut Vec<Diagnostic>) -> Result<T>,
    ) -> Result<T> {
        let account = ctx
            .account
            .as_ref()
            .ok_or_else(|| Error::Message(format!("{P} reaches agents only in an account")))?;
        let key: Key = (account.key_var.clone(), account.base_url.clone());
        let mut state = self.lock();
        let at = match state.listed.iter().position(|(k, _)| *k == key) {
            Some(at) => at,
            None => {
                let listed = account::list(ctx).and_then(|listing| {
                    for ((var, _), other) in &state.listed {
                        let Ok(other) = other else { continue };
                        let shared = listing
                            .agents
                            .iter()
                            .find(|a| other.agents.iter().any(|o| o["id"] == a["id"]));
                        if let Some(agent) = shared {
                            return Err(Diagnostic::error(
                                format!("{P}/same-workspace"),
                                format!(
                                    "{var} and {} reach the same workspace ({} is in both)",
                                    key.0,
                                    agent["id"].as_str().unwrap_or_default()
                                ),
                            )
                            .with_fix("use one variable for that workspace in escadre.yaml")
                            .into());
                        }
                    }
                    Ok(listing)
                });
                state.listed.push((key, listed));
                state.listed.len() - 1
            }
        };
        let State { listed, warnings } = &mut *state;
        // `at` was found or pushed just above, under the same lock.
        match &mut listed[at].1 {
            Ok(listing) => f(listing, warnings),
            Err(error) => Err(error.clone()),
        }
    }
}

impl Provider for ClaudeManagedAgents {
    fn name(&self) -> &str {
        P
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        check::check(agent)
    }

    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        document::render(agent)
    }

    /// `duplicate-agent` as an error stops the plan before the agent is read; `tool-options`
    /// warns about settings the next update of its tools drops.
    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        let a = agent.name.as_str();
        self.with_listing(ctx, |listing, _| {
            let Some(live) = listing.agent(a)? else {
                return Ok(Vec::new());
            };
            Ok(projection::other_options(live)
                .into_iter()
                .map(|(tool, keys)| {
                    Diagnostic::warning(
                        format!("{P}/tool-options"),
                        format!(
                            "{a}'s {tool} has settings escadre.yaml doesn't describe: {}",
                            keys.join(", ")
                        ),
                    )
                    .with_fix(format!(
                        "the next apply that changes {a}'s tools drops them"
                    ))
                    .with_agent(a)
                    .with_path(vec!["agents".into(), a.into()])
                })
                .collect())
        })
    }

    /// Only the ids `render` gives: `claude-managed-agents://agents/<agent name>`.
    fn owns(&self, id: &str) -> bool {
        agent_of(id).is_ok()
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        let agent = agent_of(id)?;
        self.with_listing(ctx, |listing, _| {
            Ok(listing
                .agent(agent)?
                .map(|live| canonical(&projection::project(live, listing))))
        })
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        let agent = agent_of(&resource.id)?;
        let document = write::document_of(resource)?;
        self.with_listing(ctx, |listing, warnings| {
            write::write(agent, &document, &resource.uploads, listing, ctx, warnings)
        })
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        let agent = agent_of(id)?;
        self.with_listing(ctx, |listing, warnings| {
            write::remove(agent, listing, ctx, warnings)
        })
    }

    /// The agent carries Escadre's tag, so another Escadre state may manage it: archiving it
    /// from here would break that state's agent (DECISIONS 72), and `import` adopts it when no
    /// other state does (M7 spec §12, DECISIONS 73 R26).
    fn unmanaged_fix(&self, agent: &AgentSpec, _resource: &Resource) -> Result<Option<String>> {
        Ok(Some(format!(
            "if no other Escadre state manages it, run escadre import {} --provider {P} to adopt it (add --on <target> if it runs on one); otherwise apply from that state, or share it",
            agent.name
        )))
    }

    /// `<agent id> (version <n>)` after a create or an update, from the listing Escadre keeps
    /// up to date with what the API answered.
    fn apply_note(
        &self,
        agent: &str,
        action: ChangeAction,
        ctx: &ProviderContext,
    ) -> Result<Option<String>> {
        if action == ChangeAction::Destroy {
            return Ok(None);
        }
        self.with_listing(ctx, |listing, _| {
            Ok(listing.agent(agent)?.map(|live| {
                format!(
                    "{} (version {})",
                    live["id"].as_str().unwrap_or_default(),
                    live["version"]
                )
            }))
        })
    }

    fn take_warnings(&self) -> Vec<Diagnostic> {
        std::mem::take(&mut self.lock().warnings)
    }

    /// Installed when the account's key variable is set (M7 spec §5): there's no binary, so
    /// nothing runs and nothing is sent. Reads only `account` and `env_present`. The core, which
    /// owns the API's base URL, says when another one is used (DECISIONS 73).
    fn detect(&self, ctx: &DetectContext) -> Detection {
        let installed = ctx
            .host
            .account
            .as_ref()
            .is_some_and(|account| ctx.host.env_present.contains(&account.key_var));
        Detection {
            installed,
            ..Detection::default()
        }
    }

    /// The account's live agents, read through `read`'s projection with `GET`s only (M7 spec
    /// §7.3): the listing the rest of the command shares.
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        self.with_listing(&ctx.host, |listing, _| Ok(list::agents(listing)))
    }

    /// `GET /v1/agents?limit=1`: one read that never contacts a model (M7 spec §5), sent every
    /// time, never answered from the command's listing.
    fn ping(&self, ctx: &ProviderContext) -> Result<()> {
        account::send(
            ctx,
            Method::Get,
            "/v1/agents",
            &[("limit", "1")],
            None,
            account::Purpose::Other,
        )
        .map(drop)
    }
}

/// The `anthropic-version` every request carries (M6 spec §5.7).
pub const ANTHROPIC_VERSION: &str = "2026-10-21";
/// The `anthropic-beta` of requests under `/v1/agents`.
pub const AGENTS_BETA: &str = "managed-agents-2026-04-01";

/// `url` as the API matches vault credentials: scheme and host lowercased, the default port and
/// trailing `/` removed (M6 spec §5.3).
pub fn normalize_url(url: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.trim_end_matches('/').to_string();
    };
    let scheme = scheme.to_ascii_lowercase();
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    let (userinfo, hostport) = match authority.rfind('@') {
        Some(at) => (&authority[..=at], &authority[at + 1..]),
        None => ("", authority),
    };
    let mut hostport = hostport.to_ascii_lowercase();
    let default = match scheme.as_str() {
        "https" => Some(":443"),
        "http" => Some(":80"),
        _ => None,
    };
    if let Some(port) = default.filter(|p| hostport.ends_with(p)) {
        hostport.truncate(hostport.len() - port.len());
    }
    let tail = match tail.find(['?', '#']) {
        Some(at) => format!("{}{}", tail[..at].trim_end_matches('/'), &tail[at..]),
        None => tail.trim_end_matches('/').to_string(),
    };
    format!("{scheme}://{userinfo}{hostport}{tail}")
}
