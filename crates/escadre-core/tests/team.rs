//! Owners, audiences, people and the state backend in `escadre.yaml` (M9 spec §2, §2.1, §3.1,
//! §4.1): the owner grammar, case-insensitive matching, the `@` syntax fix, and a test per row.

mod common;

use common::{config_path, fake, resolver, test_host, write_config};
use escadre_core::{
    Audience, Field, LoadOutcome, NewEntry, OwnerKind, Person, Resolution, Section, StateConfig,
    add_entries, check_owner, config_json_schema, load_config, owner_kind, owner_missing,
    resolve_config, same_owner, team_features,
};
use escadre_provider::{ChannelKind, Diagnostic, Location, PathSegment};
use indexmap::IndexMap;
use serde_json::json;
use tempfile::TempDir;

const ROLE: (&str, &str) = ("roles/reviewer.md", "Review pull requests.\n");
/// A valid `reviewer` agent on the `fake` provider, after the root keys a test adds.
const AGENTS: &str = "agents:\n  reviewer:\n    provider: fake\n    role: ./roles/reviewer.md\n";
const OWNER_FORMAT: &str = "use an email, or a quoted \"@handle\" or \"@org/team\"";
const QUOTE_OWNER: &str = "put values that start with @ in quotes, for example owner: \"@alice\"";
/// An obviously fake token that would be a valid handle with an `@` in front.
const SECRET: &str = "ghp_FAKEfake0123456789FAKEfake0123456789";

fn at(line: usize, col: usize) -> Location {
    Location {
        file: "escadre.yaml".into(),
        line,
        col,
    }
}

fn path(segments: &[&str]) -> Vec<PathSegment> {
    segments.iter().map(|s| PathSegment::from(*s)).collect()
}

fn load(yaml: &str) -> LoadOutcome {
    let dir = write_config(yaml, &[ROLE]);
    load_config(&config_path(&dir), "escadre.yaml")
}

/// Loads `yaml` (which must load cleanly) and resolves it with the `fake` provider.
fn resolve(yaml: &str) -> (TempDir, Resolution) {
    let dir = write_config(yaml, &[ROLE]);
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![], "{yaml}");
    let resolution = resolve_config(
        &loaded.config.unwrap(),
        &resolver([fake().arc()]),
        &test_host(),
    );
    (dir, resolution)
}

fn diagnostics(yaml: &str) -> Vec<Diagnostic> {
    resolve(yaml).1.all_diagnostics()
}

/// `reviewer` with `lines` (each indented four spaces) between `provider` and `role`.
fn agent(lines: &str) -> String {
    format!("agents:\n  reviewer:\n    provider: fake\n{lines}    role: ./roles/reviewer.md\n")
}

/// The diagnostics of a git backend whose keys after `backend` are `keys`.
fn git_state(keys: &str) -> Vec<Diagnostic> {
    diagnostics(&format!("state:\n  backend: git\n{keys}{AGENTS}"))
}

fn people(entries: &str) -> Vec<Diagnostic> {
    diagnostics(&format!("people:\n{entries}{AGENTS}"))
}

#[test]
fn tells_person_handles_team_handles_and_emails_apart() {
    for person in [
        "@alice",
        "@Alice.Smith",
        "@a",
        "@0x-bot_2",
        "alice@acme.com",
        "a.b+c%d_e-f@mail.acme-corp.co.uk",
        "A@B.C",
    ] {
        assert_eq!(owner_kind(person), Some(OwnerKind::Person), "{person}");
    }
    for team in [
        "@acme/support",
        "@acme/eng/platform",
        "@a/b",
        "@Acme.Corp/team_1-x",
    ] {
        assert_eq!(owner_kind(team), Some(OwnerKind::Team), "{team}");
    }
    for bad in [
        "",
        "@",
        "alice",
        "acme/support",
        "@-alice",
        "@.alice",
        "@_alice",
        "@alice/",
        "@/support",
        "@acme//support",
        "@acme/-support",
        "@al ice",
        "@alice@acme.com",
        "@alice!",
        "@élise",
        " @alice",
        "alice@acme",
        "alice@.com",
        "alice@acme..com",
        "alice@acme.com.",
        "alice@ac_me.com",
        "al ice@acme.com",
        "@alice@acme.com",
        "a@b@acme.com",
        "alice@acme.com/x",
        "<alice@acme.com>",
    ] {
        assert_eq!(owner_kind(bad), None, "{bad:?}");
    }
}

#[test]
fn takes_owners_of_at_most_254_characters() {
    let handle = format!("@{}", "a".repeat(253));
    let team = format!("@acme/{}", "t".repeat(248));
    let email = format!("{}@acme.com", "a".repeat(245));
    for (owner, kind) in [
        (&handle, OwnerKind::Person),
        (&team, OwnerKind::Team),
        (&email, OwnerKind::Person),
    ] {
        assert_eq!(owner.len(), 254);
        assert_eq!(owner_kind(owner), Some(kind), "{owner}");
        assert_eq!(owner_kind(&format!("{owner}a")), None);
    }
}

#[test]
fn compares_owners_ascii_case_insensitively() {
    assert!(same_owner("@Alice", "@alice"));
    assert!(same_owner("@acme/Support", "@ACME/support"));
    assert!(same_owner("Alice@Acme.com", "alice@acme.COM"));
    assert!(!same_owner("@alice", "@alice2"));
    assert!(!same_owner("@alice", "alice"));
    assert!(!same_owner("@ÉLISE", "@élise"));
}

#[test]
fn defaults_the_audience_to_shared() {
    assert_eq!(Audience::default(), Audience::Shared);
    assert!(Audience::Shared.is_shared() && !Audience::Private.is_shared());
    assert_eq!(
        (Audience::Private.as_str(), Audience::Shared.as_str()),
        ("private", "shared")
    );
    assert_eq!(
        serde_json::to_value([Audience::Private, Audience::Shared]).unwrap(),
        json!(["private", "shared"])
    );
    let read: Audience = serde_json::from_value(json!("private")).unwrap();
    assert_eq!(read, Audience::Private);
}

