//! The YAML of Escadre's `config.yaml` block (M5 spec §4.2), byte for byte, and read back by a
//! YAML 1.2 parser to the same values.

use escadre_hermes::yaml::{Yaml, key, mapping, string};
use saphyr_parser::{Event, Parser, ScalarStyle};

fn s(value: &str) -> Yaml {
    Yaml::Str(value.into())
}

fn list(items: &[&str]) -> Yaml {
    Yaml::List(items.iter().map(|i| i.to_string()).collect())
}

fn map(entries: Vec<(&str, Yaml)>) -> Yaml {
    Yaml::Map(
        entries
            .into_iter()
            .map(|(k, v)| (k.to_string(), v))
            .collect(),
    )
}

fn entries(value: Yaml) -> Vec<(String, Yaml)> {
    match value {
        Yaml::Map(entries) => entries,
        _ => unreachable!("a mapping"),
    }
}

/// Reads `text` back with `saphyr-parser`, checking that every value is a double-quoted scalar.
fn read_back(text: &str) -> Yaml {
    let mut events = Parser::new_from_str(text).map(|e| e.unwrap().0);
    assert!(matches!(events.next(), Some(Event::StreamStart)));
    assert!(matches!(events.next(), Some(Event::DocumentStart(_))));
    let first = events.next().unwrap();
    let value = node(first, &mut events);
    assert!(matches!(events.next(), Some(Event::DocumentEnd)));
    value
}

fn node<'a>(event: Event<'a>, events: &mut impl Iterator<Item = Event<'a>>) -> Yaml {
    match event {
        Event::Scalar(text, style, ..) => {
            assert_eq!(style, ScalarStyle::DoubleQuoted, "{text:?}");
            Yaml::Str(text.into_owned())
        }
        Event::SequenceStart(..) => {
            let mut items = Vec::new();
            loop {
                match events.next().unwrap() {
                    Event::SequenceEnd => break Yaml::List(items),
                    Event::Scalar(text, ScalarStyle::DoubleQuoted, ..) => {
                        items.push(text.into_owned())
                    }
                    other => panic!("not a string in a list: {other:?}"),
                }
            }
        }
        Event::MappingStart(..) => {
            let mut entries = Vec::new();
            loop {
                match events.next().unwrap() {
                    Event::MappingEnd => break Yaml::Map(entries),
                    Event::Scalar(name, ..) => {
                        let value = events.next().unwrap();
                        entries.push((name.into_owned(), node(value, events)));
                    }
                    other => panic!("not a key: {other:?}"),
                }
            }
        }
        other => panic!("unexpected {other:?}"),
    }
}

/// The block of M5 spec §4.5, without its markers.
const SPEC_EXAMPLE: &str = r#"model:
  default: "anthropic/claude-opus-4.6"
skills:
  external_dirs: ["/home/me/.hermes/profiles/support/escadre-skills"]
platform_toolsets:
  cli: ["file", "web", "browser", "vision", "image_gen", "skills", "todo", "cronjob"]
  telegram: ["file", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]
  discord: ["file", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]
  whatsapp: ["file", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]
  slack: ["file", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]
  signal: ["file", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]
mcp_servers:
  github:
    command: "npx"
    args: ["-y", "@modelcontextprotocol/server-github"]
    env:
      GITHUB_PERSONAL_ACCESS_TOKEN: "ghp_example0000"
"#;

fn spec_example() -> Yaml {
    let gateway = list(&[
        "file",
        "web",
        "vision",
        "image_gen",
        "tts",
        "browser",
        "skills",
        "todo",
        "cronjob",
        "send_message",
    ]);
    map(vec![
        (
            "model",
            map(vec![("default", s("anthropic/claude-opus-4.6"))]),
        ),
        (
            "skills",
            map(vec![(
                "external_dirs",
                list(&["/home/me/.hermes/profiles/support/escadre-skills"]),
            )]),
        ),
        (
            "platform_toolsets",
            map(vec![
                (
                    "cli",
                    list(&[
                        "file",
                        "web",
                        "browser",
                        "vision",
                        "image_gen",
                        "skills",
                        "todo",
                        "cronjob",
                    ]),
                ),
                ("telegram", gateway.clone()),
                ("discord", gateway.clone()),
                ("whatsapp", gateway.clone()),
                ("slack", gateway.clone()),
                ("signal", gateway),
            ]),
        ),
        (
            "mcp_servers",
            map(vec![(
                "github",
                map(vec![
                    ("command", s("npx")),
                    ("args", list(&["-y", "@modelcontextprotocol/server-github"])),
                    (
                        "env",
                        map(vec![("GITHUB_PERSONAL_ACCESS_TOKEN", s("ghp_example0000"))]),
                    ),
                ]),
            )]),
        ),
    ])
}

