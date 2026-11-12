//! The `codex` provider: an agent is a workspace directory that `codex` runs in. Escadre trusts
//! that workspace through its own `[projects."<W>"]` table in the user's Codex config, so Codex
//! loads the workspace's `.codex/config.toml`.
#![forbid(unsafe_code)]

mod config;
mod inspect;
mod rights;
mod toml;
mod tools;

use std::collections::BTreeMap;

use escadre_provider::{
    AgentSpec, Diagnostic, Error, HostInfo, Provider, ProviderContext, Resource, Result,
};
use toml_edit::{DocumentMut, Item, Table};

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
        match agent.workspace.as_deref() {
            None => found.push(
                Diagnostic::error("codex/needs-workspace", "codex needs a workspace")
                    .with_fix(format!("add workspace: ./agents/{name}"))
                    .with_agent(name)
                    .with_path(vec!["agents".into(), name.into()]),
            ),
            Some(workspace) if workspace.contains('#') => found.push(
                Diagnostic::error(
                    "codex/workspace-hash",
                    "codex can't use a workspace path that contains #",
                )
                .with_fix(format!("move {name} to a folder without # in its path"))
                .with_agent(name)
                .with_path(vec!["agents".into(), name.into(), "workspace".into()]),
            ),
            Some(_) => {}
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
        found.extend(rights::check(agent));
        found.extend(tools::check(agent));
        found
    }

    fn inspect(&self, agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
        let name = agent.name.as_str();
        let relative = ctx
            .env
            .get("CODEX_HOME")
            .filter(|dir| !dir.is_empty() && !dir.starts_with('/'));
        let mut found = Vec::new();
        if let Some(dir) = relative {
            found.push(
                Diagnostic::error(
                    "codex/relative-home",
                    format!("CODEX_HOME should be an absolute path (found {dir})"),
                )
                .with_fix("set CODEX_HOME to an absolute path, or unset it")
                .with_agent(name)
                .with_path(vec!["agents".into(), name.into()]),
            );
            return Ok(found);
        }
        if let Some(workspace) = &agent.workspace {
            let path = format!("{}/config.toml", codex_home(&ctx.home, &ctx.env));
            // A config that doesn't parse is left to `read`, which fails with the parser's message.
            if let Some(text) = ctx.fs.read(&path)? {
                if let Err(Error::Diagnostic(refused)) =
                    editable(&text, workspace, &tilde(&path, &ctx.home))
                {
                    found.push(
                        (*refused)
                            .with_agent(name)
                            .with_path(vec!["agents".into(), name.into()]),
                    );
                    return Ok(found);
                }
            }
        }
        // Now run the full inspect checks
        inspect::inspect(agent, ctx)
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
        let codex = codex_home(&host.home, &host.env);
        resources.push(Resource {
            id: format!(
                "file:{codex}/config.toml#projects:{}",
                percent_encode(workspace)
            ),
            label: format!("{}/config.toml (trust)", tilde(&codex, &host.home)),
            content: trust_table(workspace),
        });
        Ok(resources)
    }

    fn read(&self, id: &str, ctx: &ProviderContext) -> Result<Option<String>> {
        match parse_target(id)? {
            Target::Table { path, workspace } => {
                let Some(text) = ctx.fs.read(path)? else {
                    return Ok(None);
                };
                let doc = parse(&text, &tilde(path, &ctx.home))?;
                Ok(trusted(&doc, &workspace).then(|| trust_table(&workspace)))
            }
            Target::File { path, .. } => ctx.fs.read(path),
        }
    }

    fn write(&self, resource: &Resource, ctx: &ProviderContext) -> Result<()> {
        match parse_target(&resource.id)? {
            Target::Table { path, workspace } => {
                let text = ctx.fs.read(path)?.unwrap_or_default();
                let next = write_trust_table(&text, &workspace, &tilde(path, &ctx.home))?;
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
                match remove_trust_table(&text, &workspace, &tilde(path, &ctx.home))? {
                    None => ctx.fs.remove(path, None),
                    Some(rest) if rest != text => ctx.fs.write(path, &rest),
                    Some(_) => Ok(()),
                }
            }
            Target::File { path, prune_up_to } => ctx.fs.remove(path, prune_up_to),
        }
    }

    fn owns(&self, id: &str) -> bool {
        parse_target(id).is_ok()
    }
}

