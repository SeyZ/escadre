use std::collections::BTreeMap;

use escadre_provider::{Secret, mask, mask_pairs, values_of};

fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(name, value)| (name.to_string(), value.to_string()))
        .collect()
}

#[test]
fn writes_each_value_as_its_variable() {
    let v = values(&[("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c")]);
    assert_eq!(
        mask(
            r#"{"botToken": "xoxb-canary-4f1d9c"} xoxb-canary-4f1d9c"#,
            &v
        ),
        r#"{"botToken": "${SLACK_BOT_TOKEN}"} ${SLACK_BOT_TOKEN}"#
    );
    assert_eq!(mask("nothing here", &v), "nothing here");
    assert_eq!(mask("", &v), "");
}

#[test]
fn masks_the_longest_value_first() {
    // B is inside A: A goes first, and its replacement is never scanned again.
    let v = values(&[("B", "canary-77ab01"), ("A", "xapp-canary-77ab01")]);
    assert_eq!(mask("xapp-canary-77ab01 canary-77ab01", &v), "${A} ${B}");
    // A shorter value that starts earlier still waits for the longer one.
    let v = values(&[("LONG", "defghijk"), ("SHORT", "cdefgh")]);
    assert_eq!(mask("cdefghijk", &v), "c${LONG}");
}

#[test]
fn breaks_ties_by_variable_name() {
    let v = values(&[("ZED", "abcdefgh"), ("ALPHA", "abcdefgh")]);
    assert_eq!(mask("abcdefgh", &v), "${ALPHA}");
    let v = values(&[("Y", "abcdefgh"), ("X", "ghijklmn")]);
    assert_eq!(mask("abcdefghijklmn", &v), "abcdef${X}");
}

#[test]
fn masks_adjacent_and_repeated_values_without_overlaps() {
    let v = values(&[("A", "aaaa1111"), ("B", "bbbb2222")]);
    assert_eq!(mask("aaaa1111bbbb2222aaaa1111", &v), "${A}${B}${A}");
    let v = values(&[("R", "abab")]);
    assert_eq!(mask("ababab", &v), "${R}ab");
}

#[test]
fn skips_empty_values_and_placeholders() {
    let v = values(&[("EMPTY", ""), ("T", "token-123")]);
    assert_eq!(mask("a token-123 b", &v), "a ${T} b");
    let vars = BTreeMap::from([
        ("SET".to_string(), Secret::new("xoxb-1-example".into())),
        ("UNSET".to_string(), Secret::placeholder("UNSET")),
    ]);
    assert_eq!(values_of(&vars), values(&[("SET", "xoxb-1-example")]));
}

#[test]
fn masks_several_values_of_one_name_in_the_same_pass() {
    let pairs: Vec<(String, String)> = [
        ("T", "xoxb-1111-second"),
        ("ONE", "1"),
        ("T", "xoxb-1-first"),
        ("T", "xoxb-1-first"),
        ("EMPTY", ""),
    ]
    .iter()
    .map(|(name, value)| (name.to_string(), value.to_string()))
    .collect();
    assert_eq!(
        mask_pairs("xoxb-1111-second xoxb-1-first 1", &pairs),
        "${T} ${T} ${ONE}"
    );
    // The rule is `mask`'s: longest first, ties broken by name.
    let tied = vec![
        ("ZED".to_string(), "abcdefgh".to_string()),
        ("ALPHA".to_string(), "abcdefgh".to_string()),
    ];
    assert_eq!(mask_pairs("abcdefgh", &tied), "${ALPHA}");
}
