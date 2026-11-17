use std::path::PathBuf;

use escadre_provider::Error;
use escadre_provider::kit::json_keys::{
    Pointer, Segment, Syntax, canonical, is_plain_json, key_id, parse, read_key, remove_key,
    split_key_id, value_at, write_key,
};
use serde_json::{Value, json};

fn ptr(s: &str) -> Pointer {
    Pointer::parse(s).unwrap()
}

fn key(s: &str) -> Segment {
    Segment::Key(s.into())
}

fn message<T: std::fmt::Debug>(result: escadre_provider::Result<T>) -> String {
    match result {
        Err(Error::Message(message)) => message,
        other => panic!("expected a message, got {other:?}"),
    }
}

const BINDING: &str = "/bindings/[comment=escadre:support]";

fn binding(agent: &str) -> String {
    canonical(&json!({
        "agentId": agent,
        "comment": "escadre:support",
        "match": { "accountId": "support", "channel": "slack" }
    }))
}

#[test]
fn parses_pointers_and_writes_them_back() {
    let entry = ptr("/agents/entries/support");
    assert_eq!(
        entry,
        Pointer(vec![key("agents"), key("entries"), key("support")])
    );
    assert_eq!(entry.dotted(), "agents.entries.support");
    assert_eq!(entry.to_string(), "/agents/entries/support");
    let selector = ptr(BINDING);
    assert_eq!(
        selector,
        Pointer(vec![
            key("bindings"),
            Segment::Select {
                member: "comment".into(),
                value: "escadre:support".into()
            }
        ])
    );
    assert_eq!(selector.dotted(), "bindings[comment=escadre:support]");
    assert_eq!(selector.to_string(), BINDING);
    let escaped = ptr("/a~1b/c~0d/[x=a~1b]");
    assert_eq!(
        escaped.0,
        [
            key("a/b"),
            key("c~d"),
            Segment::Select {
                member: "x".into(),
                value: "a/b".into()
            }
        ]
    );
    assert_eq!(escaped.to_string(), "/a~1b/c~0d/[x=a~1b]");
    // Anything that isn't `[member=value]` with a member is an object key.
    assert_eq!(ptr("/[a]/[=x]/").0, [key("[a]"), key("[=x]"), key("")]);
    assert_eq!(
        message(Pointer::parse("")),
        "\"\" isn't a JSON pointer: it should start with /"
    );
    assert_eq!(
        message(Pointer::parse("agents")),
        "\"agents\" isn't a JSON pointer: it should start with /"
    );
}

#[test]
fn names_key_resources_by_file_and_pointer() {
    let id = key_id("/home/me/.openclaw/openclaw.json", &ptr(BINDING)).unwrap();
    assert_eq!(
        id,
        "file:/home/me/.openclaw/openclaw.json#/bindings/[comment=escadre:support]"
    );
    assert_eq!(
        split_key_id(&id),
        Ok(Some(("/home/me/.openclaw/openclaw.json", ptr(BINDING))))
    );
    assert_eq!(
        split_key_id("file:/w/config.toml#escadre:support"),
        Ok(None)
    );
    assert_eq!(split_key_id("file:/w/AGENTS.md"), Ok(None));
    assert_eq!(split_key_id("mem:/w#/a"), Ok(None));
}

#[test]
fn refuses_ids_with_a_hash_in_the_path_or_a_key() {
    let sharp = "file:/srv/a#b/openclaw.json#/agents/entries/x";
    assert!(message(split_key_id(sharp)).contains(sharp));
    let path = message(key_id("/srv/a#b/openclaw.json", &ptr("/agents/x")));
    assert!(
        path.starts_with("can't use file:/srv/a#b/openclaw.json#/agents/x"),
        "{path}"
    );
    let ends = message(key_id("/p.json", &Pointer(vec![key("a#"), key("b")])));
    assert!(ends.starts_with("can't use file:/p.json#/a#/b"), "{ends}");
    let text = "// mine\n{ a: 1 }";
    let at = Pointer(vec![key("a#"), key("b")]);
    assert!(message(read_key(Some(text), &at, Syntax::Json5)).contains("/a#/b"));
    assert!(message(write_key(Some(text), &at, "{}", Syntax::Json5)).contains("/a#/b"));
    assert!(message(remove_key(Some(text), &at, Syntax::Json5)).contains("/a#/b"));
}