#[test]
fn gives_each_resolved_agent_its_owner_as_written_and_its_audience() {
    let yaml = "version: 1
agents:
  reviewer:
    provider: fake
    owner: \"@Alice\"
    audience: private
    role: ./roles/reviewer.md
  triager:
    provider: fake
    owner: support@acme.com
    audience: shared
    role: ./roles/reviewer.md
  helper:
    provider: fake
    owner: \"@acme/support\"
    role: ./roles/reviewer.md
  intern:
    provider: fake
    role: ./roles/reviewer.md
";
    let (_dir, out) = resolve(yaml);
    assert_eq!(out.all_diagnostics(), vec![]);
    let found: Vec<(&str, Option<&str>, Audience)> = out
        .agents
        .iter()
        .map(|a| (a.spec.name.as_str(), a.owner.as_deref(), a.audience))
        .collect();
    assert_eq!(
        found,
        [
            ("reviewer", Some("@Alice"), Audience::Private),
            ("triager", Some("support@acme.com"), Audience::Shared),
            ("helper", Some("@acme/support"), Audience::Shared),
            ("intern", None, Audience::Shared),
        ]
    );
    let config = load(yaml).config.unwrap();
    let reviewer = &config.raw.agents["reviewer"];
    assert_eq!(reviewer.owner.as_deref(), Some("@Alice"));
    assert_eq!(reviewer.audience.as_deref(), Some("private"));
}

#[test]
fn loads_a_file_without_owners_people_or_state_as_before() {
    let yaml = format!("version: 1\n{AGENTS}");
    let out = load(&yaml);
    assert_eq!(out.diagnostics, vec![]);
    let config = out.config.unwrap();
    assert_eq!(config.raw.state, None);
    assert!(config.raw.people.is_empty());
    assert_eq!(config.state_config(), StateConfig::Local);
    assert_eq!(config.people(), IndexMap::new());
    let reviewer = &config.raw.agents["reviewer"];
    assert_eq!((&reviewer.owner, &reviewer.audience), (&None, &None));
    let (_dir, resolution) = resolve(&yaml);
    assert_eq!(resolution.all_diagnostics(), vec![]);
    let agent = &resolution.agents[0];
    assert_eq!((&agent.owner, agent.audience), (&None, Audience::Shared));
}

#[test]
fn takes_an_email_a_person_handle_or_a_team_as_owner() {
    for owner in ["\"@alice\"", "'@acme/support'", "alice@acme.com"] {
        assert_eq!(
            diagnostics(&agent(&format!("    owner: {owner}\n"))),
            vec![]
        );
    }
}

#[test]
fn reports_a_bad_owner_and_suggests_quotes_when_it_only_lacks_its_at() {
    let bad = |owner: &str, message: &str, fix: &str| {
        let yaml = agent(&format!("    owner: {owner}\n"));
        let (_dir, out) = resolve(&yaml);
        assert!(out.agents.is_empty(), "{owner}");
        assert_eq!(
            out.all_diagnostics(),
            vec![
                Diagnostic::error("owner/format", message)
                    .with_fix(fix)
                    .with_agent("reviewer")
                    .with_path(path(&["agents", "reviewer", "owner"]))
                    .with_location(at(4, 5))
            ],
            "{owner}"
        );
    };
    bad(
        "alice",
        "\"alice\" isn't an email, a @handle or a @org/team",
        "write owner: \"@alice\", with the quotes",
    );
    bad(
        "acme/support",
        "\"acme/support\" isn't an email, a @handle or a @org/team",
        "write owner: \"@acme/support\", with the quotes",
    );
    bad(
        "alice smith",
        "\"alice smith\" isn't an email, a @handle or a @org/team",
        OWNER_FORMAT,
    );
    bad(
        "\"@alice!\"",
        "\"@alice!\" isn't an email, a @handle or a @org/team",
        OWNER_FORMAT,
    );
    bad(
        "alice@acme",
        "\"alice@acme\" isn't an email, a @handle or a @org/team",
        OWNER_FORMAT,
    );
    // With its `@`, it would be 255 characters long.
    let long = "a".repeat(254);
    bad(
        &long,
        &format!("\"{long}\" isn't an email, a @handle or a @org/team"),
        OWNER_FORMAT,
    );
    // Quotes and backslashes are escaped (DECISIONS 130 (e)).
    bad(
        "\"a\\\"b\"",
        "\"a\\\"b\" isn't an email, a @handle or a @org/team",
        OWNER_FORMAT,
    );
    bad(
        "'a\\b'",
        "\"a\\\\b\" isn't an email, a @handle or a @org/team",
        OWNER_FORMAT,
    );
    // A pasted token is never quoted, in the message or the fix (DECISIONS 129 R7), and one that
    // would be a valid handle or team is refused all the same (DECISIONS 130 (b)).
    for owner in [
        SECRET.to_string(),
        format!("\"@{SECRET}\""),
        format!("\"@{SECRET}/x\""),
        format!("\"@acme/{SECRET}\""),
    ] {
        bad(
            &owner,
            "isn't an email, a @handle or a @org/team (it looks like it holds a secret, so it isn't shown)",
            OWNER_FORMAT,
        );
    }
}

