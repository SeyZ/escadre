//! The `codex` provider: an agent is a workspace directory that `codex` runs in. Escadre trusts
//! that workspace through its own block in the user's Codex config, so Codex loads the
//! workspace's `.codex/config.toml`.
#![forbid(unsafe_code)]

mod config;
mod toml;

use escadre_provider::{
    AgentSpec, BlockSyntax, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource,
    Result, block_id, read_block, remove_block, split_block_id, write_block,
};

pub struct Codex;

const AGENTS_MD_HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
/// Markers of Escadre's blocks in Codex's TOML files.
const TOML_BLOCK: BlockSyntax = BlockSyntax { comment: "#" };

impl Provider for Codex {
    fn name(&self) -> &str {
        "codex"
    }

    fn env(&self) -> &[&str] {
        &["CODEX_HOME"]
    }

    fn check(&self, agent: &AgentSpec) -> Vec<Diagnostic> {
        let name = agent.name.as_str();
        let mut found = Vec::new();
        if agent.workspace.is_none() {
            found.push(
                Diagnostic::error("codex/needs-workspace", "codex needs a workspace")
                    .with_fix(format!("add workspace: ./agents/{name}"))
                    .with_agent(name)
                    .with_path(vec!["agents".into(), name.into()]),
            );
        }
        if agent.budget.is_some() {
            found.push(
                Diagnostic::error(
                    "codex/no-budget",
                    "codex has no spend limits, but budget is set",
                )
                .with_fix(format!(
                    "remove budget, or move {name} to a provider that supports it"
                ))
                .with_agent(name)
                .with_path(vec!["agents".into(), name.into(), "budget".into()]),
            );
        }
        found
    }

    fn render(&self, agent: &AgentSpec, host: &HostInfo) -> Result<Vec<Resource>> {
        let workspace = agent.workspace.as_deref().ok_or_else(|| {
            Error::from(Diagnostic::error(
                "codex/needs-workspace",
                "codex needs a workspace",
            ))
        })?;
        let file = |label: String, content: String| Resource {
            id: format!("file:{workspace}/{label}"),
            label,
            content,
        };
        let mut resources = vec![
            file(
                "AGENTS.md".into(),
                format!("{AGENTS_MD_HEADER}{}\n", agent.role.trim_end_matches('\n')),
            ),
            file(".codex/config.toml".into(), config::render(agent)),
        ];
        for skill in &agent.skills {
            for skill_file in &skill.files {
                resources.push(file(
                    format!(".agents/skills/{}/{}", skill.name, skill_file.path),
                    skill_file.content.clone(),
                ));
            }
        }
        let codex = codex_home(host);
        resources.push(Resource {
            id: block_id(&format!("{codex}/config.toml"), &agent.name),
            label: format!("{}/config.toml (trust)", tilde(&codex, &host.home)),
            content: format!(
                "{}\ntrust_level = \"trusted\"\n",
                toml::header(&["projects", workspace])
            ),
        });
        Ok(resources)
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        match split_block_id(id) {
            Some((path, name)) => read_block(ctx.fs.read(path)?.as_deref(), name, &TOML_BLOCK),
            None => ctx.fs.read(path_of(id)?),
        }
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        match split_block_id(&resource.id) {
            Some((path, name)) => {
                let text = ctx.fs.read(path)?;
                let next = write_block(text.as_deref(), name, &resource.content, &TOML_BLOCK)?;
                ctx.fs.write(path, &next)
            }
            None => ctx.fs.write(path_of(&resource.id)?, &resource.content),
        }
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        let Some((path, name)) = split_block_id(id) else {
            let path = path_of(id)?;
            return ctx.fs.remove(path, workspace_of(path));
        };
        let Some(text) = ctx.fs.read(path)? else {
            return Ok(());
        };
        match remove_block(Some(&text), name, &TOML_BLOCK)? {
            None => ctx.fs.remove(path, None),
            Some(rest) if rest != text => ctx.fs.write(path, &rest),
            Some(_) => Ok(()),
        }
    }
}

fn path_of(id: &str) -> Result<&str> {
    id.strip_prefix("file:")
        .ok_or_else(|| Error::Message(format!("codex doesn't manage {id}")))
}

/// The workspace above a rendered file under `W/.codex/` or `W/.agents/`, where pruning stops.
/// `None` for `W/AGENTS.md`, which leaves no directory behind.
fn workspace_of(path: &str) -> Option<&str> {
    match path.rfind("/.agents/skills/") {
        Some(i) => Some(&path[..i]),
        None => path.strip_suffix("/.codex/config.toml"),
    }
}

/// `$CODEX_HOME` when it's set and not empty, else `<home>/.codex`.
fn codex_home(host: &HostInfo) -> String {
    match host.env.get("CODEX_HOME").filter(|dir| !dir.is_empty()) {
        Some(dir) => dir.trim_end_matches('/').to_string(),
        None => format!("{}/.codex", host.home.trim_end_matches('/')),
    }
}

/// `path` with a leading `home` written as `~`.
fn tilde(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some("") if !home.is_empty() => "~".into(),
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}
