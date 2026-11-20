//! What Pi can enforce of an agent's rights (M8 spec §7.4): it never asks, it turns a built-in
//! tool off only in the settings it skips until you trust the workspace, and it turns MCP
//! servers and their tools off in `.pi/mcp.json`, next to their definitions. Anything else is a
//! `check` error.

use escadre_provider::kit::diagnostics::{
    ToolDefault, agent_path, shell_bypass, unlisted, unlisted_off,
};
use escadre_provider::kit::rights::{self, Level, level, text};
use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, Right, Rights};

/// The `defaultTools` entries each built-in Pi can allow writes, in the order `shell`,
/// `files.read`, `files.write`.
pub const ENTRIES: [(BuiltinRight, &[&str]); 3] = [
    (BuiltinRight::Shell, &["+bash"]),
    (BuiltinRight::FilesRead, &["+read"]),
    (BuiltinRight::FilesWrite, &["+edit", "+write"]),
];

/// The `defaultTools` entries of the allowed built-ins, in [`ENTRIES`] order. Only `+name`
/// entries, which add to the tools Pi would load anyway.
pub fn default_tools(rights: &Rights) -> Vec<&'static str> {
    ENTRIES
        .into_iter()
        .filter(|(right, _)| level(rights, &Right::Builtin(*right)) == Level::Allow)
        .flat_map(|(_, entries)| entries.iter().copied())
        .collect()
}

/// How a server's tools reach the model.
pub struct Exposure {
    /// `"enabled": false`: Pi keeps the entry without connecting to it.
    pub off: bool,
    /// `"exposure": "hidden"`: only the tools `tools` sets to `codemode` are reachable.
    pub hidden: bool,
    /// `toolExposure`, in rights order.
    pub tools: Vec<(String, &'static str)>,
}

/// What the rights on `server` and its tools write: an allowed `<tool>.*` keeps the server; any
/// other level turns it off, or hides it when some of its tools are allowed, which brings those
/// back to `codemode`. A per-tool right that isn't allowed is `hidden`.
pub fn exposure(rights: &Rights, server: &str) -> Exposure {
    let own = |list: &[Right]| -> Vec<String> {
        list.iter()
            .filter_map(|right| match right {
                Right::Mcp { tool, name } if tool == server && name != "*" => Some(name.clone()),
                _ => None,
            })
            .collect()
    };
    let all = Right::Mcp {
        tool: server.into(),
        name: "*".into(),
    };
    let kept = level(rights, &all) == Level::Allow;
    let allowed = own(&rights.allow);
    let hidden = !kept && !allowed.is_empty();
    let mut tools = Vec::new();
    if hidden {
        tools.extend(allowed.into_iter().map(|name| (name, "codemode")));
    }
    let refused = own(&rights.ask).into_iter().chain(own(&rights.deny));
    tools.extend(refused.map(|name| (name, "hidden")));
    Exposure {
        off: !kept && !hidden,
        hidden,
        tools,
    }
}

fn error(code: &str, message: String, fix: String, agent: &str, list: &str) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_agent(agent)
        .with_path(agent_path(agent, &["rights", list]))
}

/// §7.7's rights rows, in rights order (allow, ask, deny), then the unlisted rights, then the
/// shell bypass.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    use BuiltinRight::{FilesRead, FilesWrite, Shell, WebFetch, WebSearch};
    let name = agent.name.as_str();
    let rights = &agent.rights;
    let mut found = Vec::new();
    for right in &rights.allow {
        if matches!(right, Right::Builtin(WebFetch | WebSearch)) {
            let r = text(right);
            found.push(error(
                "pi/no-tool",
                format!("pi has no built-in tool for {r}"),
                format!("remove {r} from allow, or give {name} an MCP server that does it"),
                name,
                "allow",
            ));
        }
    }
    for right in &rights.ask {
        let r = text(right);
        found.push(error(
            "pi/cant-ask",
            format!("pi never asks before a tool runs, so it can't ask before {r}"),
            format!("move {r} to allow, or remove it"),
            name,
            "ask",
        ));
    }
    for right in &rights.deny {
        if matches!(right, Right::Builtin(Shell | FilesRead | FilesWrite)) {
            found.push(error(
                "pi/cant-deny",
                format!(
                    "pi turns tools off only in .pi/settings.json, which it skips until you trust the workspace, so escadre can't deny {} on pi",
                    text(right)
                ),
                format!("remove it from deny, or move {name} to a provider that can deny it"),
                name,
                "deny",
            ));
        }
    }
    let (servers, builtins): (Vec<Right>, Vec<Right>) = rights::unlisted(agent)
        .into_iter()
        .partition(|right| matches!(right, Right::Mcp { .. }));
    for right in &builtins {
        if matches!(right, Right::Builtin(Shell | FilesWrite)) {
            let fix = format!(
                "add {} to allow, or move {name} to a provider that can ask before it",
                text(right)
            );
            found.push(unlisted(
                "pi",
                name,
                right,
                ToolDefault::RunsWithoutAsking,
                &fix,
            ));
        }
    }
    if !servers.is_empty() {
        found.push(unlisted_off("pi", name, &servers));
    }
    // Pi can't deny or ask before shell, so shell commands get around every web deny. Its other
    // rules that shell could get around are already errors above.
    let web: Vec<Right> = [WebFetch, WebSearch]
        .into_iter()
        .map(Right::Builtin)
        .filter(|right| level(rights, right) == Level::Deny)
        .collect();
    if !web.is_empty() {
        let fix = format!("move {name} to a provider that can deny shell or ask before it");
        found.push(shell_bypass("pi", name, &web, &fix));
    }
    found
}