#[test]
fn names_the_flag_a_bad_owner_came_from() {
    assert_eq!(check_owner("@alice", Some("--add")), None);
    assert_eq!(check_owner("@acme/support", Some("--add")), None);
    assert_eq!(check_owner("alice@acme.com", Some("--owner")), None);
    assert_eq!(
        check_owner("alice", Some("--add")),
        Some(
            Diagnostic::error(
                "owner/format",
                "\"alice\" (from --add) isn't an email, a @handle or a @org/team"
            )
            .with_fix("pass it quoted, for example --add '@alice'")
        )
    );
    assert_eq!(
        check_owner("alice", Some("--owner")).and_then(|d| d.fix),
        Some("pass it quoted, for example --owner '@alice'".to_string())
    );
    assert_eq!(
        check_owner("alice smith", Some("--owner")),
        Some(
            Diagnostic::error(
                "owner/format",
                "\"alice smith\" (from --owner) isn't an email, a @handle or a @org/team"
            )
            .with_fix(OWNER_FORMAT)
        )
    );
    assert_eq!(
        check_owner(SECRET, Some("--owner")),
        Some(
            Diagnostic::error(
                "owner/format",
                "the --owner value isn't an email, a @handle or a @org/team (it looks like it holds a secret, so it isn't shown)"
            )
            .with_fix(OWNER_FORMAT)
        )
    );
    // A secret-looking handle is refused, whatever flag it came from (DECISIONS 130 (b)).
    for flag in ["--owner", "--add"] {
        assert_eq!(
            check_owner(&format!("@{SECRET}"), Some(flag)),
            Some(
                Diagnostic::error(
                    "owner/format",
                    format!("the {flag} value isn't an email, a @handle or a @org/team (it looks like it holds a secret, so it isn't shown)")
                )
                .with_fix(OWNER_FORMAT)
            )
        );
    }
    assert_eq!(
        check_owner("alice", None).map(|d| d.message),
        Some("\"alice\" isn't an email, a @handle or a @org/team".into())
    );
}

#[test]
fn reports_an_unknown_audience() {
    // A pasted token is never quoted (DECISIONS 129 R7).
    let hidden = "(it looks like it holds a secret, so it isn't shown)";
    for (audience, shown) in [
        ("team", "\"team\""),
        ("Private", "\"Private\""),
        ("\"\"", "\"\""),
        (SECRET, hidden),
    ] {
        let (_dir, out) = resolve(&agent(&format!(
            "    owner: \"@alice\"\n    audience: {audience}\n"
        )));
        assert!(out.agents.is_empty());
        assert_eq!(
            out.all_diagnostics(),
            vec![
                Diagnostic::error("audience/unknown", format!("unknown audience {shown}"))
                    .with_fix("use private or shared")
                    .with_agent("reviewer")
                    .with_path(path(&["agents", "reviewer", "audience"]))
                    .with_location(at(5, 5))
            ]
        );
    }
}

#[test]
fn suggests_quotes_for_an_owner_written_with_a_bare_at() {
    let syntax = |yaml: &str, line, col, fix: &str| {
        assert_eq!(
            load(yaml).diagnostics,
            vec![
                Diagnostic::error("config/syntax", "unexpected character: `@'")
                    .with_fix(fix)
                    .with_location(at(line, col))
            ],
            "{yaml}"
        );
    };
    syntax(&agent("    owner: @alice\n"), 4, 12, QUOTE_OWNER);
    syntax(
        &agent("    owner:   @bob  # see: docs\n"),
        4,
        14,
        QUOTE_OWNER,
    );
    syntax(
        "agents:\n  reviewer: { provider: fake, owner: @alice, role: x }\n",
        2,
        38,
        QUOTE_OWNER,
    );
    syntax("agents:\n  - owner: @alice\n", 2, 12, QUOTE_OWNER);
    syntax(&agent("    \"owner\": @alice\n"), 4, 14, QUOTE_OWNER);
    // M3's fix stays for every other key.
    syntax(
        "agents:\n  reviewer:\n    provider: @escadre/codex\n",
        3,
        15,
        "quote it: provider: \"@escadre/codex\"",
    );
    syntax(
        "people:\n  \"@alice\":\n    slack: @U024BE7LH\n",
        3,
        12,
        "quote it: slack: \"@U024BE7LH\"",
    );
    // A person key is a key, not a value: the fix shows it quoted, colon after.
    syntax(
        "people:\n  @alice:\n    slack: U024BE7LH\n",
        2,
        3,
        "quote it: \"@alice\":",
    );
    syntax(
        "people:\n  @alice: { slack: U024BE7LH }  # me\n",
        2,
        3,
        "quote it: \"@alice\":",
    );
    // The same for a key outside people, M8's `quote it: "@bot:"` corrected (DECISIONS 130 (d)).
    syntax(
        "agents:\n  @bot:\n    provider: fake\n",
        2,
        3,
        "quote it: \"@bot\":",
    );
    // A secret-looking key is never quoted (DECISIONS 130 (d)).
    let hidden = "quote the key (it looks like it holds a secret, so it isn't shown)";
    syntax(
        &format!("people:\n  @{SECRET}:\n    slack: U024BE7LH\n"),
        2,
        3,
        hidden,
    );
    syntax(
        &format!("people:\n  @{SECRET}: {{ slack: U024BE7LH }}\n"),
        2,
        3,
        hidden,
    );
}

#[test]
fn reads_people_in_order_with_their_ids_as_text() {
    let yaml = format!(
        "people:\n  \"@bob\":\n    telegram: \"987654321\"\n  \"@Alice\":\n    slack: U024BE7LH\n    telegram: 123456789\n  carol@acme.com: {{}}\n  \"@dan\":\n    slack: W0123ABCD\n    telegram: 1234567890123456789\n{AGENTS}"
    );
    assert_eq!(diagnostics(&yaml), vec![]);
    let person = |slack: Option<&str>, telegram: Option<&str>| Person {
        slack: slack.map(String::from),
        telegram: telegram.map(String::from),
    };
    let read = load(&yaml).config.unwrap().people();
    let expected: IndexMap<String, Person> = [
        ("@bob", person(None, Some("987654321"))),
        ("@Alice", person(Some("U024BE7LH"), Some("123456789"))),
        ("carol@acme.com", Person::default()),
        (
            "@dan",
            person(Some("W0123ABCD"), Some("1234567890123456789")),
        ),
    ]
    .into_iter()
    .map(|(key, p)| (key.to_string(), p))
    .collect();
    assert_eq!(read, expected);
    let alice = &read["@Alice"];
    assert_eq!(alice.id(ChannelKind::Slack), Some("U024BE7LH"));
    assert_eq!(alice.id(ChannelKind::Telegram), Some("123456789"));
    assert_eq!(read["@bob"].id(ChannelKind::Slack), None);
}

