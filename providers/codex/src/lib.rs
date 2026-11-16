//! The `codex` provider: an agent is a workspace directory that `codex` runs in. Escadre trusts
//! that workspace through its own `[projects."<W>"]` table in the user's Codex config, so Codex
//! loads the workspace's `.codex/config.toml`.
#![forbid(unsafe_code)]

mod config;
mod detect;
mod inspect;
mod list;
pub mod model;
mod rights;
mod toml;
mod tools;

use std::collections::BTreeMap;

use escadre_provider::kit::import::instruction_normal_form;
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Error, HostInfo, ImportedAgent, ListContext,
    Provider, ProviderContext, Resource, Result, Starter,
};
use toml_edit::{Decor, DocumentMut, Item, RawString, Table};

pub use detect::version as codex_version;

pub struct Codex;

const AGENTS_MD_HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";

impl Provider for Codex {
    fn name(&self) -> &str {
        "codex"
    }

    fn env(&self) -> Vec<String> {
        vec!["CODEX_HOME".into()]
    }

    fn detect(&self, ctx: &DetectContext) -> Detection {
        detect::detect(ctx)
    }

    /// The workspaces `~/.codex/config.toml` trusts, and `--path` (M7 spec §7.3).
    fn list(&self, ctx: &ListContext) -> Result<Vec<ImportedAgent>> {
        Ok(list::list(ctx))
    }

    /// M7 §4: the instruction rule for `AGENTS.md`, the model rule for `.codex/config.toml`, the
    /// text itself for the trust table, skill files and any id that could be one. Import only:
    /// `plan` and `drift` compare bytes.
    fn normalize(&self, id: &str, text: &str) -> Result<String> {
        Ok(if id.contains('#') || id.contains("/.agents/skills/") {
            text.to_string()
        } else if id.ends_with("/AGENTS.md") {
            instruction_normal_form(text)
        } else if id.ends_with("/.codex/config.toml") {
            model::normalize(text)
        } else {
            text.to_string()
        })
    }