#[test]
fn refuses_the_top_level() {
    let root = Pointer(vec![]);
    let text = "// mine\n{ a: 1, }";
    assert_eq!(
        message(write_key(Some(text), &root, "{}", Syntax::Json5)),
        "can't write the top level"
    );
    assert_eq!(
        message(remove_key(Some(text), &root, Syntax::Json5)),
        "can't remove the top level"
    );
    assert_eq!(
        message(read_key(Some(text), &root, Syntax::Json5)),
        "can't read the top level"
    );
}

#[test]
fn keeps_the_floats_of_a_strict_json_file_exact() {
    let text = "{\"a\": 55.236816670756916, \"b\": [1.0715660391465826e-75, 0.30000000000000004, 123.45678901234568]}";
    let want =
        "[\n    1.0715660391465826e-75,\n    0.30000000000000004,\n    123.45678901234568\n  ]";
    let written = write_key(Some(text), &ptr("/c"), "{}", Syntax::Json).unwrap();
    assert!(written.contains("\"a\": 55.236816670756916,"), "{written}");
    assert!(written.contains(want), "{written}");
    let removed = remove_key(Some(&written), &ptr("/c"), Syntax::Json)
        .unwrap()
        .unwrap();
    assert!(removed.contains("\"a\": 55.236816670756916,"), "{removed}");
    assert!(removed.contains(want), "{removed}");
}

#[test]
fn counts_error_columns_in_characters() {
    for syntax in [Syntax::Json, Syntax::Json5] {
        assert_eq!(
            message(read_key(Some("{\"\u{e9}\u{e9}\": x}"), &ptr("/a"), syntax)),
            "line 1, column 8"
        );
    }
}

#[test]
fn gives_any_value_or_where_it_goes_wrong_in_characters() {
    assert_eq!(
        value_at("[1, {\"a\": 2.5}]", Syntax::Json),
        Ok(json!([1, {"a": 2.5}]))
    );
    assert_eq!(value_at("\"x\"", Syntax::Json), Ok(json!("x")));
    // Strict JSON: comments, trailing commas and blank text are errors, counted in characters
    // and from 1, never as the parser's message.
    assert_eq!(value_at("{\"\u{e9}\u{e9}\": x}", Syntax::Json), Err((1, 8)));
    assert_eq!(value_at("{\"a\": 1,}", Syntax::Json), Err((1, 9)));
    assert_eq!(value_at("// mine\n{}", Syntax::Json), Err((1, 1)));
    assert_eq!(value_at("", Syntax::Json), Err((1, 1)));
    assert_eq!(value_at("{ a: 1, }", Syntax::Json5), Ok(json!({"a": 1})));
    assert_eq!(value_at("{ a: NaN }", Syntax::Json5), Err((1, 6)));
}

#[test]
fn reads_json5_and_plain_json() {
    let json5 = "// mine\n{ unquoted: 'single', trailing: [1, 2,], hex: 0x1F, /* note */ }\n";
    let at = |p: &str| read_key(Some(json5), &ptr(p), Syntax::Json5).unwrap();
    assert_eq!(at("/unquoted").as_deref(), Some("\"single\""));
    assert_eq!(at("/trailing").as_deref(), Some("[\n  1,\n  2\n]"));
    assert_eq!(at("/hex").as_deref(), Some("31"));
    assert_eq!(
        message(read_key(Some(json5), &ptr("/hex"), Syntax::Json)),
        "line 1, column 1"
    );
    let plain = "{\"a\": {\"b\": true}}";
    assert_eq!(
        read_key(Some(plain), &ptr("/a/b"), Syntax::Json).unwrap(),
        Some("true".into())
    );
}