#[test]
fn takes_emails_and_person_handles_as_people_keys() {
    let format = |key: &str, fix: &str| {
        vec![
            Diagnostic::error(
                "people/format",
                format!("people key \"{key}\" isn't an email or a @handle"),
            )
            .with_fix(fix)
            .with_path(path(&["people", key]))
            .with_location(at(2, 3)),
        ]
    };
    assert_eq!(
        people("  alice:\n    slack: U024BE7LH\n"),
        format("alice", "write \"@alice\", with the quotes")
    );
    assert_eq!(
        people("  alice smith: {}\n"),
        format("alice smith", "use an email, or a quoted \"@handle\"")
    );
    assert_eq!(
        people("  acme/support: {}\n"),
        format("acme/support", "use an email, or a quoted \"@handle\"")
    );
    // A pasted token is never quoted, in the message or the fix (DECISIONS 129 R7).
    assert_eq!(
        people(&format!("  {SECRET}: {{}}\n")),
        vec![
            Diagnostic::error(
                "people/format",
                "people key isn't an email or a @handle (it looks like it holds a secret, so it isn't shown)",
            )
            .with_fix("use an email, or a quoted \"@handle\"")
            .with_path(path(&["people"]))
            .with_location(at(2, 3))
        ]
    );
    // Quotes and backslashes are escaped (DECISIONS 130 (e)).
    assert_eq!(
        people("  \"a\\\"b\\\\c\": {}\n"),
        vec![
            Diagnostic::error(
                "people/format",
                "people key \"a\\\"b\\\\c\" isn't an email or a @handle",
            )
            .with_fix("use an email, or a quoted \"@handle\"")
            .with_path(path(&["people", "a\"b\\c"]))
            .with_location(at(2, 3))
        ]
    );
}

/// `people/format` for a key at `line` that is a handle or an email but looks like it holds a
/// secret (DECISIONS 132).
fn secret_person(line: usize) -> Diagnostic {
    Diagnostic::error(
        "people/format",
        "people key isn't an email or a @handle (it looks like it holds a secret, so it isn't shown)",
    )
    .with_fix("use an email, or a quoted \"@handle\"")
    .with_path(path(&["people"]))
    .with_location(at(line, 3))
}

/// DECISIONS 132: a key that is a valid handle or email but looks like it holds a secret is
/// refused, hidden, so it never reaches plan, state, channels or the remote.
#[test]
fn refuses_a_secret_looking_person_in_people() {
    for key in [format!("\"@{SECRET}\""), format!("{SECRET}@example.com")] {
        assert_eq!(
            people(&format!("  {key}:\n    slack: U024BE7LH\n")),
            vec![secret_person(2)],
            "{key}"
        );
    }
}

/// DECISIONS 130 (a): a `people` key that looks like it holds a secret is never shown, in a
/// message or in a path; each row still points at the key.
#[test]
fn never_shows_a_secret_looking_people_key() {
    let handle = format!("@{SECRET}");
    assert_eq!(
        people(&format!("  \"{handle}/x\": {{}}\n")),
        vec![
            Diagnostic::error(
                "people/team",
                "a people key is a team, and people lists persons (it looks like it holds a secret, so it isn't shown)"
            )
            .with_fix("remove it from people")
            .with_path(path(&["people"]))
            .with_location(at(2, 3))
        ]
    );
    // A secret-looking key is refused (DECISIONS 132); a later spelling of it is a duplicate
    // that hides the first.
    let upper = handle.to_uppercase();
    assert_eq!(
        people(&format!("  \"{handle}\": {{}}\n  \"{upper}\": {{}}\n")),
        vec![
            secret_person(2),
            Diagnostic::error(
                "people/duplicate",
                "two people keys are the same person (they look like they hold a secret, so they aren't shown)",
            )
            .with_fix("keep one")
            .with_path(path(&["people"]))
            .with_location(at(3, 3)),
        ]
    );
    assert_eq!(
        people(&format!("  \"{upper}\": {{}}\n  \"{handle}\": {{}}\n")),
        vec![secret_person(3)]
    );
    // A refused key takes no part in `people/duplicate-id`.
    assert_eq!(
        people(&format!(
            "  \"@alice\":\n    slack: U024BE7LH\n  \"{handle}\":\n    slack: U024BE7LH\n"
        )),
        vec![secret_person(4)]
    );
    assert_eq!(
        people(&format!(
            "  \"{handle}\":\n    slack: U024BE7LH\n  \"@bob\":\n    slack: U024BE7LH\n"
        )),
        vec![secret_person(2)]
    );
    assert_eq!(
        people(&format!(
            "  \"{handle}\":\n    slack: bob\n    telegram: \"@bob\"\n"
        )),
        vec![
            secret_person(2),
            Diagnostic::error("people/bad-id", "\"bob\" isn't a Slack member ID")
                .with_fix(
                    "copy the member ID from the person's Slack profile, for example U024BE7LH"
                )
                .with_path(path(&["people"]))
                .with_location(at(3, 5)),
            Diagnostic::error("people/bad-id", "\"@bob\" isn't a Telegram user ID")
                .with_fix("use the numeric ID, for example 123456789")
                .with_path(path(&["people"]))
                .with_location(at(4, 5)),
        ]
    );
}

