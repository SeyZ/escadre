//! The agent's tools as `W/.cursor/mcp.json` (M8 spec §5.5). "Variables are resolved in
//! `command`, `args`, `env`, `url`, `headers`", so `${NAME}` becomes `${env:NAME}` wherever it
//! is, and no field of a tool is an error.

use escadre_provider::kit::grammar::references;
use escadre_provider::kit::rights::Level;
use escadre_provider::kit::workspace;
use escadre_provider::{AgentSpec, ToolSpec};
use serde_json::{Map, Value, json};

use crate::rights;

/// `{ "mcpServers": { ... } }` with every tool `<tool>.*` doesn't deny, in the agent's order;
/// `None` when no tool is kept. A denied server is left out, with its variables.
pub fn mcp_json(agent: &AgentSpec) -> Option<String> {
    let servers: Map<String, Value> = agent
        .tools
        .iter()
        .filter(|tool| rights::server_level(&agent.rights, tool.name()) != Level::Deny)
        .map(|tool| (tool.name().to_string(), server(tool)))
        .collect();
    if servers.is_empty() {
        return None;
    }
    Some(workspace::json(&json!({ "mcpServers": servers })))
}

/// stdio: `type`, `command`, `args` and `env` when not empty. http: `url`, `headers` when not
/// empty, with no `type`, as the docs' remote example has it. `envFile` and `auth` are never
/// written.
fn server(tool: &ToolSpec) -> Value {
    let mut out = Map::new();
    match tool {
        ToolSpec::Stdio {
            command, args, env, ..
        } => {
            out.insert("type".into(), "stdio".into());
            out.insert("command".into(), reference(command).into());
            if !args.is_empty() {
                let args = args.iter().map(|arg| Value::from(reference(arg)));
                out.insert("args".into(), args.collect());
            }
            if !env.is_empty() {
                out.insert("env".into(), object(env));
            }
        }
        ToolSpec::Http { url, headers, .. } => {
            out.insert("url".into(), reference(url).into());
            if !headers.is_empty() {
                out.insert("headers".into(), object(headers));
            }
        }
    }
    Value::Object(out)
}

/// `env` or `headers`, in their order, each value with its references.
fn object<'a>(pairs: impl IntoIterator<Item = (&'a String, &'a String)>) -> Value {
    pairs
        .into_iter()
        .map(|(key, value)| (key.clone(), Value::from(reference(value))))
        .collect::<Map<String, Value>>()
        .into()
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
