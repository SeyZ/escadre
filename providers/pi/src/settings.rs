//! `W/.pi/settings.json` (M8 spec §7.3, §7.6): the model as `defaultProvider` and
//! `defaultModel`, then the built-in tools the agent may use as `+name` entries of
//! `defaultTools`.

use escadre_provider::kit::diagnostics::{agent_path, experimental};
use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::kit::workspace::json;
use escadre_provider::{AgentSpec, Diagnostic};
use serde_json::{Map, Value};

use crate::rights;

/// `model`'s provider and model: the parts before and after its first `/`, both non-empty and
/// without whitespace (R21), since Pi documents only `provider/modelId`.
pub fn split(model: &str) -> Option<(&str, &str)> {
    model.split_once('/').filter(|(provider, rest)| {
        [provider, rest]
            .iter()
            .all(|part| !part.is_empty() && !part.contains(char::is_whitespace))
    })
}

/// `pi/model-format`, or `pi/experimental` for a model Escadre writes.
pub fn check(agent: &AgentSpec) -> Vec<Diagnostic> {
    let Some(model) = agent.model.as_deref() else {
        return Vec::new();
    };
    let name = agent.name.as_str();
    let at = agent_path(name, &["model"]);
    let found = match split(model) {
        Some(_) => experimental(
            "pi",
            name,
            "model selection through defaultProvider and defaultModel",
            "check the model pi shows after apply",
            at,
        ),
        None => {
            // DECISIONS 80: the model is quoted only when it doesn't look like a secret.
            let shown = match looks_secret(model) {
                true => format!("the one escadre.yaml sets {NOT_SHOWN}"),
                false => Value::from(model).to_string(),
            };
            Diagnostic::error(
                "pi/model-format",
                format!("pi needs a model like anthropic/claude-opus-4-6, not {shown}"),
            )
            .with_fix("use provider/model")
            .with_agent(name)
            .with_path(at)
        }
    };
    vec![found]
}

/// The file, or `None` when it would hold no key.
pub fn render(agent: &AgentSpec) -> Option<String> {
    let mut settings = Map::new();
    if let Some((provider, model)) = agent.model.as_deref().and_then(split) {
        settings.insert("defaultProvider".into(), provider.into());
        settings.insert("defaultModel".into(), model.into());
    }
    let tools = rights::default_tools(&agent.rights);
    if !tools.is_empty() {
        settings.insert("defaultTools".into(), tools.into());
    }
    (!settings.is_empty()).then(|| json(&Value::Object(settings)))
}
