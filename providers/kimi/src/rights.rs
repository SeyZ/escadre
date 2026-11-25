//! What Kimi can enforce of an agent's rights (M8 spec §8.4): a right is a tool the agent file's
//! `tools` allowlist names or its `disallowedTools` removes. Kimi never activates a removed tool,
//! whatever mode you start it in. It can't be made to ask, and every unlisted right but
//! `files.read` is removed.

use escadre_provider::kit::diagnostics::{agent_path, experimental, shell_bypass};
use escadre_provider::kit::rights::{Level, bypassed, level, text};
use escadre_provider::{AgentSpec, BuiltinRight, Diagnostic, Right, Rights, ToolSpec};

/// Kimi's built-in tools for a built-in right, in §8.4's order.
pub(crate) fn builtin_tools(right: BuiltinRight) -> &'static [&'static str] {
    match right {
        BuiltinRight::Shell => &["Bash"],
        BuiltinRight::FilesRead => &["Read", "Grep", "Glob", "ReadMediaFile"],
        BuiltinRight::FilesWrite => &["Write", "Edit"],
        BuiltinRight::WebFetch => &["FetchURL"],
        BuiltinRight::WebSearch => &["WebSearch"],
    }
}

/// The agent file's two lists.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Lists {
    /// `tools`: the allowlist.
    pub tools: Vec<String>,
    /// `disallowedTools`: what Kimi removes after the allowlist.
    pub disallowed: Vec<String>,
}

/// `mcp__` + server + `__` + tool, each part with every run of characters other than letters and
/// digits written as `*`, so it matches whatever Kimi replaces them with. `*` stays `*`.
pub(crate) fn deny_pattern(tool: &str, name: &str) -> String {
    let part = |text: &str| {
        let mut out = String::new();
        for c in text.chars() {
            if c.is_ascii_alphanumeric() {
                out.push(c);
            } else if !out.ends_with('*') {
                out.push('*');
            }
        }
        out
    };
    format!("mcp__{}__{}", part(tool), part(name))
}

/// `mcp__` + server + `__` + tool, as `escadre.yaml` writes them (DECISIONS 113). M1's tool
/// names and MCP tool names hold no picomatch metacharacter, so the pattern matches only the name
/// Kimi gives when it keeps every character; a name Kimi rewrites stays off, which only narrows.
pub(crate) fn allow_pattern(tool: &str, name: &str) -> String {
    format!("mcp__{tool}__{name}")
}

fn server(tool: &str) -> Right {
    Right::Mcp {
        tool: tool.into(),
        name: "*".into(),
    }
}

/// The tools of `tool` that `rights` allows one by one, in rights order.
fn allowed_tools<'a>(rights: &'a Rights, tool: &'a str) -> impl Iterator<Item = &'a str> {
    rights.allow.iter().filter_map(move |right| match right {
        Right::Mcp { tool: t, name } if t == tool && name != "*" => Some(name.as_str()),
        _ => None,
    })
}

/// Whether `.kimi-code/mcp.json` starts `tool`'s server: its `<tool>.*` is allowed, or one of its
/// tools is.
pub(crate) fn written(rights: &Rights, tool: &str) -> bool {
    level(rights, &server(tool)) == Level::Allow || allowed_tools(rights, tool).next().is_some()
}

/// The MCP rights whose allow pattern goes in `tools`, as `(tool, name)`: for each tool in agent
/// order, `<tool>.*` when it's allowed, else its allowed tools in rights order.
fn allowed_mcp(agent: &AgentSpec) -> Vec<(&str, &str)> {
    let rights = &agent.rights;
    let mut found = Vec::new();
    for tool in agent.tools.iter().map(ToolSpec::name) {
        if level(rights, &server(tool)) == Level::Allow {
            found.push((tool, "*"));
        } else {
            found.extend(allowed_tools(rights, tool).map(|name| (tool, name)));
        }
    }
    found
}

/// Whether Kimi keeps a built-in right's tools: allowed, or `files.read` unlisted. An asked right
/// is an error (`kimi/cant-ask`) and renders removed, which only narrows.
fn kept(rights: &Rights, right: BuiltinRight) -> bool {
    match level(rights, &Right::Builtin(right)) {
        Level::Allow => true,
        Level::Unlisted => right == BuiltinRight::FilesRead,
        Level::Ask | Level::Deny => false,
    }
}

