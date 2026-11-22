//! What Grok Build can enforce of an agent's rights (M8 spec §9.4), as `[permission]` rules. Only
//! `MCPTool` rules are verified. Bare `Bash` and `Edit` allows are derived forms, so they warn;
//! allowing `files.read` or `web.search` needs no rule; any other listed built-in is a `check`
//! error, and nothing is written for it.

use escadre_provider::kit::diagnostics::{self, ToolDefault, agent_path};
use escadre_provider::kit::rights::{Level, level};
use escadre_provider::kit::toml_write::Value;
use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, Right, Rights};

use crate::NAME;

/// The keys of `[permission]`: `allow`, `ask` and `deny`, each only when it holds a rule. In
/// each, the built-ins (`Bash`, then `Edit`), then the MCP rules in rights order.
pub fn permission(rights: &Rights) -> Vec<(String, Value)> {
    let bare = [
        (BuiltinRight::Shell, "Bash"),
        (BuiltinRight::FilesWrite, "Edit"),
    ]
    .into_iter()
    .filter(|(right, _)| rights.allow.contains(&Right::Builtin(*right)))
    .map(|(_, rule)| rule.to_string());
    let lists: [(&str, Vec<String>); 3] = [
        ("allow", bare.chain(mcp(&rights.allow)).collect()),
        ("ask", mcp(&rights.ask).collect()),
        ("deny", mcp(&rights.deny).collect()),
    ];
    lists
        .into_iter()
        .filter(|(_, rules)| !rules.is_empty())
        .map(|(key, rules)| (key.to_string(), Value::List(rules)))
        .collect()
}

/// `MCPTool(<tool>__<name>)` for each MCP right of `list`, in its order (`*` stays `*`).
fn mcp(list: &[Right]) -> impl Iterator<Item = String> + '_ {
    list.iter().filter_map(|right| match right {
        Right::Mcp { tool, name } => Some(format!("MCPTool({tool}__{name})")),
        Right::Builtin(_) => None,
    })
}

/// The rights Grok Build can't enforce as written, list by list (allow, ask, deny) in their
/// order, then an unlisted `web.search`.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let rights = &agent.rights;
    let mut found = Vec::new();
    for (list, at) in [
        (&rights.allow, Level::Allow),
        (&rights.ask, Level::Ask),
        (&rights.deny, Level::Deny),
    ] {
        for right in list {
            found.extend(match right {
                Right::Builtin(builtin) => builtin_problem(name, *builtin, at),
                Right::Mcp { .. } => override_problem(name, rights, right, at),
            });
        }
    }
    let search = Right::Builtin(BuiltinRight::WebSearch);
    if level(rights, &search) == Level::Unlisted {
        found.push(diagnostics::unlisted(
            NAME,
            name,
            &search,
            ToolDefault::RunsWithoutAsking,
            &format!("add web.search to allow, or move {name} to a provider that can turn it off"),
        ));
    }
    found
}

/// §9.7's row for a built-in right at `at`.
fn builtin_problem(agent: &str, right: BuiltinRight, at: Level) -> Option<Diagnostic> {
    let r = right.as_str();
    let error = |code: &str, message: String, fix: String| {
        let list = at.list().unwrap_or_default();
        Diagnostic::error(format!("{NAME}/{code}"), message)
            .with_fix(fix)
            .with_agent(agent)
            .with_path(agent_path(agent, &["rights", list]))
    };
    let derived = |rule: &str| {
        diagnostics::experimental(
            NAME,
            agent,
            &format!("allowing {r} with a bare {rule} rule"),
            "check after apply that grok runs it without asking, or remove it from allow",
            agent_path(agent, &["rights", "allow"]),
        )
    };
    match (at, right) {
        (Level::Allow, BuiltinRight::Shell) => Some(derived("Bash")),
        (Level::Allow, BuiltinRight::FilesWrite) => Some(derived("Edit")),
        (Level::Allow, BuiltinRight::WebFetch) => Some(error(
            "cant-allow",
            format!("escadre can't allow {r} on grok-build yet"),
            "remove it from allow".into(),
        )),
        // Reads and web searches never prompt, so allowing them needs no rule.
        (Level::Allow, _) | (Level::Unlisted, _) => None,
        (Level::Ask, _) => {
            let fix = match right {
                BuiltinRight::Shell | BuiltinRight::FilesWrite => {
                    "remove it from ask; grok-build then asks on its own".into()
                }
                BuiltinRight::FilesRead | BuiltinRight::WebFetch => "remove it from ask".into(),
                BuiltinRight::WebSearch => format!(
                    "move web.search to allow, or move {agent} to a provider that can ask before it"
                ),
            };
            Some(error(
                "cant-ask",
                format!("escadre can't make grok-build ask before {r} yet"),
                fix,
            ))
        }
        (Level::Deny, _) => {
            let fix = match right {
                BuiltinRight::WebSearch => {
                    format!("move {agent} to a provider that can turn web.search off")
                }
                _ => format!("remove it from deny, or move {agent} to a provider that can deny it"),
            };
            Some(error(
                "cant-deny",
                format!("escadre can't deny {r} on grok-build yet"),
                fix,
            ))
        }
    }
}

/// `grok-build/tool-override` for a per-tool right less strict than its server's `<tool>.*`:
/// the strictest rule wins, so it can't be written.
fn override_problem(agent: &str, rights: &Rights, right: &Right, at: Level) -> Option<Diagnostic> {
    let Right::Mcp { tool, name } = right else {
        return None;
    };
    let server = server_level(rights, tool);
    (name != "*" && at < server).then(|| diagnostics::tool_override(NAME, agent, right, at, server))
}

/// The level of `<tool>.*`.
pub fn server_level(rights: &Rights, tool: &str) -> Level {
    let all = Right::Mcp {
        tool: tool.into(),
        name: "*".into(),
    };
    level(rights, &all)
}
