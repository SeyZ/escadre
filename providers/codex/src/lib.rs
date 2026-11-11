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

    // Split at the LAST `#` for table targets
    if let Some(i) = path.rfind('#') {
        let file_path = &path[..i];
        let suffix = &path[i + 1..]; // after `#`

        // Check if it's a projects table id
        if let Some(encoded_ws) = suffix.strip_prefix("projects:") {
            if !file_path.ends_with("/config.toml") {
                return Err(Error::Message(format!("codex doesn't manage {id}")));
            }
            if !is_valid_path(file_path) {
                return Err(Error::Message(format!("codex doesn't manage {id}")));
            }
            let workspace = percent_decode(encoded_ws)
                .map_err(|_| Error::Message(format!("codex doesn't manage {id}")))?;
            if !is_valid_path(&workspace) {
                return Err(Error::Message(format!("codex doesn't manage {id}")));
            }
            // Verify encoding is canonical
            if percent_encode(&workspace) != encoded_ws {
                return Err(Error::Message(format!("codex doesn't manage {id}")));
            }
            return Ok(Target::Table {
                path: file_path,
                workspace,
            });
        }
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
    // Must have at least skill name
    if parts.next().filter(|s| !s.is_empty()).is_none() {
        return false;
    }
    // Must have at least one path component after skill name
    let has_path = parts.next().filter(|s| !s.is_empty()).is_some();
    if !has_path {
        return false;
    }
    // Validate remaining segments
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
        .map_err(|e| Error::Message(format!("~/.codex/config.toml: {e}")))?;

    // Check if projects is inline (not a table)
    if let Some(projects_item) = doc.get("projects") {
        if !projects_item.is_table() {
            return Err(Error::from(Diagnostic::error(
                "codex/trust-inline",
                "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely",
            )
            .with_fix("rewrite it with [projects.\"<W>\"] tables")));
        }

        if let Some(projects) = projects_item.as_table() {
            if let Some(ws_item) = projects.get(workspace) {
                // Check if workspace entry is inline
                if !ws_item.is_table() {
                    return Err(Error::from(Diagnostic::error(
                        "codex/trust-inline",
                        "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely",
                    )
                    .with_fix("rewrite it with [projects.\"<W>\"] tables")));
                }

                if let Some(table) = ws_item.as_table() {
                    if table.get("trust_level").and_then(|v| v.as_str()) == Some("trusted") {
                        return Ok(Some(format!(
                            "{}\ntrust_level = \"trusted\"\n",
                            toml::header(&["projects", workspace])
                        )));
                    }
                }
            }
        }
    }
    Ok(None)
}

/// Writes the trust table into a TOML config, preserving all other content.
fn write_trust_table(text: Option<&str>, workspace: &str) -> Result<String> {
    let original = text.unwrap_or("");
    let mut doc = original
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::Message(format!("~/.codex/config.toml: {e}")))?;

    // Detect line ending style from original
    let line_ending = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let has_final_newline = original.ends_with('\n') || original.ends_with("\r\n");

    // Check if projects is inline (not a table)
    if let Some(projects_item) = doc.get("projects") {
        if !projects_item.is_table() {
            return Err(Error::from(Diagnostic::error(
                "codex/trust-inline",
                "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely",
            )
            .with_fix("rewrite it with [projects.\"<W>\"] tables")));
        }
    }

    let projects = doc.entry("projects").or_insert_with(|| {
        let mut table = toml_edit::Table::new();
        table.set_implicit(true);
        toml_edit::Item::Table(table)
    });

    let projects_table = projects.as_table_mut().ok_or_else(|| {
        Error::from(Diagnostic::error(
            "codex/trust-inline",
            "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely",
        )
        .with_fix("rewrite it with [projects.\"<W>\"] tables"))
    })?;

    // Check if workspace entry is inline
    if let Some(ws_item) = projects_table.get(workspace) {
        if !ws_item.is_table() {
            return Err(Error::from(Diagnostic::error(
                "codex/trust-inline",
                "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely",
            )
            .with_fix("rewrite it with [projects.\"<W>\"] tables")));
        }
    }

    let workspace_table = projects_table
        .entry(workspace)
        .or_insert_with(|| {
            let mut table = toml_edit::Table::new();
            table.set_implicit(true);
            toml_edit::Item::Table(table)
        })
        .as_table_mut()
        .ok_or_else(|| {
            Error::from(Diagnostic::error(
                "codex/trust-inline",
                "~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely",
            )
            .with_fix("rewrite it with [projects.\"<W>\"] tables"))
        })?;

    workspace_table.insert("trust_level", toml_edit::value("trusted"));

    let mut result = doc.to_string();

    // Restore original line ending style
    if line_ending == "\r\n" {
        result = result.replace('\n', "\r\n");
    }

    // Restore original final newline presence
    if !has_final_newline && result.ends_with('\n') {
        result.pop();
        if result.ends_with('\r') {
            result.pop();
        }
    } else if has_final_newline && !result.ends_with('\n') {
        result.push_str(line_ending);
    }

    Ok(result)
}