#[test]
fn reads_no_text_and_whitespace_as_an_empty_object() {
    for text in [None, Some(""), Some("  \n\t")] {
        for syntax in [Syntax::Json, Syntax::Json5] {
            assert_eq!(read_key(text, &ptr("/a"), syntax), Ok(None));
        }
    }
    assert_eq!(
        write_key(None, &ptr("/agents/entries/x"), "{}", Syntax::Json5).unwrap(),
        "{\n  \"agents\": {\n    \"entries\": {\n      \"x\": {}\n    }\n  }\n}\n"
    );
    assert_eq!(remove_key(None, &ptr("/a"), Syntax::Json5), Ok(None));
}

#[test]
fn needs_an_object_at_the_top() {
    for text in ["[1]", "\"x\"", "3"] {
        assert_eq!(
            message(read_key(Some(text), &ptr("/a"), Syntax::Json5)),
            "should hold a JSON object"
        );
        assert_eq!(
            message(write_key(Some(text), &ptr("/a"), "1", Syntax::Json)),
            "should hold a JSON object"
        );
    }
}

#[test]
fn parses_the_whole_document_in_file_order() {
    let doc = parse(Some("{ b: 1, a: { d: 2, c: 3 }, }"), Syntax::Json5).unwrap();
    assert_eq!(doc.keys().collect::<Vec<_>>(), ["b", "a"]);
    assert_eq!(
        doc["a"].as_object().unwrap().keys().collect::<Vec<_>>(),
        ["d", "c"]
    );
    assert!(parse(None, Syntax::Json).unwrap().is_empty());
    assert_eq!(
        message(parse(Some("[]"), Syntax::Json)),
        "should hold a JSON object"
    );
}

#[test]
fn keeps_the_last_value_of_a_key_given_twice_where_it_first_appeared() {
    let text = "{ a: 1, b: 2, a: 3 }";
    assert_eq!(
        read_key(Some(text), &ptr("/a"), Syntax::Json5).unwrap(),
        Some("3".into())
    );
    assert_eq!(
        write_key(Some(text), &ptr("/c"), "4", Syntax::Json5).unwrap(),
        "{\n  \"a\": 3,\n  \"b\": 2,\n  \"c\": 4\n}\n"
    );
    assert_eq!(
        write_key(
            Some("{\"a\": 1, \"b\": 2, \"a\": 3}"),
            &ptr("/c"),
            "4",
            Syntax::Json
        )
        .unwrap(),
        "{\n  \"a\": 3,\n  \"b\": 2,\n  \"c\": 4\n}\n"
    );
}

#[test]
fn refuses_nan_and_infinity() {
    assert_eq!(
        message(read_key(Some("{ a: NaN }"), &ptr("/a"), Syntax::Json5)),
        "line 1, column 6"
    );
    assert_eq!(
        message(read_key(
            Some("{\n  ok: 1,\n  b: -Infinity,\n}"),
            &ptr("/ok"),
            Syntax::Json5
        )),
        "line 3, column 6"
    );
}

#[test]
fn locates_parse_errors_without_quoting_the_file() {
    let broken = "{\n  \"gateway\": {},\n  \"token\": xoxb-1-example\n}\n";
    for syntax in [Syntax::Json5, Syntax::Json] {
        let what = message(read_key(Some(broken), &ptr("/gateway"), syntax));
        assert!(!what.contains("xoxb"), "{what}");
        assert_eq!(what, "line 3, column 12");
    }
    // An object that never closes points at its opening brace.
    assert_eq!(
        message(read_key(
            Some("\n{\n  \"a\": 1,\n"),
            &ptr("/a"),
            Syntax::Json5
        )),
        "line 2, column 1"
    );
}