#[test]
fn writes_the_spec_example_byte_for_byte() {
    let text = mapping(&entries(spec_example()));
    assert_eq!(text, SPEC_EXAMPLE);
    assert_eq!(read_back(&text), spec_example());
}

#[test]
fn writes_each_key_of_the_block_with_two_spaces_per_level() {
    let block = map(vec![
        ("terminal", map(vec![("cwd", s("/home/me/agents/support"))])),
        (
            "mcp_servers",
            map(vec![(
                "docs",
                map(vec![
                    ("url", s("https://docs.example.com/mcp")),
                    (
                        "headers",
                        map(vec![
                            ("Authorization", s("Bearer ${DOCS_TOKEN}")),
                            ("X-Team", s("support")),
                        ]),
                    ),
                ]),
            )]),
        ),
    ]);
    let text = mapping(&entries(block.clone()));
    assert_eq!(
        text,
        "terminal:\n  cwd: \"/home/me/agents/support\"\nmcp_servers:\n  docs:\n    url: \"https://docs.example.com/mcp\"\n    headers:\n      Authorization: \"Bearer ${DOCS_TOKEN}\"\n      X-Team: \"support\"\n"
    );
    assert_eq!(read_back(&text), block);
    assert_eq!(mapping(&[]), "");
}

#[test]
fn quotes_keys_yaml_would_read_as_something_else() {
    for bare in [
        "github",
        "Authorization",
        "X-Team",
        "_x",
        "a-1_b",
        "online",
        "nope",
        "yess",
    ] {
        assert_eq!(key(bare), bare);
    }
    for (quoted, written) in [
        ("on", "\"on\""),
        ("no", "\"no\""),
        ("y", "\"y\""),
        ("N", "\"N\""),
        ("Yes", "\"Yes\""),
        ("OFF", "\"OFF\""),
        ("True", "\"True\""),
        ("false", "\"false\""),
        ("Null", "\"Null\""),
        ("1password", "\"1password\""),
        ("-x", "\"-x\""),
        ("a.b", "\"a.b\""),
        ("with space", "\"with space\""),
        ("~", "\"~\""),
        ("", "\"\""),
    ] {
        assert_eq!(key(quoted), written);
    }
    let tools = map(vec![(
        "mcp_servers",
        map(vec![
            ("on", map(vec![("command", s("on-call"))])),
            ("no", map(vec![("url", s("https://no.example.com"))])),
        ]),
    )]);
    let text = mapping(&entries(tools.clone()));
    assert_eq!(
        text,
        "mcp_servers:\n  \"on\":\n    command: \"on-call\"\n  \"no\":\n    url: \"https://no.example.com\"\n"
    );
    // YAML 1.2 reads the quoted keys as the strings, not as booleans.
    assert_eq!(read_back(&text), tools);
}

#[test]
fn escapes_what_yaml_1_1_reads_differently() {
    assert_eq!(string("plain"), "\"plain\"");
    assert_eq!(string("say \"hi\"\\"), r#""say \"hi\"\\""#);
    assert_eq!(string("a\nb\tc\r\u{1}"), r#""a\nb\tc\r\u0001""#);
    assert_eq!(string("next\u{85}line"), r#""next\u0085line""#);
    assert_eq!(string("del\u{7f}"), r#""del\u007f""#);
    assert_eq!(string("c1\u{9f}"), r#""c1\u009f""#);
    assert_eq!(string("\u{2028}\u{2029}"), r#""\u2028\u2029""#);
    assert_eq!(string("\u{feff}bom"), r#""\ufeffbom""#);
    assert_eq!(string("é ✓ 🙂 \u{a0}"), "\"é ✓ 🙂 \u{a0}\"");
    let odd = map(vec![(
        "env",
        map(vec![
            ("A", s("next\u{85}line")),
            ("B", s("\u{2028}\u{2029}\u{feff}\u{7f}\u{80}")),
            ("C", s("quote \" backslash \\ newline \n")),
        ]),
    )]);
    let text = mapping(&entries(odd.clone()));
    assert!(text.is_ascii(), "{text}");
    assert_eq!(read_back(&text), odd);
}

#[test]
fn writes_empty_lists_and_mappings_as_flow_collections() {
    let empty = map(vec![
        ("args", Yaml::List(vec![])),
        ("env", Yaml::Map(vec![])),
    ]);
    let text = mapping(&entries(empty.clone()));
    assert_eq!(text, "args: []\nenv: {}\n");
    assert_eq!(read_back(&text), empty);
}
