//! The resolved values a provider writes into a tool's files.

use crate::kit::import::{NOT_SHOWN, looks_secret};
use crate::{AgentSpec, Diagnostic};

/// `<provider>/shared-value` for each of `variables` whose resolved value an earlier one has
/// (DECISIONS 55, 56). A provider that writes them all into one file can't have masking tell
/// them apart, so the host's copy would never match the placeholder render. Only `inspect` sees
/// values, so it runs there; placeholders are skipped, no value is ever reported, and a name
/// that looks like a secret is never quoted.
pub fn shared<'a>(
    provider: &str,
    agent: &AgentSpec,
    variables: impl IntoIterator<Item = &'a str>,
) -> Vec<Diagnostic> {
    let name = agent.name.as_str();
    let mut names: Vec<&str> = Vec::new();
    for variable in variables {
        if !names.contains(&variable) {
            names.push(variable);
        }
    }
    // Each value with the first variable holding it.
    let mut seen: Vec<(&str, &str)> = Vec::new();
    let mut found = Vec::new();
    for variable in names {
        let Some(value) = agent
            .vars
            .get(variable)
            .filter(|secret| !secret.is_placeholder())
            .map(|secret| secret.expose())
        else {
            continue;
        };
        match seen.iter().find(|(_, v)| *v == value) {
            Some((first, _)) => found.push(
                Diagnostic::error(
                    format!("{provider}/shared-value"),
                    // DECISIONS 114 (a): a name that looks like a secret hides both.
                    match looks_secret(first) || looks_secret(variable) {
                        true => format!(
                            "{name}'s tools use one value twice (two of their variables have the same value) {NOT_SHOWN}"
                        ),
                        false => format!(
                            "{name}'s tools use one value twice ({first} and {variable} have the same value)"
                        ),
                    },
                )
                .with_fix("give each variable its own value, or use one variable for both")
                .with_agent(name)
                .with_path(vec!["agents".into(), name.into()]),
            ),
            None => seen.push((variable, value)),
        }
    }
    found
}