/// What a resource id names.
enum Target<'a> {
    /// The `[projects."<workspace>"]` table of the Codex config at `path`.
    Table { path: &'a str, workspace: String },
    /// A workspace file. Removing it prunes the parents left empty, up to `prune_up_to`.
    File {
        path: &'a str,
        prune_up_to: Option<&'a str>,
    },
}

/// Accepts only the ids `render` produces: `file:<W>/AGENTS.md`, `file:<W>/.codex/config.toml`,
/// `file:<W>/.agents/skills/<skill>/<path>` and `file:<C>/config.toml#projects:<W>`, where `C`
/// and `W` are absolute with no empty, `.` or `..` segment, and `W` after the last `#` is
/// percent-encoded exactly as `render` encodes it. File shapes are tried from the deepest
/// workspace to the shallowest, so an id that fits two of them never prunes above its workspace.
fn parse_target(id: &str) -> Result<Target<'_>> {
    let refuse = || Error::Message(format!("codex doesn't manage {id}"));
    let path = id.strip_prefix("file:").ok_or_else(refuse)?;
    if let Some(table) = table_target(path) {
        return Ok(table);
    }
    if !is_normal(path) {
        return Err(refuse());
    }
    let workspace = |suffix: &str| path.strip_suffix(suffix).filter(|w| !w.is_empty());
    let prune_up_to = if workspace("/AGENTS.md").is_some() {
        None
    } else if let Some(w) = workspace("/.codex/config.toml") {
        Some(w)
    } else {
        // The last `/.agents/skills/`, so a workspace under a `.agents/skills` directory still works.
        match path.rsplit_once("/.agents/skills/") {
            Some((w, skill_file)) if !w.is_empty() && skill_file.contains('/') => Some(w),
            _ => return Err(refuse()),
        }
    };
    Ok(Target::File { path, prune_up_to })
}

fn table_target(path: &str) -> Option<Target<'_>> {
    let (file, encoded) = path.rsplit_once('#')?;
    let encoded = encoded.strip_prefix("projects:")?;
    let workspace = percent_decode(encoded)?;
    let canonical = percent_encode(&workspace) == encoded;
    (canonical && is_normal(&workspace) && is_normal(file) && file.ends_with("/config.toml"))
        .then_some(Target::Table {
            path: file,
            workspace,
        })
}

/// Absolute, with no empty, `.` or `..` segment.
fn is_normal(path: &str) -> bool {
    path.strip_prefix('/').is_some_and(|rest| {
        !rest
            .split('/')
            .any(|segment| matches!(segment, "" | "." | ".."))
    })
}

/// The trust table Escadre writes for `workspace`.
fn trust_table(workspace: &str) -> String {
    format!(
        "{}\ntrust_level = \"trusted\"\n",
        toml::header(&["projects", workspace])
    )
}

/// `text` as a TOML document. `shown` names the file in errors.
fn parse(text: &str, shown: &str) -> Result<DocumentMut> {
    text.parse()
        .map_err(|e| Error::Message(format!("{shown}: {e}")))
}

/// Whether Codex trusts `workspace`, however its entry is written.
fn trusted(doc: &DocumentMut, workspace: &str) -> bool {
    doc.get("projects")
        .and_then(Item::as_table_like)
        .and_then(|projects| projects.get(workspace))
        .and_then(Item::as_table_like)
        .and_then(|entry| entry.get("trust_level"))
        .and_then(Item::as_str)
        == Some("trusted")
}

/// Your config, parsed, unless Escadre can't edit it without changing your own lines: Windows
/// line endings, or `projects` (or this workspace's entry) written inline or with dotted keys.
fn editable(text: &str, workspace: &str, shown: &str) -> Result<DocumentMut> {
    if text.contains('\r') {
        return Err(Diagnostic::error(
            "codex/crlf-config",
            format!("{shown} uses Windows line endings"),
        )
        .with_fix("convert it to LF line endings, then run escadre again")
        .into());
    }
    let doc = parse(text, shown)?;
    let standard = |item: &Item| matches!(item, Item::Table(table) if !table.is_dotted());
    let inline = doc.get("projects").is_some_and(|projects| {
        !standard(projects)
            || projects
                .get(workspace)
                .is_some_and(|entry| !standard(entry))
    });
    if inline {
        return Err(trust_inline(shown));
    }
    Ok(doc)
}

