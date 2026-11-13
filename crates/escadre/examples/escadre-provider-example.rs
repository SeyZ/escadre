//! A minimal community provider. Build it with `cargo build --example escadre-provider-example`,
//! put the binary on your `PATH`, and use `provider: example` in `escadre.yaml`.
#![forbid(unsafe_code)]

use std::process::ExitCode;

use escadre_provider::plugin::serve;
use escadre_provider::{
    AgentSpec, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource, Result,
};

/// Writes the agent's role to `AGENT.md` in its workspace.
struct Example;

impl Provider for Example {
    fn name(&self) -> &str {
        "example"
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        if agent.workspace.is_some() {
            return Vec::new();
        }
        vec![
            Diagnostic::error("example/needs-workspace", "example needs a workspace")
                .with_fix(format!("add workspace: ./agents/{}", agent.name))
                .with_path(vec!["agents".into(), agent.name.as_str().into()]),
        ]
    }

    fn render(&self, agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        let workspace = agent
            .workspace
            .as_deref()
            .ok_or_else(|| Error::Message("example needs a workspace".into()))?;
        Ok(vec![Resource {
            channel: None,
            id: format!("file:{workspace}/AGENT.md"),
            label: "AGENT.md".into(),
            content: agent.role.clone(),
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

fn path(id: &str) -> Result<&str> {
    id.strip_prefix("file:")
        .ok_or_else(|| Error::Message(format!("example doesn't manage {id}")))
}

fn main() -> ExitCode {
    serve(Example)
}
