//! Role lines Gemini CLI would read as imports (M8 spec §4.6): it pulls in the file a line
//! `@file.md` names, so a line matching `^\s*@\S` is a warning.

use escadre_provider::kit::diagnostics::agent_path;
use escadre_provider::{AgentSpec, Diagnostic};

use crate::NAME;

/// `gemini-cli/role-import` for each such line, in order, numbered as lines of the role file.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let file = match agent.sources.role.as_str() {
        "" => format!("./roles/{}.md", agent.name),
        written => written.to_string(),
    };
    let first = agent.sources.role_line.max(1);
    agent
        .role
        .split('\n')
        .enumerate()
        .filter_map(|(i, line)| {
            let import = line.trim_start().strip_prefix('@')?;
            let target = import.split(char::is_whitespace).next()?;
            (!target.is_empty()).then(|| {
                Diagnostic::warning(
                    format!("{NAME}/role-import"),
                    format!(
                        "gemini-cli reads line {} of {file} as an import of {target}",
                        first + i
                    ),
                )
                .with_fix("reword that line if it isn't meant to pull in a file")
                .with_agent(&agent.name)
                .with_path(agent_path(&agent.name, &["role"]))
            })
        })
        .collect()
}