#[test]
fn reads_canonical_values_and_nothing_for_what_is_missing() {
    let text = r#"{
  "agents": { "entries": { "support": { "workspace": "/w", "contextInjection": "always" } } },
  "bindings": [ { "comment": "escadre:support", "agentId": "support" }, { "agentId": "main" } ],
  "port": 18789
}"#;
    let read = |p: &str| read_key(Some(text), &ptr(p), Syntax::Json5).unwrap();
    assert_eq!(
        read("/agents/entries/support").as_deref(),
        Some("{\n  \"contextInjection\": \"always\",\n  \"workspace\": \"/w\"\n}")
    );
    assert_eq!(
        read(BINDING).as_deref(),
        Some("{\n  \"agentId\": \"support\",\n  \"comment\": \"escadre:support\"\n}")
    );
    assert_eq!(read("/agents/entries/oncall"), None);
    assert_eq!(read("/bindings/[comment=escadre:alerts]"), None);
    // The wrong type on the way reads as missing.
    assert_eq!(read("/port/x"), None);
    assert_eq!(read("/agents/[comment=x]"), None);
    assert_eq!(read("/bindings/0"), None);
}

#[test]
fn refuses_two_entries_for_one_selector() {
    let text = r#"{"bindings": [{"comment": "escadre:support"}, {"comment": "escadre:support"}]}"#;
    let twice = "two entries in bindings have comment \"escadre:support\"";
    assert_eq!(
        message(read_key(Some(text), &ptr(BINDING), Syntax::Json)),
        twice
    );
    assert_eq!(
        message(write_key(
            Some(text),
            &ptr(BINDING),
            &binding("support"),
            Syntax::Json
        )),
        twice
    );
    assert_eq!(
        message(remove_key(Some(text), &ptr(BINDING), Syntax::Json)),
        twice
    );
}

