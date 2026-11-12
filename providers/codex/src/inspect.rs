//! A read-only look at the host's Codex setup (M3 spec §3, `inspect`). It reads through `ctx.fs`
//! only and never runs `codex`. The trust-conflict check uses toml_edit; other detection is
//! line-based.

use escadre_provider::{AgentSpec, Diagnostic, ProviderContext, Result};
use toml_edit::{DocumentMut, Item};

use crate::{codex_home, tilde};

pub fn inspect(agent: &AgentSpec, ctx: &ProviderContext) -> Result<Vec<Diagnostic>> {
    let name = agent.name.as_str();
    let shown = |path: &str| tilde(path, &ctx.home);
    let on_agent = |d: Diagnostic| {
        d.with_agent(name)
            .with_path(vec!["agents".into(), name.into()])
    };
    let codex = codex_home(&ctx.home, &ctx.env);
    let mut found = Vec::new();

    let config = format!("{codex}/config.toml");
    let config_text = ctx.fs.read(&config)?;

    if let Some(workspace) = &agent.workspace {
        if let Some(ref text) = config_text {
            if let Ok(doc) = text.parse::<DocumentMut>() {
                if has_non_canonical_trust(&doc, workspace) {
                    found.push(on_agent(
                        Diagnostic::error(
                            "codex/trust-conflict",
                            format!(
                                "{} already has an entry for {}",
                                shown(&config),
                                shown(workspace)
                            ),
                        )
                        .with_fix(format!(
                            "remove that {} table, Escadre adds its own",
                            crate::toml::header(&["projects", workspace])
                        )),
                    ));
                }
            }
        }
    }

    if let Some(text) = config_text {
        let mut servers: Vec<String> = Vec::new();
        for table in user_tables(&text) {
            if let [first, server, ..] = table.as_slice() {
                if first == "mcp_servers" && !servers.contains(server) {
                    servers.push(server.clone());
                }
            }
        }
        if !servers.is_empty() {
            found.push(on_agent(
                Diagnostic::warning(
                    "codex/user-tools",
                    format!(
                        "your user config also loads MCP servers: {}",
                        servers.join(", ")
                    ),
                )
                .with_fix(format!(
                    "remove them from {}, or add them to escadre.yaml",
                    shown(&config)
                )),
            ));
        }
    }

    let rules = format!("{codex}/rules/default.rules");
    if ctx
        .fs
        .read(&rules)?
        .is_some_and(|text| text.contains("prefix_rule("))
    {
        found.push(on_agent(
            Diagnostic::warning(
                "codex/user-rules",
                format!("{} can let commands run outside the sandbox", shown(&rules)),
            )
            .with_fix("review its rules, or deny shell in escadre.yaml"),
        ));
    }

    // Codex reads the first of these that isn't blank.
    for file in ["AGENTS.override.md", "AGENTS.md"] {
        let path = format!("{codex}/{file}");
        if ctx
            .fs
            .read(&path)?
            .is_some_and(|text| !text.trim().is_empty())
        {
            found.push(on_agent(
                Diagnostic::warning(
                    "codex/user-instructions",
                    format!(
                        "{} adds instructions to every agent on this machine",
                        shown(&path)
                    ),
                )
                .with_fix("empty it, or move its content into a role file"),
            ));
            break;
        }
    }

    if let Some(workspace) = &agent.workspace {
        if ctx
            .fs
            .read(&format!("{workspace}/AGENTS.override.md"))?
            .is_some()
        {
            found.push(on_agent(
                Diagnostic::warning(
                    "codex/instructions-override",
                    "AGENTS.override.md replaces what Escadre writes in this workspace",
                )
                .with_fix("delete it"),
            ));
        }
    }
    Ok(found)
}