    /// Reads and shell allowed, writes asked: no M3 error and no `codex/shell-unlisted` (M7 spec
    /// §6.2).
    fn starter(&self) -> Option<Starter> {
        Some(Starter {
            workspace: true,
            allow: vec!["files.read".into(), "shell".into()],
            ask: vec!["files.write".into()],
            ..Starter::default()
        })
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
        let mut found = Vec::new();
        if let Some(refused) = relative_home(&ctx.env) {
            found.push(
                refused
                    .with_agent(name)
                    .with_path(vec!["agents".into(), name.into()]),
            );
            return Ok(found);
        }
        if let Some(workspace) = &agent.workspace {
            let path = format!("{}/config.toml", codex_home(&ctx.home, &ctx.env));
            // A config that doesn't parse is left to `read`, which fails with the line and column.
            if let Some(text) = ctx.fs.read(&path)?
                && let Err(Error::Diagnostic(refused)) =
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
            channel: None,
            id: format!("file:{workspace}/{label}"),
            label,
            content,
            uploads: Vec::new(),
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
            channel: None,
            id: format!(
                "file:{codex}/config.toml#projects:{}",
                percent_encode(workspace)
            ),
            label: format!("{}/config.toml (trust)", tilde(&codex, &host.home)),
            content: trust_table(workspace),
            uploads: Vec::new(),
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

/// `text` as a TOML document. `shown` names the file in errors, which give a line and column but
/// never quote the file: a line of your config can hold a secret.
fn parse(text: &str, shown: &str) -> Result<DocumentMut> {
    text.parse().map_err(|e: toml_edit::TomlError| {
        let at = e.span().map_or_else(String::new, |span| {
            let (line, column) = line_and_column(text, span.start);
            format!(" (line {line}, column {column})")
        });
        Error::Message(format!("{shown} isn't valid TOML{at}"))
    })
}

/// The 1-based line and column (in characters) of byte `offset` in `text`, as toml_edit counts them.
pub(crate) fn line_and_column(text: &str, offset: usize) -> (usize, usize) {
    let before = text.get(..offset).unwrap_or(text);
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    (
        before.matches('\n').count() + 1,
        before[line_start..].chars().count() + 1,
    )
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

/// `text` with `[projects."<W>"]` trusted. Everything outside that table stays byte for byte, and
/// what ends your file (comments, blank lines) stays above a table Escadre appends, so a line you
/// uncomment there later never lands in Escadre's table.
fn write_trust_table(text: &str, workspace: &str, shown: &str) -> Result<String> {
    let mut doc = editable(text, workspace, shown)?;
    let projects = doc.entry("projects").or_insert_with(|| {
        // Implicit, as Codex creates it: no `[projects]` header of its own.
        let mut table = Table::new();
        table.set_implicit(true);
        Item::Table(table)
    });
    // `editable` made sure both are standard tables when present.
    let projects = projects.as_table_mut().ok_or_else(|| trust_inline(shown))?;
    let added = !projects.contains_key(workspace);
    projects
        .entry(workspace)
        .or_insert_with(|| Item::Table(Table::new()))
        .as_table_mut()
        .ok_or_else(|| trust_inline(shown))?
        .insert("trust_level", toml_edit::value("trusted"));
    let trailing = raw(doc.trailing()).to_string();
    if added && !trailing.is_empty() && is_last_table(&doc, workspace) {
        let mut prefix = trailing;
        if !prefix.ends_with('\n') {
            prefix.push('\n');
        }
        // The one blank line Escadre writes above its table.
        prefix.push('\n');
        if let Some(entry) = trust_entry(&mut doc, workspace) {
            entry.decor_mut().set_prefix(prefix);
            doc.set_trailing("");
        }
    }
    Ok(keep_final_newline(text, doc.to_string()))
}

/// `text` without Escadre's `trust_level = "trusted"` in `[projects."<W>"]`: unchanged when it has
/// none, `None` when nothing else is left. The table goes only when nothing of yours is left in
/// it, and the lines above its header (beyond Escadre's blank line) stay where they were. A
/// `[projects]` header you wrote stays.
fn remove_trust_table(text: &str, workspace: &str, shown: &str) -> Result<Option<String>> {
    let unchanged = Ok(Some(text.to_string()));
    let mut doc = editable(text, workspace, shown)?;
    if !trusted(&doc, workspace) {
        return unchanged;
    }
    let Some(entry) = trust_entry(&mut doc, workspace) else {
        return unchanged;
    };
    entry.remove("trust_level");
    if entry.is_empty() {
        let position = entry.position();
        let above = without_escadres_blank_line(raw_prefix(entry.decor())).to_string();
        if let Some(projects) = doc.get_mut("projects").and_then(Item::as_table_mut) {
            projects.remove(workspace);
            if projects.is_empty() && projects.is_implicit() {
                doc.remove("projects");
            }
        }
        if !above.is_empty() {
            put_back(&mut doc, position, &above);
        }
    }
    let rest = keep_final_newline(text, doc.to_string());
    Ok((!rest.trim().is_empty()).then_some(rest))
}

/// The `[projects."<W>"]` table, when it's a standard table.
fn trust_entry<'a>(doc: &'a mut DocumentMut, workspace: &str) -> Option<&'a mut Table> {
    doc.get_mut("projects")?
        .as_table_mut()?
        .get_mut(workspace)?
        .as_table_mut()
}

/// Whether `[projects."<W>"]` is the last table of `doc` once written.
fn is_last_table(doc: &DocumentMut, workspace: &str) -> bool {
    // A table added in memory has no position yet; written and parsed again, every table has its
    // place in the file.
    let Ok(mut written) = doc.to_string().parse::<DocumentMut>() else {
        return false;
    };
    let own = trust_entry(&mut written, workspace).and_then(|entry| entry.position());
    own.is_some() && own == positions(&mut written).into_iter().max()
}

/// Puts `text`, the lines above a table that's gone, in front of the table that followed it, or
/// at the end of the file when none did.
fn put_back(doc: &mut DocumentMut, after: Option<isize>, text: &str) {
    let next = positions(doc)
        .into_iter()
        .filter(|position| Some(*position) > after)
        .min();
    match next {
        Some(next) => each_table(doc.as_table_mut(), &mut |table| {
            if table.position() == Some(next) {
                let prefix = format!("{text}{}", raw_prefix(table.decor()));
                table.decor_mut().set_prefix(prefix);
            }
        }),
        None => {
            let trailing = format!("{text}{}", raw(doc.trailing()));
            doc.set_trailing(trailing);
        }
    }
}

/// Where each table with a header sits in the file, as parsed: one position per header, in file
/// order (implicit and dotted tables have none).
fn positions(doc: &mut DocumentMut) -> Vec<isize> {
    let mut found = Vec::new();
    each_table(doc.as_table_mut(), &mut |table| {
        found.extend(table.position())
    });
    found
}

/// Calls `f` on every table nested in `table`, arrays of tables included.
fn each_table(table: &mut Table, f: &mut dyn FnMut(&mut Table)) {
    for (_, item) in table.iter_mut() {
        match item {
            Item::Table(child) => {
                f(child);
                each_table(child, f);
            }
            Item::ArrayOfTables(array) => {
                for child in array.iter_mut() {
                    f(child);
                    each_table(child, f);
                }
            }
            _ => {}
        }
    }
}

/// A table's prefix without the blank line right above its header, the one Escadre writes.
fn without_escadres_blank_line(prefix: &str) -> &str {
    if prefix == "\n" || prefix.ends_with("\n\n") {
        &prefix[..prefix.len() - 1]
    } else {
        prefix
    }
}

/// The text before a table's header, as parsed.
fn raw_prefix(decor: &Decor) -> &str {
    decor.prefix().map_or("", raw)
}

/// `text` as written. A parsed `DocumentMut` holds explicit text, never spans into its source.
fn raw(text: &RawString) -> &str {
    text.as_str().unwrap_or_default()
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
fn normalize_path(path: &str) -> String {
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

/// `codex/relative-home` when `CODEX_HOME` is set to a path that isn't absolute, read from the
/// variable as set (so `/` is absolute).
pub(crate) fn relative_home(env: &BTreeMap<String, String>) -> Option<Diagnostic> {
    let dir = env
        .get("CODEX_HOME")
        .filter(|dir| !dir.is_empty() && !dir.starts_with('/'))?;
    Some(
        Diagnostic::error(
            "codex/relative-home",
            format!("CODEX_HOME should be an absolute path (found {dir})"),
        )
        .with_fix("set CODEX_HOME to an absolute path, or unset it"),
    )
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_lines_and_columns_as_toml_edit_does() {
        for text in [
            "a = 1 x\n",
            "a = 1\nb = \"réviseur\" x\n",
            "[t]\n\u{1F600} = 1\n",
            "a = [\n  1,\n",
            "a = \"unterminated",
        ] {
            let error = text.parse::<DocumentMut>().unwrap_err();
            let (line, column) = line_and_column(text, error.span().unwrap().start);
            let expected = format!("TOML parse error at line {line}, column {column}\n");
            assert!(
                error.to_string().starts_with(&expected),
                "{text:?}: {error}"
            );
        }
    }
}