#[test]
fn refuses_a_team_in_people() {
    assert_eq!(
        people("  \"@acme/support\":\n    slack: U024BE7LH\n"),
        vec![
            Diagnostic::error(
                "people/team",
                "\"@acme/support\" is a team, and people lists persons"
            )
            .with_fix("remove it from people")
            .with_path(path(&["people", "@acme/support"]))
            .with_location(at(2, 3))
        ]
    );
}

#[test]
fn refuses_the_same_person_twice_whatever_the_case() {
    let twice = |entries: &str, first: &str, second: &str| {
        assert_eq!(
            people(entries),
            vec![
                Diagnostic::error(
                    "people/duplicate",
                    format!("\"{first}\" and \"{second}\" are the same person"),
                )
                .with_fix("keep one")
                .with_path(path(&["people", second]))
                .with_location(at(4, 3))
            ]
        );
    };
    twice(
        "  \"@Alice\":\n    slack: U024BE7LH\n  \"@alice\":\n    slack: U024BE7LH\n",
        "@Alice",
        "@alice",
    );
    twice(
        "  Alice@acme.com: {}\n  \"@alice\": {}\n  alice@ACME.com: {}\n",
        "Alice@acme.com",
        "alice@ACME.com",
    );
}

#[test]
fn checks_slack_member_ids_and_telegram_user_ids() {
    let slack = |id: &str| {
        Diagnostic::error("people/bad-id", format!("\"{id}\" isn't a Slack member ID"))
            .with_fix("copy the member ID from the person's Slack profile, for example U024BE7LH")
            .with_path(path(&["people", "@bob", "slack"]))
            .with_location(at(3, 5))
    };
    let telegram = |id: &str| {
        Diagnostic::error(
            "people/bad-id",
            format!("\"{id}\" isn't a Telegram user ID"),
        )
        .with_fix("use the numeric ID, for example 123456789")
        .with_path(path(&["people", "@bob", "telegram"]))
        .with_location(at(4, 5))
    };
    assert_eq!(
        people("  \"@bob\":\n    slack: bob\n    telegram: \"@bob\"\n"),
        vec![slack("bob"), telegram("@bob")]
    );
    for (slack_id, telegram_id) in [
        ("C0123456789", "-1001234567890"),
        ("U02", "0123"),
        ("u024be7lh", "12345678901234567890"),
        ("U024-BE7LH", "12 34"),
    ] {
        assert_eq!(
            people(&format!(
                "  \"@bob\":\n    slack: \"{slack_id}\"\n    telegram: \"{telegram_id}\"\n"
            )),
            vec![slack(slack_id), telegram(telegram_id)]
        );
    }
    assert_eq!(
        people("  \"@bob\":\n    slack: U024BE7LH\n    telegram: -42\n"),
        vec![telegram("-42")]
    );
    // A pasted token is never quoted (DECISIONS 129 R7).
    let hidden = |d: Diagnostic, kind: &str, title: &str| Diagnostic {
        message: format!(
            "the {kind} value isn't a {title} (it looks like it holds a secret, so it isn't shown)"
        ),
        ..d
    };
    assert_eq!(
        people(&format!(
            "  \"@bob\":\n    slack: {SECRET}\n    telegram: {SECRET}\n"
        )),
        vec![
            hidden(slack(SECRET), "slack", "Slack member ID"),
            hidden(telegram(SECRET), "telegram", "Telegram user ID"),
        ]
    );
}

#[test]
fn refuses_one_id_for_two_people() {
    let duplicate = |id: &str, second: &str, kind: &str, line| {
        Diagnostic::error(
            "people/duplicate-id",
            format!("{id} belongs to both @alice and {second}"),
        )
        .with_path(path(&["people", second, kind]))
        .with_location(at(line, 5))
    };
    assert_eq!(
        people(
            "  \"@alice\":\n    slack: U024BE7LH\n    telegram: 123456789\n  \"@bob\":\n    slack: U024BE7LH\n    telegram: \"123456789\"\n  \"@carol\":\n    slack: U0CAROL01\n    telegram: 123456789\n"
        ),
        vec![
            duplicate("U024BE7LH", "@bob", "slack", 6),
            duplicate("123456789", "@bob", "telegram", 7),
            duplicate("123456789", "@carol", "telegram", 10),
        ]
    );
    // Slack and Telegram IDs never clash with each other.
    assert_eq!(
        people(
            "  \"@alice\":\n    slack: U024BE7LH\n  \"@bob\":\n    slack: U0BOB0001\n    telegram: 123456789\n"
        ),
        vec![]
    );
}

#[test]
fn reads_the_state_backend_and_fills_in_the_git_defaults() {
    let state = |yaml: &str| {
        let yaml = format!("{yaml}{AGENTS}");
        assert_eq!(diagnostics(&yaml), vec![], "{yaml}");
        load(&yaml).config.unwrap().state_config()
    };
    let git = |remote: &str, prefix: &str| StateConfig::Git {
        remote: remote.into(),
        prefix: prefix.into(),
    };
    assert_eq!(state(""), StateConfig::Local);
    assert_eq!(state("state:\n  backend: local\n"), StateConfig::Local);
    assert_eq!(
        state("state:\n  backend: git\n"),
        git("origin", "refs/escadre")
    );
    assert_eq!(
        state("state:\n  backend: git\n  remote: upstream\n  prefix: refs/escadre/eu\n"),
        git("upstream", "refs/escadre/eu")
    );
    assert_eq!(
        state("state: { backend: git, prefix: refs/heads/escadre }\n"),
        git("origin", "refs/heads/escadre")
    );
}