#[test]
fn adds_members_at_the_end_and_bindings_at_the_start() {
    let text = r#"{"agents": {"entries": {"main": {}}, "ownership": "explicit"}, "bindings": [{"agentId": "main"}]}"#;
    let written = write_key(
        Some(text),
        &ptr("/agents/entries/support"),
        "{}",
        Syntax::Json5,
    )
    .unwrap();
    assert_eq!(
        written,
        "{\n  \"agents\": {\n    \"entries\": {\n      \"main\": {},\n      \"support\": {}\n    },\n    \"ownership\": \"explicit\"\n  },\n  \"bindings\": [\n    {\n      \"agentId\": \"main\"\n    }\n  ]\n}\n"
    );
    let bound = write_key(
        Some(&written),
        &ptr(BINDING),
        &binding("support"),
        Syntax::Json,
    )
    .unwrap();
    let doc: Value = serde_json::from_str(&bound).unwrap();
    assert_eq!(doc["bindings"][0]["agentId"], "support");
    assert_eq!(doc["bindings"][1]["agentId"], "main");
    // Writing again replaces it in place.
    let moved = write_key(
        Some(&bound),
        &ptr(BINDING),
        &binding("oncall"),
        Syntax::Json,
    )
    .unwrap();
    let doc: Value = serde_json::from_str(&moved).unwrap();
    assert_eq!(doc["bindings"].as_array().unwrap().len(), 2);
    assert_eq!(doc["bindings"][0]["agentId"], "oncall");
    // A missing list before a selector is created as one.
    let fresh = write_key(Some("{}"), &ptr(BINDING), &binding("support"), Syntax::Json).unwrap();
    let doc: Value = serde_json::from_str(&fresh).unwrap();
    assert!(doc["bindings"].is_array());
    // An existing member keeps its place.
    let replaced = write_key(
        Some(r#"{"a": 1, "b": 2, "c": 3}"#),
        &ptr("/b"),
        "{\n  \"x\": true\n}",
        Syntax::Json,
    )
    .unwrap();
    assert_eq!(
        replaced,
        "{\n  \"a\": 1,\n  \"b\": {\n    \"x\": true\n  },\n  \"c\": 3\n}\n"
    );
}

#[test]
fn refuses_to_write_through_a_value_of_another_type() {
    assert_eq!(
        message(write_key(
            Some(r#"{"agents": "none"}"#),
            &ptr("/agents/entries/support"),
            "{}",
            Syntax::Json
        )),
        "can't write agents.entries.support: agents isn't an object"
    );
    assert_eq!(
        message(write_key(
            Some(r#"{"bindings": {}}"#),
            &ptr(BINDING),
            &binding("support"),
            Syntax::Json
        )),
        "can't write bindings[comment=escadre:support]: bindings isn't a list"
    );
}

#[test]
fn refuses_a_selected_value_without_its_marker() {
    for value in [
        r#"{"agentId": "support"}"#,
        r#"{"comment": "escadre:alerts"}"#,
        "[]",
    ] {
        assert_eq!(
            message(write_key(Some("{}"), &ptr(BINDING), value, Syntax::Json)),
            "can't write bindings[comment=escadre:support]: its comment isn't \"escadre:support\""
        );
    }
}

#[test]
fn gives_your_text_back_when_the_key_is_missing() {
    let text = "// mine\n{ agents: { entries: { main: {} } }, }\n";
    for p in [
        "/agents/entries/support",
        BINDING,
        "/agents/entries/main/x/y",
        "/channels/slack/accounts/support",
    ] {
        assert_eq!(
            remove_key(Some(text), &ptr(p), Syntax::Json5),
            Ok(Some(text.to_string())),
            "{p}"
        );
    }
}

#[test]
fn prunes_the_containers_a_removal_leaves_empty() {
    let text = r#"{"gateway": {"port": 1}, "channels": {"slack": {"accounts": {"support": {}}}, "telegram": {"accounts": {"ops": {}}}}}"#;
    assert_eq!(
        remove_key(
            Some(text),
            &ptr("/channels/slack/accounts/support"),
            Syntax::Json
        )
        .unwrap()
        .as_deref(),
        Some(
            "{\n  \"gateway\": {\n    \"port\": 1\n  },\n  \"channels\": {\n    \"telegram\": {\n      \"accounts\": {\n        \"ops\": {}\n      }\n    }\n  }\n}\n"
        )
    );
    // An empty list you wrote before Escadre's first binding goes with its last one.
    let yours = r#"{"gateway": {"port": 1}, "bindings": []}"#;
    let bound = write_key(
        Some(yours),
        &ptr(BINDING),
        &binding("support"),
        Syntax::Json,
    )
    .unwrap();
    assert_eq!(
        remove_key(Some(&bound), &ptr(BINDING), Syntax::Json)
            .unwrap()
            .as_deref(),
        Some("{\n  \"gateway\": {\n    \"port\": 1\n  }\n}\n")
    );
    // Nothing left: the caller removes the file.
    assert_eq!(
        remove_key(
            Some(r#"{"agents": {"entries": {"support": {}}}}"#),
            &ptr("/agents/entries/support"),
            Syntax::Json
        ),
        Ok(None)
    );
}

#[test]
fn sorts_canonical_keys_at_every_depth() {
    let value = json!({ "b": { "z": 1, "a": [ { "y": 1, "x": 2 } ] }, "a": "1" });
    assert_eq!(
        canonical(&value),
        "{\n  \"a\": \"1\",\n  \"b\": {\n    \"a\": [\n      {\n        \"x\": 2,\n        \"y\": 1\n      }\n    ],\n    \"z\": 1\n  }\n}"
    );
}

#[test]
fn tells_plain_json_from_json5() {
    assert!(is_plain_json("{\"a\": 1}\n"));
    assert!(is_plain_json("") && is_plain_json(" \n"));
    assert!(!is_plain_json("// note\n{\"a\": 1}"));
    assert!(!is_plain_json("{a: 1}"));
    assert!(!is_plain_json("{\"a\": 1,}"));
}

/// The committed cases of `scripts/openclaw-fixtures.mjs`.
struct Case {
    name: String,
    input: String,
    remove: bool,
    at: Pointer,
    value: Option<Value>,
    expected: String,
}

fn fixtures() -> Vec<Case> {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/json_keys");
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap();
    let cases: Vec<Value> = serde_json::from_str(&read("cases.json")).unwrap();
    cases
        .into_iter()
        .map(|c| {
            let name = c["name"].as_str().unwrap().to_string();
            Case {
                input: read(c["input"].as_str().unwrap()),
                remove: c["op"] == "remove",
                at: ptr(c["at"].as_str().unwrap()),
                value: c.get("value").cloned(),
                expected: read(&format!("{name}.expected.json")),
                name,
            }
        })
        .collect()
}

/// What `json_keys` makes of a case.
fn run(case: &Case) -> String {
    if case.remove {
        remove_key(Some(&case.input), &case.at, Syntax::Json5)
            .unwrap()
            .unwrap()
    } else {
        let value = canonical(case.value.as_ref().unwrap());
        write_key(Some(&case.input), &case.at, &value, Syntax::Json5).unwrap()
    }
}

#[test]
fn writes_documents_the_way_openclaw_does() {
    let cases = fixtures();
    assert_eq!(cases.len(), 8);
    for case in cases
        .iter()
        .filter(|c| !["numbers", "integer-keys"].contains(&c.name.as_str()))
    {
        assert_eq!(run(case), case.expected, "{}", case.name);
    }
}

#[test]
fn differs_from_openclaw_only_in_numbers() {
    let cases = fixtures();
    let numbers = cases.iter().find(|c| c.name == "numbers").unwrap();
    // JavaScript prints 1.0 and 1e3 as 1 and 1000, and rounds integers above 2^53.
    let expected = numbers
        .expected
        .replace("\"ratio\": 1,", "\"ratio\": 1.0,")
        .replace("\"limit\": 1000,", "\"limit\": 1000.0,")
        .replace("9007199254740992", "9007199254740993")
        // Beyond 64 bits an integer is a float, spelled the way Rust prints one.
        .replace("18446744073709552000", "1.8446744073709552e+19");
    assert_ne!(expected, numbers.expected);
    assert_eq!(run(numbers), expected);
}

#[test]
fn keeps_integer_like_keys_where_your_file_has_them() {
    let cases = fixtures();
    let keys = cases.iter().find(|c| c.name == "integer-keys").unwrap();
    // JavaScript objects list integer-like keys first; Escadre keeps the file's order.
    let ours = run(keys);
    let theirs = &keys.expected;
    let team = "    \"team\": {\n      \"requireMention\": true\n    },\n";
    let user = "    \"123456789\": {\n      \"requireMention\": false\n    },\n";
    assert_eq!(
        ours,
        theirs.replace(&format!("{user}{team}"), &format!("{team}{user}"))
    );
    assert_ne!(&ours, theirs);
}

#[test]
fn gives_back_your_values_after_a_write_then_a_remove() {
    let yours = r#"{
  // mine
  zeta: [1, 2, { b: 1, a: 2 }],
  gateway: { port: 18789, },
  bindings: [ { agentId: "main", match: { channel: "slack" } } ],
  agents: { entries: { main: { workspace: "/w" } } },
}"#;
    let want = canonical(&Value::Object(parse(Some(yours), Syntax::Json5).unwrap()));
    for (at, value) in [
        (
            "/agents/entries/support",
            "{\n  \"workspace\": \"/s\"\n}".to_string(),
        ),
        ("/channels/slack/accounts/support", "{}".to_string()),
        (BINDING, binding("support")),
    ] {
        let written = write_key(Some(yours), &ptr(at), &value, Syntax::Json5).unwrap();
        let back = remove_key(Some(&written), &ptr(at), Syntax::Json)
            .unwrap()
            .unwrap();
        let got = canonical(&Value::Object(parse(Some(&back), Syntax::Json).unwrap()));
        assert_eq!(got, want, "{at}");
    }
}

#[test]
fn leaves_a_file_it_cant_parse_alone_without_quoting_it() {
    let broken = "{ \"token\": xoxb-1-example ";
    let what = message(write_key(Some(broken), &ptr("/a"), "{}", Syntax::Json5));
    assert_eq!(what, "line 1, column 12");
    let what = message(remove_key(Some(broken), &ptr("/a"), Syntax::Json));
    assert_eq!(what, "line 1, column 12");
}
