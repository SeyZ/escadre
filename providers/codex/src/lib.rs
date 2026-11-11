//! The `codex` provider: an agent is a workspace directory that `codex` runs in. Escadre trusts
//! that workspace through its own block in the user's Codex config, so Codex loads the
//! workspace's `.codex/config.toml`.
#![forbid(unsafe_code)]

mod config;
mod toml;

use escadre_provider::{
    AgentSpec, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource, Result,
};

pub struct Codex;

const AGENTS_MD_HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";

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

    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        let mut found = Vec::new();
        if let Some(codex_home) = ctx.env.get("CODEX_HOME").filter(|v| !v.is_empty()) {
            let normalized = normalize_path(codex_home);
            if !normalized.starts_with('/') {
                found.push(
                    Diagnostic::error(
                        "codex/relative-home",
                        format!("CODEX_HOME should be an absolute path (found {codex_home})"),
                    )
                    .with_fix("set CODEX_HOME to an absolute path, or unset it")
                    .with_agent(&agent.name)
                    .with_path(vec!["agents".into(), agent.name.clone().into()]),
                );
            }
        }
        Ok(found)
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
        let encoded_ws = percent_encode(workspace);
        resources.push(Resource {
            id: format!("file:{codex}/config.toml#projects:{encoded_ws}"),
            label: format!("{}/config.toml (trust)", tilde(&codex, &host.home)),
            content: format!(
                "{}\ntrust_level = \"trusted\"\n",
                toml::header(&["projects", workspace])
            ),
        });
        Ok(resources)
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        match parse_target(id)? {
            Target::Table { path, workspace } => read_trust_table(ctx.fs.read(path)?, &workspace),
            Target::File { path, .. } => ctx.fs.read(path),
        }
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        match parse_target(&resource.id)? {
            Target::Table { path, workspace } => {
                let text = ctx.fs.read(path)?;
                let next = write_trust_table(text.as_deref(), &workspace)?;
                ctx.fs.write(path, &next)
            }
            Target::File { path, .. } => ctx.fs.write(path, &resource.content),
        }
    }

    fn remove(&self, id: &str, ctx: &ProviderContext) -> Result<()> {
        match parse_target(id)? {
            Target::Table { path, workspace } => {
                let Some(text) = ctx.fs.read(path)? else {
                    return Ok(());
                };
                match remove_trust_table(&text, &workspace)? {
                    None => ctx.fs.remove(path, None),
                    Some(rest) if rest != text => ctx.fs.write(path, &rest),
                    Some(_) => Ok(()),
                }
            }
            Target::File { path, prune_up_to } => ctx.fs.remove(path, prune_up_to.as_deref()),
        }
    }

    fn owns(&self, id: &str) -> bool {
        parse_target(id).is_ok()
    }
}

enum Target<'a> {
    Table {
        path: &'a str,
        workspace: String,
    },
    File {
        path: &'a str,
        prune_up_to: Option<String>,
    },
}

/// Parses an id into its target. Refuses anything codex doesn't manage.
fn parse_target(id: &str) -> Result<Target<'_>> {
    let path = id
        .strip_prefix("file:")
        .ok_or_else(|| Error::Message(format!("codex doesn't manage {id}")))?;

    // Split at the LAST `#projects:` for table targets
    if let Some(i) = path.rfind("#projects:") {
        let file_path = &path[..i];
        let encoded_ws = &path[i + 10..]; // skip "#projects:"
        if !file_path.ends_with("/config.toml") {
            return Err(Error::Message(format!("codex doesn't manage {id}")));
        }
        if !is_valid_path(file_path) {
            return Err(Error::Message(format!("codex doesn't manage {id}")));
        }
        let workspace = percent_decode(encoded_ws)?;
        if !is_valid_path(&workspace) {
            return Err(Error::Message(format!("codex doesn't manage {id}")));
        }
        return Ok(Target::Table {
            path: file_path,
            workspace,
        });
    }

    // Validate as absolute path with no empty, `.`, or `..` segments
    if !is_valid_path(path) {
        return Err(Error::Message(format!("codex doesn't manage {id}")));
    }

    // Try file shapes from deepest to shallowest workspace
    if path.ends_with("/AGENTS.md") {
        return Ok(Target::File {
            path,
            prune_up_to: None,
        });
    }

    if path.ends_with("/.codex/config.toml") {
        let workspace = path.strip_suffix("/.codex/config.toml").unwrap(); // invariant: ends_with checked
        return Ok(Target::File {
            path,
            prune_up_to: Some(workspace.to_string()),
        });
    }

    // Check for /.agents/skills/<skill>/<path> pattern
    if let Some(i) = path.rfind("/.agents/skills/") {
        let workspace = &path[..i];
        let tail = &path[i + 16..]; // skip "/.agents/skills/"
        if !tail.is_empty() && is_valid_skill_path(tail) {
            return Ok(Target::File {
                path,
                prune_up_to: Some(workspace.to_string()),
            });
        }
    }

    Err(Error::Message(format!("codex doesn't manage {id}")))
}