#[test]
fn allows_remote_and_prefix_under_the_git_backend_only() {
    let unknown = |key: &str, fix: Option<&str>, line| {
        let d = Diagnostic::error("config/unknown-key", format!("unknown key \"{key}\""))
            .with_path(path(&["state", key]))
            .with_location(at(line, 3));
        match fix {
            Some(fix) => d.with_fix(fix),
            None => d,
        }
    };
    assert_eq!(
        load(&format!(
            "state:\n  backend: local\n  remote: origin\n  prefix: refs/escadre\n{AGENTS}"
        ))
        .diagnostics,
        vec![unknown("remote", None, 3), unknown("prefix", None, 4)]
    );
    assert_eq!(
        load(&format!(
            "state:\n  backend: git\n  remot: origin\n  prefx: refs/escadre\n{AGENTS}"
        ))
        .diagnostics,
        vec![
            unknown("remot", Some("did you mean \"remote\"?"), 3),
            unknown("prefx", Some("did you mean \"prefix\"?"), 4)
        ]
    );
    assert_eq!(
        load(&format!("state:\n  remote: origin\n{AGENTS}")).diagnostics,
        vec![
            Diagnostic::error("config/missing-key", "state is missing \"backend\"")
                .with_path(path(&["state"]))
                .with_location(at(1, 1))
        ]
    );
    let messages = |yaml: &str| -> Vec<String> {
        load(&format!("{yaml}{AGENTS}"))
            .diagnostics
            .into_iter()
            .map(|d| d.message)
            .collect()
    };
    assert_eq!(messages("state: git\n"), ["state should be a map"]);
    assert_eq!(
        messages("state:\n  backend: git\n  remote: 3\n"),
        ["state.remote should be a string"]
    );
}

#[test]
fn refuses_an_unknown_state_backend() {
    assert_eq!(
        load(&format!(
            "state:\n  backend: s3\n  bucket: agents\n{AGENTS}"
        ))
        .diagnostics,
        vec![
            Diagnostic::error("state/unknown-backend", "unknown state backend \"s3\"")
                .with_fix("use local or git")
                .with_path(path(&["state", "backend"]))
                .with_location(at(2, 3))
        ]
    );
}

#[test]
fn quotes_an_unknown_state_backend_like_every_other_value() {
    // DECISIONS 129 R7: escaped, and hidden when it looks like a secret.
    let backend = |value: &str| {
        let config = format!("state:\n  backend: '{value}'\n{AGENTS}");
        load(&config).diagnostics[0].message.clone()
    };
    assert_eq!(backend("s\"3"), "unknown state backend \"s\\\"3\"");
    assert_eq!(
        backend("ghp_0123456789abcdefghijABCDEFGHIJ012345"),
        "unknown state backend (it looks like it holds a secret, so it isn't shown)"
    );
}

#[test]
fn takes_remote_names_urls_and_paths() {
    let long = "r".repeat(1000);
    for remote in [
        "origin",
        "up-stream.1",
        "Origin_2",
        "https://github.com/acme/agents.git",
        "https://github.com/acme/agents@v2.git",
        "ssh://git@github.com/acme/agents.git",
        "ssh://git@[::1]:22/acme/agents.git",
        "git@github.com:acme/agents.git",
        "../agents.git",
        "/srv/git/agents.git",
        "file:///srv/git/agents.git",
        &long,
    ] {
        assert_eq!(
            git_state(&format!("  remote: \"{remote}\"\n")),
            vec![],
            "{remote}"
        );
    }
}

#[test]
fn refuses_a_remote_that_could_become_an_option_or_isnt_one_word() {
    let long = "r".repeat(1001);
    for (written, remote) in [
        ("\"-uorigin\"", "-uorigin"),
        ("--upload-pack=touch", "--upload-pack=touch"),
        ("\"\"", ""),
        ("\"my origin\"", "my origin"),
        ("\"origin\\t\"", "origin\t"),
        ("\"origin\\n\"", "origin\n"),
        ("\"ori\\x7fgin\"", "ori\u{7f}gin"),
        (&long, &long),
    ] {
        assert_eq!(
            git_state(&format!("  remote: {written}\n")),
            vec![
                Diagnostic::error(
                    "state/bad-remote",
                    format!("\"{remote}\" isn't a git remote")
                )
                .with_fix("use a remote name like origin, or a URL")
                .with_path(path(&["state", "remote"]))
                .with_location(at(3, 3))
            ],
            "{written}"
        );
    }
    // A pasted token is never quoted (DECISIONS 129 R7).
    assert_eq!(
        git_state(&format!("  remote: \"token {SECRET}\"\n")),
        vec![
            Diagnostic::error(
                "state/bad-remote",
                "state.remote isn't a git remote (it looks like it holds a secret, so it isn't shown)"
            )
            .with_fix("use a remote name like origin, or a URL")
            .with_path(path(&["state", "remote"]))
            .with_location(at(3, 3))
        ]
    );
}

#[test]
fn refuses_credentials_in_a_remote_url_without_quoting_it() {
    for remote in [
        "https://SECRET@github.com/acme/agents.git",
        "http://me:SECRET@host/x",
        "http://SECRET@host/x",
        "HTTPS://x-access-token:SECRET@github.com/acme/agents.git",
        "https://@host/x",
        "ssh://me:SECRET@host/x",
        "git+ssh://me:SECRET@host:22/x",
        "https://SEC RET@host/x",
        " https://SECRET@host/x",
        "-https://SECRET@host/x",
        "+http://SECRET@h/x",
    ] {
        let found = git_state(&format!("  remote: \"{remote}\"\n"));
        assert_eq!(
            found,
            vec![
                Diagnostic::error(
                    "state/remote-credentials",
                    "state.remote has credentials in it"
                )
                .with_fix("remove them from the URL, git reads them from its credential helper")
                .with_path(path(&["state", "remote"]))
                .with_location(at(3, 3))
            ],
            "{remote}"
        );
    }
}

