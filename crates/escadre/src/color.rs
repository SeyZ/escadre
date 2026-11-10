use std::collections::BTreeMap;

/// picocolors' rule: off when `NO_COLOR` is set; on when `FORCE_COLOR` is set, or stdout is a
/// terminal and `TERM` isn't `dumb`, or `CI` is set. Empty values count as unset.
pub fn color_enabled(env: &BTreeMap<String, String>, stdout_is_terminal: bool) -> bool {
    let set = |name: &str| env.get(name).is_some_and(|v| !v.is_empty());
    !set("NO_COLOR")
        && (set("FORCE_COLOR")
            || (stdout_is_terminal && env.get("TERM").map(String::as_str) != Some("dumb"))
            || set("CI"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(vars: &[(&str, &str)]) -> BTreeMap<String, String> {
        vars.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    #[test]
    fn follows_the_environment_and_the_terminal() {
        assert!(!color_enabled(&env(&[]), false));
        assert!(color_enabled(&env(&[("TERM", "xterm")]), true));
        assert!(!color_enabled(&env(&[("TERM", "dumb")]), true));
        assert!(color_enabled(&env(&[("FORCE_COLOR", "1")]), false));
        assert!(color_enabled(&env(&[("CI", "true")]), false));
        assert!(!color_enabled(
            &env(&[("NO_COLOR", "1"), ("FORCE_COLOR", "1")]),
            true
        ));
        assert!(color_enabled(&env(&[("NO_COLOR", "")]), true));
    }
}
