//! The `claude-managed-agents` provider: an agent is one Claude Managed Agents agent in your
//! Anthropic account, created and updated through the API. Escadre finds its agents by a metadata
//! tag on every read, never runs one and never starts a session.
#![forbid(unsafe_code)]

mod check;
mod document;
mod rights;
pub mod skills;
#[cfg(feature = "testing")]
pub mod testing;

use escadre_provider::{
    AgentSpec, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource, Result,
};

pub use document::{agent_of, id_of};

/// The provider. Built-in only: `crates/escadre` registers its API service.
#[derive(Default)]
pub struct ClaudeManagedAgents;

impl Provider for ClaudeManagedAgents {
    fn name(&self) -> &str {
        "claude-managed-agents"
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        check::check(agent)
    }

    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        document::render(agent)
    }

    fn read(&self, _id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        Err(Error::Message("not implemented yet".into()))
    }

    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Err(Error::Message("not implemented yet".into()))
    }

    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Err(Error::Message("not implemented yet".into()))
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