#[test]
fn takes_prefixes_of_lowercase_ref_names() {
    let a = "a".repeat(63);
    let longest = format!("refs/{a}/{a}/{a}/abc");
    assert_eq!(longest.len(), 200);
    for prefix in [
        "refs/escadre",
        "refs/escadre/eu",
        "refs/heads/escadre",
        "refs/0/b-1/c0",
        "refs/states/locks",
        "refs/escadre-state",
        &longest,
    ] {
        assert_eq!(
            git_state(&format!("  prefix: {prefix}\n")),
            vec![],
            "{prefix}"
        );
    }
}

#[test]
fn refuses_prefixes_that_tags_remotes_or_another_files_state_would_clash_with() {
    let a = "a".repeat(63);
    let too_long = format!("refs/{a}/{a}/{a}/abcd");
    let wide = format!("refs/{}", "s".repeat(64));
    for prefix in [
        "refs/escadre/state/eu",
        "refs/state",
        "refs/escadre/lock",
        "refs/lock/eu",
        "refs/tags/escadre",
        "refs/tags",
        "refs/remotes/origin/escadre",
        "refs/remotes",
        "refs",
        "refs/",
        "refs//escadre",
        "refs/escadre/",
        "refs/Escadre",
        "refs/-escadre",
        "refs/escadre_eu",
        "refs/escadre.eu",
        "escadre",
        "/refs/escadre",
        "heads/escadre",
        &wide,
        &too_long,
    ] {
        assert_eq!(
            git_state(&format!("  prefix: \"{prefix}\"\n")),
            vec![
                Diagnostic::error(
                    "state/bad-prefix",
                    format!("\"{prefix}\" isn't a valid state prefix")
                )
                .with_fix(
                    "use refs/ and lowercase names other than state and lock, for example refs/escadre/eu"
                )
                .with_path(path(&["state", "prefix"]))
                .with_location(at(3, 3))
            ],
            "{prefix}"
        );
    }
    // A pasted token is never quoted (DECISIONS 129 R7).
    assert_eq!(
        git_state(&format!("  prefix: {SECRET}\n")),
        vec![
            Diagnostic::error(
                "state/bad-prefix",
                "state.prefix isn't a valid state prefix (it looks like it holds a secret, so it isn't shown)"
            )
            .with_fix("use refs/ and lowercase names other than state and lock, for example refs/escadre/eu")
            .with_path(path(&["state", "prefix"]))
            .with_location(at(3, 3))
        ]
    );
}

#[test]
fn reports_state_people_and_agent_rows_in_file_order_with_an_agent_only_for_agents() {
    let yaml = "state:
  backend: git
  remote: -x
  prefix: refs/tags/x
people:
  alice: {}
agents:
  reviewer:
    provider: fake
    owner: alice
    audience: team
    role: ./roles/reviewer.md
";
    let found: Vec<(String, Option<String>)> = diagnostics(yaml)
        .into_iter()
        .map(|d| (d.code, d.agent))
        .collect();
    let reviewer = || Some("reviewer".to_string());
    assert_eq!(
        found,
        [
            ("state/bad-remote".into(), None),
            ("state/bad-prefix".into(), None),
            ("people/format".into(), None),
            ("owner/format".into(), reviewer()),
            ("audience/unknown".into(), reviewer()),
        ]
    );
}