/// `tools`: the kept built-ins in §8.4's order, then each tool's allow patterns in agent order.
/// `disallowedTools`: the removed built-ins in the same order, then the deny pattern of each
/// asked or denied MCP right in rights order, then `mcp__<server>__*` for each unlisted server in
/// agent order. A server-wide deny is left out when one of its tools is allowed, since it would
/// remove that tool too. Each pattern once.
pub(crate) fn lists(agent: &AgentSpec) -> Lists {
    let rights = &agent.rights;
    let mut lists = Lists::default();
    for right in BuiltinRight::ALL {
        let list = if kept(rights, right) {
            &mut lists.tools
        } else {
            &mut lists.disallowed
        };
        list.extend(builtin_tools(right).iter().map(|name| name.to_string()));
    }
    for (tool, name) in allowed_mcp(agent) {
        push_once(&mut lists.tools, allow_pattern(tool, name));
    }
    let listed = rights
        .ask
        .iter()
        .chain(&rights.deny)
        .filter_map(|right| match right {
            Right::Mcp { tool, name } => Some((tool.as_str(), name.as_str())),
            Right::Builtin(_) => None,
        });
    let unlisted = agent
        .tools
        .iter()
        .map(ToolSpec::name)
        .filter(|tool| level(rights, &server(tool)) == Level::Unlisted)
        .map(|tool| (tool, "*"));
    for (tool, name) in listed.chain(unlisted) {
        if name == "*" && allowed_tools(rights, tool).next().is_some() {
            continue;
        }
        push_once(&mut lists.disallowed, deny_pattern(tool, name));
    }
    lists
}

fn push_once(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

/// `kimi/cant-ask` for each asked right, in ask order.
pub(crate) fn cant_ask(agent: &AgentSpec) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    agent
        .rights
        .ask
        .iter()
        .map(|right| {
            let right = text(right);
            Diagnostic::error(
                "kimi/cant-ask",
                format!("escadre can't make kimi ask before {right} yet"),
            )
            .with_fix(format!(
                "move {right} to allow (kimi's default mode still asks before it, unless you start kimi with --yolo or --auto) or to deny"
            ))
            .with_agent(name)
            .with_path(agent_path(name, &["rights", "ask"]))
        })
        .collect()
}

/// The longest MCP tool name Kimi keeps whole: `qualifyMcpToolName` shortens a longer
/// `mcp__<server>__<tool>` to its head and a hash (`mcpCore/tool-naming.ts`, the lines the note
/// leaves out, M8 spec §14 "To verify"), which no deny pattern can match.
const MAX_QUALIFIED: usize = 64;

/// `kimi/long-tool-name` for each denied tool whose qualified name may be longer than
/// [`MAX_QUALIFIED`] while its server is allowed as a whole, in deny order: `mcp__<server>__*`
/// in `tools` would then keep the shortened tool, so the deny could fail to hold. The length is
/// counted before Kimi replaces characters, which can only shorten a name, so this fails
/// closed. Under a server that isn't allowed, the tool is off anyway: no allow pattern names it.
pub(crate) fn long_denies(agent: &AgentSpec) -> Vec<Diagnostic> {
    let rights = &agent.rights;
    let name = agent.name.as_str();
    rights
        .deny
        .iter()
        .filter_map(|right| match right {
            Right::Mcp {
                tool,
                name: tool_name,
            } if tool_name != "*" => {
                let qualified = format!("mcp__{tool}__{tool_name}").len();
                (qualified > MAX_QUALIFIED).then_some((tool.as_str(), right))
            }
            _ => None,
        })
        .filter(|(tool, _)| level(rights, &server(tool)) == Level::Allow)
        .map(|(tool, right)| {
            Diagnostic::error(
                "kimi/long-tool-name",
                format!(
                    "kimi shortens MCP tool names longer than {MAX_QUALIFIED} characters, so it can't deny {} while {tool}.* is allowed",
                    text(right)
                ),
            )
            .with_fix(format!(
                "deny {tool}.* and allow the tools {name} needs one by one"
            ))
            .with_agent(name)
            .with_path(agent_path(name, &["rights", "deny"]))
        })
        .collect()
}

/// `kimi/shell-bypass` while `shell` is allowed and a right it can get around is asked or denied.
/// An unlisted `shell` is removed, so it bypasses nothing.
pub(crate) fn bypass(agent: &AgentSpec) -> Option<Diagnostic> {
    let rights = &agent.rights;
    let around = bypassed(rights);
    let shell = level(rights, &Right::Builtin(BuiltinRight::Shell));
    (shell == Level::Allow && !around.is_empty())
        .then(|| shell_bypass("kimi", &agent.name, &around, "deny shell"))
}

/// `kimi/experimental` for the allowed MCP rights whose names hold a character other than letters
/// and digits, which Kimi may rewrite so the allow pattern misses it, in the order `tools` lists
/// them.
pub(crate) fn odd_names(agent: &AgentSpec) -> Option<Diagnostic> {
    let odd = |text: &str| text != "*" && !text.chars().all(|c| c.is_ascii_alphanumeric());
    let named: Vec<String> = allowed_mcp(agent)
        .into_iter()
        .filter(|(tool, name)| odd(tool) || odd(name))
        .map(|(tool, name)| format!("{tool}.{name}"))
        .collect();
    if named.is_empty() {
        return None;
    }
    let mut warning = experimental(
        "kimi",
        &agent.name,
        "allowing MCP tools whose names hold characters other than letters and digits",
        "check after apply that kimi offers the tool",
        agent_path(&agent.name, &["rights", "allow"]),
    );
    warning
        .message
        .push_str(&format!(" ({})", named.join(", ")));
    Some(warning)
}
