//! The agent's tools as `W/.cursor/mcp.json` (M8 spec §5.5). "Variables are resolved in
//! `command`, `args`, `env`, `url`, `headers`", so `${NAME}` becomes `${env:NAME}` wherever it
//! is, and no field of a tool is an error.

use escadre_provider::kit::grammar::{is_variable_name, references};
use escadre_provider::kit::rights::Level;
use escadre_provider::kit::workspace;
use escadre_provider::{AgentSpec, ToolSpec};
use serde_json::{Map, Value, json};

use crate::model::Server;
use crate::rights;

/// `{ "mcpServers": { ... } }` with every tool `<tool>.*` doesn't deny, in the agent's order;
/// `None` when no tool is kept. A denied server is left out, with its variables.
pub fn mcp_json(agent: &AgentSpec) -> Option<String> {
    let servers: Map<String, Value> = agent
        .tools
        .iter()
        .filter(|tool| rights::server_level(&agent.rights, tool.name()) != Level::Deny)
        .map(|tool| (tool.name().to_string(), server(tool).to_json()))
        .collect();
    if servers.is_empty() {
        return None;
    }
    Some(workspace::json(&json!({ "mcpServers": servers })))
}

/// The tool as Cursor reads it, each value with its references. `envFile` and `auth` are never
/// written.
fn server(tool: &ToolSpec) -> Server {
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => Server::Stdio {
            command: reference(command),
            args: args.iter().map(|arg| reference(arg)).collect(),
            env: pairs(env),
        },
        ToolSpec::Http { url, headers, .. } => Server::Http {
            url: reference(url),
            headers: pairs(headers),
        },
    }
}

/// `env` or `headers`, in their order, each value with its references.
fn pairs<'a>(map: impl IntoIterator<Item = (&'a String, &'a String)>) -> Vec<(String, String)> {
    map.into_iter()
        .map(|(key, value)| (key.clone(), reference(value)))
        .collect()
}

/// `value` with each `${NAME}` written as Cursor's `${env:NAME}`. M1's grammar has already
/// rejected any `${...}` whose inside isn't a name, so Cursor's own variables can't appear; an
/// unclosed `${` stays as it is. The kit's `references` finds each closed `${...}` in order, and
/// each is the first `${` of what's left, so it's found there.
fn reference(value: &str) -> String {
    let mut out = String::new();
    let mut rest = value;
    for name in references(value) {
        let whole = format!("${{{name}}}");
        let Some(start) = rest.find(&whole) else {
            break;
        };
        out.push_str(&rest[..start]);
        out.push_str(&format!("${{env:{name}}}"));
        rest = &rest[start + whole.len()..];
    }
    out.push_str(rest);
    out
}

/// The inverse of [`reference`], for `import`: `value` with each `${env:NAME}` (an M1 variable
/// name) written as `${NAME}`, and every other closed `${...}` in it (`${workspaceFolder}`,
/// `${NAME}`, `${env:lower}`), which Escadre can't express, in order. An unclosed `${` stays as
/// it is.
pub(crate) fn unreference(value: &str) -> (String, Vec<String>) {
    let mut out = String::new();
    let mut other = Vec::new();
    let mut rest = value;
    for inner in references(value) {
        let whole = format!("${{{inner}}}");
        let Some(start) = rest.find(&whole) else {
            break;
        };
        out.push_str(&rest[..start]);
        match inner
            .strip_prefix("env:")
            .filter(|name| is_variable_name(name))
        {
            Some(name) => out.push_str(&format!("${{{name}}}")),
            None => {
                out.push_str(&whole);
                other.push(whole);
            }
        }
        rest = &rest[start + inner.len() + 3..];
    }
    out.push_str(rest);
    (out, other)
}
