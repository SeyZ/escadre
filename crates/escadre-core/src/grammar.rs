//! The small grammars of `escadre.yaml` (names, variables, budgets), without a regex engine.

/// Tool names that would clash with built-in rights.
pub const RESERVED_TOOL_NAMES: [&str; 3] = ["shell", "files", "web"];

/// `^[a-z][a-z0-9-]{0,62}$`: agent, tool and provider names.
pub fn is_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// `^[A-Z_][A-Z0-9_]*$`: the `NAME` in `${NAME}`.
pub fn is_variable_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    !bytes.is_empty()
        && (bytes[0].is_ascii_uppercase() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_')
}

/// `^[a-z_][a-z0-9_.-]{0,31}$`: an SSH user name.
pub fn is_user(s: &str) -> bool {
    let bytes = s.as_bytes();
    (1..=32).contains(&bytes.len())
        && (bytes[0].is_ascii_lowercase() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_.-".contains(b))
}

/// `^[A-Za-z0-9][A-Za-z0-9.-]{0,252}$`: a host name or address, never an `ssh` option.
pub fn is_host_name(s: &str) -> bool {
    let bytes = s.as_bytes();
    (1..=253).contains(&bytes.len())
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'.' || *b == b'-')
}

/// The first `${...}` in `value` whose inside isn't a valid name, e.g. `${github token}`.
pub fn malformed_variable(value: &str) -> Option<&str> {
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let end = after.find('}')?;
        if !is_variable_name(&after[..end]) {
            return Some(&rest[start..start + 2 + end + 1]);
        }
        rest = &after[end + 1..];
    }
    None
}

/// How a value that must be exactly one `${NAME}` (a secret's variable) is written. Only a
/// well-formed name is ever kept, so a message built from it can't show a pasted secret.
#[derive(Debug, PartialEq, Eq)]
pub enum VariableForm<'a> {
    /// No `${` at all: most likely the secret itself.
    Literal,
    /// A `${...}` whose inside isn't a valid name.
    Malformed,
    /// `${NAME}` and nothing else.
    Exact(&'a str),
    /// Text around a variable, or a `${` that never closes: the first whole variable's name,
    /// when there's one.
    Around(Option<&'a str>),
}

/// Sorts `value` into a `VariableForm`, trying the forms in the order the enum lists them.
pub fn variable_form(value: &str) -> VariableForm<'_> {
    if !value.contains("${") {
        return VariableForm::Literal;
    }
    if malformed_variable(value).is_some() {
        return VariableForm::Malformed;
    }
    match value
        .strip_prefix("${")
        .and_then(|rest| rest.strip_suffix('}'))
    {
        Some(name) if is_variable_name(name) => VariableForm::Exact(name),
        _ => VariableForm::Around(first_variable(value)),
    }
}

/// The name of the first `${NAME}` in `value`.
fn first_variable(value: &str) -> Option<&str> {
    let start = value.find("${")? + 2;
    let end = value[start..].find('}')? + start;
    Some(&value[start..end])
}

/// The name in each well-formed `${NAME}` of `value`, in order.
pub fn variables_in(value: &str) -> Vec<&str> {
    let mut names = Vec::new();
    let mut rest = value;
    while let Some(start) = rest.find("${") {
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else { break };
        if is_variable_name(&after[..end]) {
            names.push(&after[..end]);
        }
        rest = &after[end + 1..];
    }
    names
}

/// `^\d+(\.\d{1,2})?usd/month$`, returning the amount.
pub fn parse_budget(s: &str) -> Option<f64> {
    let amount = s.strip_suffix("usd/month")?;
    let (whole, cents) = match amount.split_once('.') {
        Some((whole, cents)) => (whole, Some(cents)),
        None => (amount, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let valid = digits(whole) && cents.is_none_or(|c| (1..=2).contains(&c.len()) && digits(c));
    if valid { amount.parse().ok() } else { None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_names() {
        assert!(is_name("reviewer") && is_name("a") && is_name("code-review-2"));
        assert!(
            !is_name("")
                && !is_name("My Agent")
                && !is_name("2fa")
                && !is_name("-x")
                && !is_name(&"a".repeat(64))
        );
        assert!(is_name(&"a".repeat(63)));
    }

    #[test]
    fn finds_malformed_variables() {
        assert_eq!(malformed_variable("${GITHUB_TOKEN}"), None);
        assert_eq!(malformed_variable("Bearer ${DOCS_TOKEN} and ${_X1}"), None);
        assert_eq!(
            malformed_variable("${github token}"),
            Some("${github token}")
        );
        assert_eq!(malformed_variable("a ${OK} b ${1X}"), Some("${1X}"));
        assert_eq!(malformed_variable("${}"), Some("${}"));
        assert_eq!(malformed_variable("$HOME and ${UNCLOSED"), None);
    }

    #[test]
    fn classifies_secret_variables_without_keeping_what_was_pasted() {
        use VariableForm::*;
        assert_eq!(variable_form("xoxb-123"), Literal);
        assert_eq!(
            variable_form("${SLACK_BOT_TOKEN}"),
            Exact("SLACK_BOT_TOKEN")
        );
        // A malformed variable carries no text, so a secret pasted into it is never shown.
        assert_eq!(variable_form("${xoxb-123}"), Malformed);
        assert_eq!(variable_form("${OK}${xoxb 123}"), Malformed);
        assert_eq!(variable_form("Bearer ${TOKEN}"), Around(Some("TOKEN")));
        assert_eq!(variable_form("${A}${B}"), Around(Some("A")));
        assert_eq!(variable_form("${TOKEN"), Around(None));
    }

    #[test]
    fn finds_the_variables_a_value_names() {
        assert_eq!(
            variables_in("Bearer ${DOCS_TOKEN} and ${_X1}"),
            ["DOCS_TOKEN", "_X1"]
        );
        assert_eq!(variables_in("a ${bad name} b ${OK} ${UNCLOSED"), ["OK"]);
        assert_eq!(variables_in("$HOME"), Vec::<&str>::new());
    }

    #[test]
    fn parses_budgets() {
        assert_eq!(parse_budget("50usd/month"), Some(50.0));
        assert_eq!(parse_budget("12.5usd/month"), Some(12.5));
        assert_eq!(parse_budget("0.99usd/month"), Some(0.99));
        for bad in [
            "lots",
            "50usd",
            "50.usd/month",
            "1.234usd/month",
            "-5usd/month",
            "usd/month",
            "50 usd/month",
        ] {
            assert_eq!(parse_budget(bad), None, "{bad}");
        }
    }

    #[test]
    fn matches_users_and_host_names() {
        assert!(is_user("deploy") && is_user("_svc.x-1") && is_user(&"u".repeat(32)));
        assert!(!is_user("") && !is_user("Deploy") && !is_user("-x") && !is_user("1x"));
        assert!(!is_user(&"u".repeat(33)) && !is_user("a b"));
        assert!(is_host_name("ci-1.internal") && is_host_name("10.0.0.7") && is_host_name("A"));
        assert!(!is_host_name("") && !is_host_name("-o") && !is_host_name(".x"));
        assert!(!is_host_name("a_b") && !is_host_name("[::1]") && !is_host_name("a:b"));
        assert!(is_host_name(&"h".repeat(253)) && !is_host_name(&"h".repeat(254)));
    }
}