/// Whether the document has a trust entry for `workspace` that isn't the exact canonical form.
/// Returns `true` (conflict exists) when there's an entry that differs from what Escadre writes:
/// a standard table with only `trust_level = "trusted"` and no sub-tables.
fn has_non_canonical_trust(doc: &DocumentMut, workspace: &str) -> bool {
    let Some(projects) = doc.get("projects").and_then(Item::as_table) else {
        return false; // No projects table at all
    };

    // Check for sub-tables first: any key in projects starting with "workspace."
    for key in projects.iter().map(|(k, _)| k) {
        if let Some(rest) = key.strip_prefix(workspace) {
            if rest.starts_with('.') {
                // Sub-table like projects."W".sub exists
                return true;
            }
        }
    }

    let Some(entry_item) = projects.get(workspace) else {
        return false; // No entry for this workspace
    };
    let Some(entry) = entry_item.as_table() else {
        return true; // Entry exists but isn't a standard table (inline, dotted, etc.)
    };
    if entry.is_dotted() {
        return true; // Dotted table
    }

    // Check that it has exactly one key: trust_level = "trusted"
    let keys: Vec<_> = entry.iter().collect();
    if keys.len() != 1 {
        return true; // Extra keys or no keys
    }
    keys[0].0 != "trust_level" || keys[0].1.as_str() != Some("trusted")
}

/// The keys of every `[table]` header outside Escadre's blocks, in file order.
fn user_tables(text: &str) -> Vec<Vec<String>> {
    let mut inside = false;
    let mut tables = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("# BEGIN escadre:") {
            inside = true;
        } else if trimmed.starts_with("# END escadre:") {
            inside = false;
        } else if !inside {
            tables.extend(table_header(line));
        }
    }
    tables
}

/// The dotted key of a table header line (`^\s*\[(.+)\]\s*(#.*)?$`): `[projects."/w"] # x` gives
/// `["projects", "/w"]`. Bare, basic and literal keys; `None` for any other line.
fn table_header(line: &str) -> Option<Vec<String>> {
    let mut rest = line.trim_start().strip_prefix('[')?;
    let mut keys = Vec::new();
    loop {
        rest = rest.trim_start();
        let (key, after) = if let Some(quoted) = rest.strip_prefix('"') {
            basic_string(quoted)?
        } else if let Some(quoted) = rest.strip_prefix('\'') {
            let end = quoted.find('\'')?;
            (quoted[..end].to_string(), &quoted[end + 1..])
        } else {
            let end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-'))
                .unwrap_or(rest.len());
            if end == 0 {
                return None;
            }
            (rest[..end].to_string(), &rest[end..])
        };
        keys.push(key);
        rest = after.trim_start();
        if let Some(after) = rest.strip_prefix('.') {
            rest = after;
        } else {
            rest = rest.strip_prefix(']')?.trim_start();
            return (rest.is_empty() || rest.starts_with('#')).then_some(keys);
        }
    }
}

/// A TOML basic string's value and what follows its closing quote.
fn basic_string(text: &str) -> Option<(String, &str)> {
    let mut value = String::new();
    let mut chars = text.char_indices();
    while let Some((i, c)) = chars.next() {
        match c {
            '"' => return Some((value, &text[i + 1..])),
            '\\' => {
                let (_, escaped) = chars.next()?;
                match escaped {
                    '"' | '\\' => value.push(escaped),
                    'n' => value.push('\n'),
                    't' => value.push('\t'),
                    'r' => value.push('\r'),
                    'u' | 'U' => {
                        let len = if escaped == 'u' { 4 } else { 8 };
                        let hex: String = chars.by_ref().take(len).map(|(_, c)| c).collect();
                        value.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                    }
                    _ => return None,
                }
            }
            c => value.push(c),
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(line: &str) -> Option<Vec<String>> {
        table_header(line)
    }

    #[test]
    fn reads_table_headers_line_by_line() {
        let path = |keys: &[&str]| Some(keys.iter().map(|k| k.to_string()).collect::<Vec<_>>());
        assert_eq!(keys("[features]"), path(&["features"]));
        assert_eq!(
            keys("  [mcp_servers.github.tools.x]  # mine"),
            path(&["mcp_servers", "github", "tools", "x"])
        );
        assert_eq!(
            keys(r#"[projects."/home/me/my \"ws\" é"]"#),
            path(&["projects", "/home/me/my \"ws\" é"])
        );
        assert_eq!(keys("[ projects . '/w' ]"), path(&["projects", "/w"]));
        for not_a_header in [
            "model = \"o3\"",
            "# [projects.\"/w\"]",
            "[[profiles]]",
            "[projects.\"/w\"] trust_level = 1",
            "[]",
            "[projects.\"/w]",
        ] {
            assert_eq!(keys(not_a_header), None, "{not_a_header}");
        }
    }
}