/// Removes the trust table from a TOML config. Returns None if the file should be deleted.
fn remove_trust_table(text: &str, workspace: &str) -> Result<Option<String>> {
    let mut doc = text
        .parse::<toml_edit::DocumentMut>()
        .map_err(|e| Error::Message(format!("~/.codex/config.toml: {e}")))?;

    // Detect line ending style from original
    let line_ending = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let has_final_newline = text.ends_with('\n') || text.ends_with("\r\n");

    let Some(projects) = doc.get_mut("projects").and_then(|v| v.as_table_mut()) else {
        // No projects table, return unchanged
        return Ok(Some(text.to_string()));
    };

    // Check if the workspace entry exists
    if !projects.contains_key(workspace) {
        // Entry doesn't exist, return unchanged
        return Ok(Some(text.to_string()));
    }

    projects.remove(workspace);

    // If projects table is now empty and implicit, remove it
    if projects.is_empty() && projects.is_implicit() {
        doc.remove("projects");
    }

    let mut result = doc.to_string();

    // Restore original line ending style
    if line_ending == "\r\n" {
        result = result.replace('\n', "\r\n");
    }

    // Restore original final newline presence
    if !has_final_newline && result.ends_with('\n') {
        result.pop();
        if result.ends_with('\r') {
            result.pop();
        }
    } else if has_final_newline && !result.ends_with('\n') {
        result.push_str(line_ending);
    }

    // If only whitespace remains, signal file deletion
    if result.trim().is_empty() {
        Ok(None)
    } else {
        Ok(Some(result))
    }
}

/// Percent-encodes a workspace path: bytes outside `[A-Za-z0-9._~/-]`.
fn percent_encode(path: &str) -> String {
    let mut result = String::new();
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'~' | b'/' | b'-' => {
                result.push(byte as char);
            }
            _ => {
                result.push_str(&format!("%{:02X}", byte));
            }
        }
    }
    result
}

/// Decodes a percent-encoded workspace path. Returns Err for non-canonical encoding.
fn percent_decode(encoded: &str) -> Result<String> {
    let mut result = Vec::new();
    let mut i = 0;
    let bytes = encoded.as_bytes();

    while i < bytes.len() {
        match bytes[i] {
            b'%' => {
                if i + 2 >= bytes.len() {
                    return Err(Error::Message("invalid percent encoding".into()));
                }
                let hex = &bytes[i + 1..i + 3];
                // Check for uppercase hex digits only
                if !hex.iter().all(|&b| b.is_ascii_hexdigit()) {
                    return Err(Error::Message("invalid percent encoding".into()));
                }
                if hex.iter().any(|&b| b.is_ascii_lowercase()) {
                    return Err(Error::Message("invalid percent encoding".into()));
                }
                let hex_str = std::str::from_utf8(hex).unwrap(); // invariant: checked above
                let byte = u8::from_str_radix(hex_str, 16).unwrap(); // invariant: valid hex checked
                result.push(byte);
                i += 3;
            }
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'~' | b'/' | b'-' => {
                result.push(bytes[i]);
                i += 1;
            }
            _ => {
                // Raw non-allowed character
                return Err(Error::Message("invalid percent encoding".into()));
            }
        }
    }

    String::from_utf8(result).map_err(|_| Error::Message("invalid UTF-8 in decoded path".into()))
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