fn trust_inline(shown: &str) -> Error {
    Diagnostic::error(
        "codex/trust-inline",
        format!("{shown} sets projects inline, so Escadre can't add its trust entry safely"),
    )
    .with_fix("rewrite it with [projects.\"<W>\"] tables")
    .into()
}

/// `text` with `[projects."<W>"]` trusted. Everything outside that table stays byte for byte.
fn write_trust_table(text: &str, workspace: &str, shown: &str) -> Result<String> {
    let mut doc = editable(text, workspace, shown)?;
    let projects = doc.entry("projects").or_insert_with(|| {
        // Implicit, as Codex creates it: no `[projects]` header of its own.
        let mut table = Table::new();
        table.set_implicit(true);
        Item::Table(table)
    });
    // `editable` made sure both are standard tables when present.
    let entry = projects
        .as_table_mut()
        .map(|projects| {
            projects
                .entry(workspace)
                .or_insert_with(|| Item::Table(Table::new()))
        })
        .and_then(Item::as_table_mut)
        .ok_or_else(|| trust_inline(shown))?;
    entry.insert("trust_level", toml_edit::value("trusted"));
    Ok(keep_final_newline(text, doc.to_string()))
}

/// `text` without `[projects."<W>"]`: unchanged when it has none, `None` when nothing else is
/// left. A `[projects]` header you wrote stays.
fn remove_trust_table(text: &str, workspace: &str, shown: &str) -> Result<Option<String>> {
    let mut doc = editable(text, workspace, shown)?;
    let Some(projects) = doc.get_mut("projects").and_then(Item::as_table_mut) else {
        return Ok(Some(text.to_string()));
    };
    if projects.remove(workspace).is_none() {
        return Ok(Some(text.to_string()));
    }
    if projects.is_empty() && projects.is_implicit() {
        doc.remove("projects");
    }
    let rest = keep_final_newline(text, doc.to_string());
    Ok((!rest.trim().is_empty()).then_some(rest))
}

/// toml_edit ends the last key line with `\n`; a file of yours that didn't end with one still
/// doesn't. A file Escadre creates ends with exactly one.
fn keep_final_newline(original: &str, mut text: String) -> String {
    if !original.is_empty() && !original.ends_with('\n') && text.ends_with('\n') {
        text.pop();
    }
    text
}

/// `W` in a trust id: bytes outside `[A-Za-z0-9._~/-]` as uppercase `%XX`.
fn percent_encode(path: &str) -> String {
    let mut encoded = String::with_capacity(path.len());
    for byte in path.bytes() {
        if byte.is_ascii_alphanumeric() || b"._~/-".contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Undoes `%XX` escapes. Lenient on its own: `table_target` keeps only ids that encode back to
/// exactly what they were.
fn percent_decode(encoded: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(encoded.len());
    let mut rest = encoded;
    while let Some((before, after)) = rest.split_once('%') {
        bytes.extend_from_slice(before.as_bytes());
        bytes.push(u8::from_str_radix(after.get(..2)?, 16).ok()?);
        rest = &after[2..];
    }
    bytes.extend_from_slice(rest.as_bytes());
    String::from_utf8(bytes).ok()
}

/// `path` without empty and `.` segments.
pub(crate) fn normalize_path(path: &str) -> String {
    let segments: Vec<&str> = path
        .split('/')
        .filter(|segment| !matches!(*segment, "" | "."))
        .collect();
    let joined = segments.join("/");
    if path.starts_with('/') {
        format!("/{joined}")
    } else {
        joined
    }
}

/// `$CODEX_HOME` when it's set and not empty, else `<home>/.codex`.
pub(crate) fn codex_home(home: &str, env: &BTreeMap<String, String>) -> String {
    match env.get("CODEX_HOME").filter(|dir| !dir.is_empty()) {
        Some(dir) => normalize_path(dir.trim_end_matches('/')),
        None => format!("{}/.codex", home.trim_end_matches('/')),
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
