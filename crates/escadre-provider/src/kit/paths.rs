//! Paths as providers read and show them.

/// `path` with a leading `home` written as `~`, as labels and messages show it.
pub fn tilde(path: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match path.strip_prefix(home) {
        Some("") if !home.is_empty() => "~".into(),
        Some(rest) if !home.is_empty() && rest.starts_with('/') => format!("~{rest}"),
        _ => path.to_string(),
    }
}

/// `value` with a leading `~/` (or a bare `~`) expanded against `home`.
pub fn expand(value: &str, home: &str) -> String {
    let home = home.trim_end_matches('/');
    match value.strip_prefix('~') {
        Some("") => home.to_string(),
        Some(rest) if rest.starts_with('/') => format!("{home}{rest}"),
        _ => value.to_string(),
    }
}