/// Checks if a path is absolute with no empty, `.`, or `..` segments.
fn is_valid_path(path: &str) -> bool {
    if !path.starts_with('/') {
        return false;
    }
    for segment in path.split('/').skip(1) {
        // skip first empty from leading /
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
    }
    true
}

/// Checks if a skill path (after /.agents/skills/) is valid: <skill>/<path> with valid segments.
fn is_valid_skill_path(tail: &str) -> bool {
    let mut parts = tail.split('/');
    // Must have at least skill and one path component
    if parts.next().is_none() {
        return false;
    }
    for segment in parts {
        if segment.is_empty() || segment == "." || segment == ".." {
            return false;
        }
    }
    true
}

/// Reads the trust table from a TOML config, returning its canonical text.
fn read_trust_table(text: Option<String>, workspace: &str) -> Result<Option<String>> {
    let Some(content) = text else {
        return Ok(None);
    };
    let doc = content
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::Message(format!("failed to parse config.toml: {e}")))?;

    if let Some(projects) = doc.get("projects").and_then(|v| v.as_table()) {
        if let Some(table) = projects.get(workspace).and_then(|v| v.as_table()) {
            if table.get("trust_level").and_then(|v| v.as_str()) == Some("trusted") {
                return Ok(Some(format!(
                    "{}\ntrust_level = \"trusted\"\n",
                    toml::header(&["projects", workspace])
                )));
            }
        }
    }
    Ok(None)
}

/// Writes the trust table into a TOML config, preserving all other content.
fn write_trust_table(text: Option<&str>, workspace: &str) -> Result<String> {
    let mut doc = text
        .unwrap_or("")
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::Message(format!("failed to parse config.toml: {e}")))?;

    let projects = doc
        .entry("projects")
        .or_insert(toml_edit::table())
        .as_table_mut()
        .ok_or_else(|| Error::Message("projects is not a table".to_string()))?;

    let workspace_table = projects
        .entry(workspace)
        .or_insert(toml_edit::table())
        .as_table_mut()
        .ok_or_else(|| Error::Message("workspace entry is not a table".to_string()))?;

    workspace_table.insert("trust_level", toml_edit::value("trusted"));

    Ok(doc.to_string())
}

/// Removes the trust table from a TOML config. Returns None if the file should be deleted.
fn remove_trust_table(text: &str, workspace: &str) -> Result<Option<String>> {
    let mut doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::Message(format!("failed to parse config.toml: {e}")))?;

    let Some(projects) = doc.get_mut("projects").and_then(|v| v.as_table_mut()) else {
        // No projects table, return unchanged
        return Ok(Some(text.to_string()));
    };

    projects.remove(workspace);

    // If projects table is now empty, remove it
    if projects.is_empty() {
        doc.remove("projects");
    }

    let result = doc.to_string();
    // If only whitespace remains, signal file deletion
    if result.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

/// Percent-encodes a workspace path: `%`, `#`, and bytes outside `[A-Za-z0-9._~-]`.
fn percent_encode(path: &str) -> String {
    let mut result = String::new();
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'~' | b'-' => {
                result.push(byte as char);
            }
            _ => {
                result.push_str(&format!("%{:02X}", byte));
            }
        }
    }
    result
}

/// Decodes a percent-encoded workspace path.
fn percent_decode(encoded: &str) -> Result<String> {
    let mut result = Vec::new();
    let mut chars = encoded.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '%' {
            let hex: String = chars.by_ref().take(2).collect();
            if hex.len() != 2 {
                return Err(Error::Message(format!(
                    "invalid percent encoding in {encoded}"
                )));
            }
            let byte = u8::from_str_radix(&hex, 16)
                .map_err(|_| Error::Message(format!("invalid percent encoding in {encoded}")))?;
            result.push(byte);
        } else {
            result.push(c as u8);
        }
    }
    String::from_utf8(result)
        .map_err(|_| Error::Message(format!("invalid UTF-8 in decoded path from {encoded}")))
}

/// Normalizes a path by removing `//` and `/.` sequences.
fn normalize_path(path: &str) -> String {
    let mut result = String::new();
    let mut prev_slash = false;
    let mut i = 0;
    let chars: Vec<char> = path.chars().collect();

    while i < chars.len() {
        if chars[i] == '/' {
            // Check for /./ or /. at end before pushing
            if i + 1 < chars.len() && chars[i + 1] == '.' {
                if i + 2 < chars.len() && chars[i + 2] == '/' {
                    i += 2; // skip /.
                    continue;
                } else if i + 2 == chars.len() {
                    // /. at end, skip both / and .
                    break;
                }
            }
            if !prev_slash {
                result.push('/');
                prev_slash = true;
            }
            i += 1;
        } else {
            result.push(chars[i]);
            prev_slash = false;
            i += 1;
        }
    }
    result
}

/// `$CODEX_HOME` when it's set and not empty, else `<home>/.codex`.
fn codex_home(host: &HostInfo) -> String {
    match host.env.get("CODEX_HOME").filter(|dir| !dir.is_empty()) {
        Some(dir) => normalize_path(dir.trim_end_matches('/')),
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
