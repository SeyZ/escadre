//! The Kimi agent file, `W/.kimi-code/agents/<name>.md` (M8 spec §8.3): front matter with the
//! agent's name and tool lists, then its role as the system prompt.

use escadre_provider::AgentSpec;

use crate::rights::Lists;

/// The `description` Kimi requires.
pub(crate) const DESCRIPTION: &str = "Managed by Escadre. Edit escadre.yaml instead.";

/// The agent file's label: `.kimi-code/agents/<name>.md`.
pub(crate) fn label(name: &str) -> String {
    format!(".kimi-code/agents/{name}.md")
}

/// `name`, `description`, `tools`, `disallowedTools` and `subagents: []` in that order, a blank
/// line, then the role ending with exactly one `\n`.
pub(crate) fn render(agent: &AgentSpec, lists: &Lists) -> String {
    format!(
        "---\nname: {}\ndescription: \"{DESCRIPTION}\"\ntools: {}\ndisallowedTools: {}\nsubagents: []\n---\n\n{}\n",
        name(&agent.name),
        flow(&lists.tools),
        flow(&lists.disallowed),
        agent.role.trim_end_matches('\n')
    )
}

/// The agent's name as a YAML scalar: plain, or double-quoted when YAML would read the plain
/// word as a boolean or a null (`true`, `no`, `null`, ...), so Kimi always reads a string.
pub(crate) fn name(name: &str) -> String {
    const NOT_STRINGS: [&str; 9] = ["null", "true", "false", "yes", "no", "on", "off", "y", "n"];
    match NOT_STRINGS.contains(&name) {
        true => format!("\"{name}\""),
        false => name.to_string(),
    }
}

/// A flow list of double-quoted strings, `[]` when empty.
pub(crate) fn flow(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|item| quote(item)).collect();
    format!("[{}]", quoted.join(", "))
}

/// `text` as a double-quoted YAML string: its JSON form, which escapes what YAML needs escaped.
/// Tool names and patterns hold only letters, digits, `-`, `_` and `*`, so they're written as
/// they are.
pub(crate) fn quote(text: &str) -> String {
    serde_json::Value::from(text).to_string()
}

/// Whether Kimi accepts `name` as an agent name: `/^[a-z0-9]+(?:-[a-z0-9]+)*$/`.
pub(crate) fn is_kimi_name(name: &str) -> bool {
    name.split('-').all(|part| {
        !part.is_empty()
            && part
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    })
}
