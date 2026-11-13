//! How rights land on Hermes (M5 spec §5): built-ins turn whole toolsets off on every platform,
//! and `<tool>.*` leaves a server out of `mcp_servers`.

use escadre_provider::{AgentSpec, BuiltinRight, Right, ToolSpec};

/// Toolsets of the `cli` platform, in Hermes's documented order (CONFIG L1570-1611).
const CLI: [&str; 9] = [
    "terminal",
    "file",
    "web",
    "browser",
    "vision",
    "image_gen",
    "skills",
    "todo",
    "cronjob",
];
/// The documented members of `hermes-telegram`, assumed the same for the other messaging
/// platforms of the verified example.
const MESSAGING: [&str; 11] = [
    "terminal",
    "file",
    "web",
    "vision",
    "image_gen",
    "tts",
    "browser",
    "skills",
    "todo",
    "cronjob",
    "send_message",
];
/// The platforms of the verified `platform_toolsets` example (CONFIG L1479-1488), `cli` first.
const MESSAGING_PLATFORMS: [&str; 5] = ["telegram", "discord", "whatsapp", "slack", "signal"];

pub fn denied(agent: &AgentSpec, right: BuiltinRight) -> bool {
    agent.rights.deny.contains(&Right::Builtin(right))
}

/// The toolsets the agent's denies turn off, in the order they're checked: `terminal` for
/// `shell`, `file` for both file rights, `web` and `browser` for both web rights.
pub fn toolsets_off(agent: &AgentSpec) -> Vec<&'static str> {
    let mut off = Vec::new();
    if denied(agent, BuiltinRight::Shell) {
        off.push("terminal");
    }
    if denied(agent, BuiltinRight::FilesRead) && denied(agent, BuiltinRight::FilesWrite) {
        off.push("file");
    }
    if denied(agent, BuiltinRight::WebFetch) && denied(agent, BuiltinRight::WebSearch) {
        off.extend(["web", "browser"]);
    }
    off
}

/// Every platform of the verified example with its toolsets minus `off`, in that order.
pub fn platform_toolsets(off: &[&str]) -> Vec<(&'static str, Vec<&'static str>)> {
    let keep = |sets: &[&'static str]| sets.iter().copied().filter(|s| !off.contains(s)).collect();
    let mut platforms = vec![("cli", keep(&CLI))];
    platforms.extend(MESSAGING_PLATFORMS.map(|p| (p, keep(&MESSAGING))));
    platforms
}

/// The tools Hermes gets, in agent order: those whose `<tool>.*` isn't denied.
pub fn kept_tools(agent: &AgentSpec) -> impl Iterator<Item = &ToolSpec> {
    agent.tools.iter().filter(|tool| {
        !agent.rights.deny.iter().any(|right| {
            matches!(right, Right::Mcp { tool: t, name } if t == tool.name() && name == "*")
        })
    })
}

/// The variables Escadre writes into `config.yaml`: each `${NAME}` of the kept tools' `env` and
/// `headers` values, in agent and map order, repeats included.
pub fn tool_variables(agent: &AgentSpec) -> impl Iterator<Item = &str> {
    kept_tools(agent).flat_map(|tool| {
        let values: Vec<&String> = match tool {
            ToolSpec::Stdio { env, .. } => env.values().collect(),
            ToolSpec::Http { headers, .. } => headers.values().collect(),
        };
        values.into_iter().flat_map(|v| variables(v))
    })
}

/// The variable names in `value`, in order: every `${NAME}`.
pub fn variables(value: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        names.push(&after[..end]);
        rest = &after[end + 1..];
    }
    names
}