#[test]
fn describes_state_people_owner_and_audience_in_the_json_schema() {
    let schema = config_json_schema();
    let keys = |value: &serde_json::Value| -> Vec<String> {
        value["properties"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect()
    };
    assert_eq!(
        keys(&schema),
        [
            "version", "state", "targets", "tools", "channels", "people", "agents"
        ]
    );
    assert_eq!(schema["required"], json!(["agents"]));
    let agent = &schema["properties"]["agents"]["additionalProperties"];
    assert_eq!(
        keys(agent)[..5],
        ["provider", "owner", "audience", "on", "role"]
    );
    assert_eq!(agent["properties"]["owner"], json!({ "type": "string" }));
    assert_eq!(agent["required"], json!(["provider", "role"]));
    let state = &schema["properties"]["state"];
    assert_eq!(
        state,
        &json!({
            "oneOf": [
                {
                    "type": "object",
                    "properties": { "backend": { "const": "local" } },
                    "required": ["backend"],
                    "additionalProperties": false
                },
                {
                    "type": "object",
                    "properties": {
                        "backend": { "const": "git" },
                        "remote": { "type": "string" },
                        "prefix": { "type": "string" }
                    },
                    "required": ["backend"],
                    "additionalProperties": false
                }
            ]
        })
    );
    assert_eq!(
        schema["properties"]["people"],
        json!({
            "type": "object",
            "additionalProperties": {
                "type": "object",
                "properties": {
                    "slack": { "type": "string" },
                    "telegram": { "type": ["integer", "string"] }
                },
                "additionalProperties": false
            }
        })
    );
}

#[test]
fn puts_new_sections_after_state_and_before_people() {
    let entry = |section, name: &str, fields: &[(&str, &str)]| NewEntry {
        section,
        name: name.into(),
        fields: fields
            .iter()
            .map(|(key, value)| (key.to_string(), Field::Scalar(value.to_string())))
            .collect(),
    };
    let text = "state:\n  backend: git\n\npeople:\n  \"@alice\": {}\n\nagents: {}\n";
    let entries = [
        entry(Section::Tools, "github", &[("command", "npx")]),
        entry(
            Section::Channels,
            "alerts",
            &[("type", "telegram"), ("token", "${ALERTS_BOT_TOKEN}")],
        ),
    ];
    assert_eq!(
        add_entries(Some(text), &entries, "escadre.yaml").unwrap(),
        "state:\n  backend: git\n\ntools:\n  github:\n    command: npx\n\nchannels:\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n\npeople:\n  \"@alice\": {}\n\nagents: {}\n"
    );
}

const OWNER_MISSING_FIX: &str = "add owner: \"@you\" or owner: you@example.com to each agent";

/// `root` (root keys before `agents`), then one `fake` agent per name, with its owner if given.
fn crew(root: &str, agents: &[(&str, Option<&str>)]) -> String {
    let mut yaml = format!("{root}agents:\n");
    for (name, owner) in agents {
        yaml.push_str(&format!("  {name}:\n    provider: fake\n"));
        if let Some(owner) = owner {
            yaml.push_str(&format!("    owner: \"{owner}\"\n"));
        }
        yaml.push_str("    role: ./roles/reviewer.md\n");
    }
    yaml
}

/// `owner_missing` and `team_features` of `yaml`, which must load cleanly.
fn missing(yaml: &str, strict: bool) -> (bool, Option<Diagnostic>) {
    let out = load(yaml);
    assert_eq!(out.diagnostics, vec![], "{yaml}");
    let config = out.config.unwrap();
    (team_features(&config), owner_missing(&config, strict))
}

/// Just the message of `owner_missing` without `--strict`.
fn missing_message(yaml: &str) -> Option<String> {
    missing(yaml, false).1.map(|d| d.message)
}

#[test]
fn names_the_one_agent_without_an_owner_at_its_name() {
    let yaml = crew("", &[("reviewer", Some("@alice")), ("triager", None)]);
    assert_eq!(
        missing(&yaml, false),
        (
            true,
            Some(
                Diagnostic::warning("owner/missing", "triager has no owner")
                    .with_fix(OWNER_MISSING_FIX)
                    .with_path(path(&["agents", "triager"]))
                    .with_location(at(6, 3))
            )
        )
    );
}

#[test]
fn lists_agents_without_an_owner_in_config_order_and_counts_past_five() {
    let unowned = |names: &[&str]| {
        let agents: Vec<(&str, Option<&str>)> = names.iter().map(|n| (*n, None)).collect();
        missing_message(&crew("people: {}\n", &agents))
    };
    assert_eq!(
        unowned(&["reviewer", "triager"]).as_deref(),
        Some("reviewer and triager have no owner")
    );
    assert_eq!(
        unowned(&["e", "d", "c", "b", "a"]).as_deref(),
        Some("e, d, c, b and a have no owner")
    );
    assert_eq!(
        unowned(&["a", "b", "c", "d", "e", "f"]).as_deref(),
        Some("a, b, c, d, e and 1 more have no owner")
    );
    assert_eq!(
        unowned(&["a", "b", "c", "d", "e", "f", "g"]).as_deref(),
        Some("a, b, c, d, e and 2 more have no owner")
    );
    // Owned agents are skipped, and the path is the first agent without one.
    let yaml = crew(
        "",
        &[
            ("lead", Some("lead@acme.com")),
            ("triager", None),
            ("helper", Some("@acme/support")),
            ("reviewer", None),
        ],
    );
    let found = missing(&yaml, false).1.unwrap();
    assert_eq!(found.message, "triager and reviewer have no owner");
    assert_eq!(found.path, path(&["agents", "triager"]));
    assert_eq!(found.agent, None);
}

#[test]
fn says_nothing_about_owners_without_team_features() {
    let unowned = [("reviewer", None), ("triager", None)];
    assert_eq!(missing(&crew("", &unowned), false), (false, None));
    assert_eq!(
        missing(&crew("version: 1\n", &unowned), false),
        (false, None)
    );
    // The local backend, written out, isn't a team feature.
    assert_eq!(
        missing(&crew("state:\n  backend: local\n", &unowned), false),
        (false, None)
    );
}

#[test]
fn turns_on_with_an_owner_people_or_the_git_backend_alone() {
    for (root, lead) in [
        ("", Some("@alice")),
        // A bad owner still sets one: `owner/format` reports it.
        ("", Some("alice")),
        ("people: {}\n", None),
        ("people:\n  \"@bob\":\n    slack: U024BE7LH\n", None),
        ("state:\n  backend: git\n", None),
    ] {
        let yaml = crew(root, &[("reviewer", None), ("lead", lead)]);
        let expected = match lead {
            Some(_) => "reviewer has no owner",
            None => "reviewer and lead have no owner",
        };
        assert!(missing(&yaml, false).0, "{yaml}");
        assert_eq!(missing_message(&yaml).as_deref(), Some(expected), "{yaml}");
    }
}

#[test]
fn makes_a_missing_owner_an_error_under_strict_with_or_without_team_features() {
    let error = |message: &str, agent: &str, line: usize| {
        Some(
            Diagnostic::error("owner/missing", message)
                .with_fix(OWNER_MISSING_FIX)
                .with_path(path(&["agents", agent]))
                .with_location(at(line, 3)),
        )
    };
    assert_eq!(
        missing(&crew("", &[("reviewer", None)]), true),
        (false, error("reviewer has no owner", "reviewer", 2))
    );
    let yaml = crew(
        "state:\n  backend: git\n",
        &[
            ("reviewer", Some("@alice")),
            ("triager", None),
            ("helper", None),
        ],
    );
    assert_eq!(
        missing(&yaml, true),
        (
            true,
            error("triager and helper have no owner", "triager", 8)
        )
    );
}

#[test]
fn says_nothing_when_every_agent_has_an_owner() {
    let yaml = crew(
        "people: {}\n",
        &[
            ("reviewer", Some("@alice")),
            ("triager", Some("support@acme.com")),
        ],
    );
    assert_eq!(missing(&yaml, false), (true, None));
    assert_eq!(missing(&yaml, true), (true, None));
    assert_eq!(missing("agents: {}\n", true), (false, None));
}
