//! Model names as providers check them.

/// `^[^\s/]+/\S+$`: the `provider/model` form OpenClaw and Hermes document. Not a rule every
/// provider shares: one whose tool documents another form keeps its own matcher.
pub fn is_provider_model(model: &str) -> bool {
    let Some((provider, name)) = model.split_once('/') else {
        return false;
    };
    !provider.is_empty()
        && !name.is_empty()
        && !provider.chars().any(char::is_whitespace)
        && !name.chars().any(char::is_whitespace)
}
