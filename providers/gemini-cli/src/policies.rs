//! User, admin and workspace policy files (M8 spec §4.8, `gemini-cli/policies`). Policies rank
//! above every setting Escadre writes, so a rule that allows edits, or the tools of a server the
//! agent denies one on, can undo the agent's rights. A file that doesn't parse could hold such a
//! rule.

use escadre_provider::kit::paths::join;
use escadre_provider::kit::rights::text;
use escadre_provider::kit::toml_write::position;
use escadre_provider::{EntryKind, FileSystem, Result, Right};
use toml_edit::{DocumentMut, Item, TableLike};

/// What the agent's rights rely on.
pub struct Reliance<'a> {
    /// `files.write` isn't allowed, so its `default` mode asks before edits.
    pub asking: bool,
    /// The MCP rights the agent denies, in rights order.
    pub denies: Vec<&'a Right>,
}

impl Reliance<'_> {
    /// Whether a policy or an extension could undo anything.
    pub fn any(&self) -> bool {
        self.asking || !self.denies.is_empty()
    }

    /// The denied rights on the servers `covers` accepts, as `escadre.yaml` writes them.
    fn denied(&self, covers: impl Fn(&str) -> bool) -> String {
        self.denies
            .iter()
            .filter(|right| matches!(right, Right::Mcp { tool, .. } if covers(tool)))
            .map(|right| text(right))
            .collect::<Vec<_>>()
            .join(", ")
    }
}

/// What an allowing rule covers besides edits.
#[derive(Debug, PartialEq, Eq)]
pub enum Target {
    /// No `mcpName`, and a `toolName` that's missing or is `*`.
    EveryTool,
    /// No `mcpName`, and a `toolName` with a `*` among other text (`write_*`), not `mcp_…`.
    Wildcard,
    /// No `mcpName`, and a `toolName` starting with `mcp_`, whose server can't be split off.
    McpNames,
    /// `mcpName = "*"`.
    EveryServer,
    /// `mcpName` naming this server, as the policy file writes it.
    Server(String),
}

/// What one allowing rule, or a file that doesn't parse, can undo.
#[derive(Debug, PartialEq, Eq)]
pub enum Finding {
    /// Allows `tool` (`write_file`, `replace`, `every tool` or `the tools a wildcard matches`)
    /// while the agent relies on asking before edits; `also_denies` when the rule covers the
    /// tools it denies too.
    Edits { tool: String, also_denies: bool },
    /// Allows `target`, which covers the denied `rights`.
    Tools { target: Target, rights: String },
    /// Doesn't parse at this 1-based line and column.
    Unreadable { line: usize, column: usize },
    /// Can't be read at all.
    Unopened,
}

/// The policy files Gemini CLI loads from `path`: the `.toml` files directly in it when it's a
/// directory, else `path` itself when its name ends in `.toml`. Whether each exists is up to
/// the caller's `read`.
pub fn files(fs: &dyn FileSystem, path: &str) -> Result<Vec<String>> {
    Ok(match fs.entries(path)? {
        Some(entries) => entries
            .into_iter()
            .filter(|e| matches!(e.kind, EntryKind::File | EntryKind::Symlink))
            .filter(|e| e.name.ends_with(".toml"))
            .map(|e| join(path, &e.name))
            .collect(),
        None if path.ends_with(".toml") => vec![path.to_string()],
        None => Vec::new(),
    })
}

/// What the policy file `text` holds that can undo what the agent relies on, rule by rule in
/// file order, each finding once. Never quotes the parser's message, which holds file text.
pub fn check(text: &str, reliance: &Reliance) -> Vec<Finding> {
    let doc: DocumentMut = match text.parse() {
        Ok(doc) => doc,
        Err(e) => {
            let (line, column) = position(text, e.span().map_or(0, |span| span.start));
            return vec![Finding::Unreadable { line, column }];
        }
    };
    let mut found = Vec::new();
    for rule in rules(&doc) {
        for finding in findings(rule, reliance) {
            if !found.contains(&finding) {
                found.push(finding);
            }
        }
    }
    found
}

/// The `[[rule]]` tables, or the inline tables of a `rule = [...]` array.
fn rules(doc: &DocumentMut) -> Vec<&dyn TableLike> {
    match doc.get("rule") {
        Some(Item::ArrayOfTables(tables)) => tables.iter().map(|t| t as &dyn TableLike).collect(),
        Some(item) => item
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|value| value.as_inline_table())
            .map(|t| t as &dyn TableLike)
            .collect(),
        None => Vec::new(),
    }
}

/// An allowing rule's findings. A rule with an `mcpName` covers that server's tools only (`*`:
/// every server's). One without covers the tools its `toolName` names: every tool when it's
/// missing or a name holds `*`, and every MCP server's tools for a name starting with `mcp_`, a
/// qualified MCP tool name whose server part can't be split off, since server names can hold
/// `_` (DECISIONS 98 (a)). Both fail closed. Rows name a partial wildcard (`write_*`) and an
/// `mcp_` name as such, not as every tool (Task 6 re-review m1).
fn findings(rule: &dyn TableLike, reliance: &Reliance) -> Vec<Finding> {
    if rule.get("decision").and_then(Item::as_str) != Some("allow") {
        return Vec::new();
    }
    let tools = |target: Target, rights: String| {
        (!rights.is_empty()).then_some(Finding::Tools { target, rights })
    };
    if let Some(server) = rule.get("mcpName").and_then(Item::as_str) {
        let rights = reliance.denied(|tool| server == "*" || tool == server);
        let target = match server {
            "*" => Target::EveryServer,
            _ => Target::Server(server.to_string()),
        };
        return tools(target, rights).into_iter().collect();
    }
    let names: Option<Vec<&str>> = rule.get("toolName").map(|item| match item.as_array() {
        Some(array) => array.iter().filter_map(|value| value.as_str()).collect(),
        None => item.as_str().into_iter().collect(),
    });
    let is_mcp = |name: &&str| name.starts_with("mcp_");
    let wildcard = names
        .as_ref()
        .is_none_or(|names| names.iter().any(|name| !is_mcp(name) && name.contains('*')));
    if wildcard {
        let every = names.as_ref().is_none_or(|names| names.contains(&"*"));
        let (tool, target) = match every {
            true => ("every tool", Target::EveryTool),
            false => ("the tools a wildcard matches", Target::Wildcard),
        };
        if reliance.asking {
            return vec![Finding::Edits {
                tool: tool.into(),
                also_denies: !reliance.denies.is_empty(),
            }];
        }
        return tools(target, reliance.denied(|_| true))
            .into_iter()
            .collect();
    }
    let names = names.unwrap_or_default();
    let edits = names
        .iter()
        .find(|name| reliance.asking && matches!(**name, "write_file" | "replace"))
        .map(|tool| Finding::Edits {
            tool: tool.to_string(),
            also_denies: false,
        });
    let servers = names
        .iter()
        .any(is_mcp)
        .then(|| tools(Target::McpNames, reliance.denied(|_| true)))
        .flatten();
    edits.into_iter().chain(servers).collect()
}
