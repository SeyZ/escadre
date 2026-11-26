//! A minimal community provider, `notes`: it writes each agent's role to `NOTES.md` in the
//! agent's workspace.
//!
//! Build it, then put it on your `PATH` as `escadre-provider-notes`:
//!
//! ```sh
//! cargo build -p escadre-provider --example minimal_plugin
//! cp target/debug/examples/minimal_plugin ~/.local/bin/escadre-provider-notes
//! ```
//!
//! Any agent with `provider: notes` in `escadre.yaml` now uses it.
#![forbid(unsafe_code)]

use std::process::ExitCode;

use escadre_provider::{
    AgentSpec, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource, Result,
};

struct Notes;

impl Provider for Notes {
    fn name(&self) -> &str {
        "notes"
    }

    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }

    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        let workspace = agent
            .workspace
            .as_deref()
            .ok_or_else(|| Error::Message(format!("{} needs a workspace", agent.name)))?;
        Ok(vec![Resource {
            id: format!("file:{workspace}/NOTES.md"),
            label: "NOTES.md".into(),
            content: agent.role.clone(),
            channel: None,
            uploads: Vec::new(),
        }])
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        ctx.fs.read(path(id)?)
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        ctx.fs.write(path(&resource.id)?, &resource.content)
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        ctx.fs.remove(path(id)?, None)
    }
}

/// The path of a `NOTES.md` id; any other id is refused, so this plugin never touches a file it
/// didn't write.
fn path(id: &str) -> Result<&str> {
    id.strip_prefix("file:")
        .filter(|path| path.ends_with("/NOTES.md"))
        .ok_or_else(|| Error::Message(format!("notes doesn't manage {id}")))
}

fn main() -> ExitCode {
    escadre_provider::plugin::serve(Notes)
}
