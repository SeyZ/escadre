//! `state push`'s file checks (M9 spec §7.10 steps 1 to 3, §4.3): only state, strictly, and never
//! anything that looks like a secret. And the ids only Escadre writes (DECISIONS 127 (c)).

mod common;

use common::{
    CLOUD, MemoryHosts, cloud, config_path, fake, on_target, resolver, target, test_host,
    write_config,
};
use escadre_core::{State, compute_plan, load_config, read_pushed, resolve_config};
use escadre_provider::{Diagnostic, Error, Resource};
use serde_json::{Value, json};

/// A state holding every field M4, M6 and M9 write. `@HASH@` is a sha256 digest.
const FULL: &str = r#"{
  "version": 1,
  "agents": {
    "reviewer": {
      "provider": "claude-code",
      "target": "ops",
      "owner": "@alice",
      "audience": "private",
      "rights": { "allow": ["files.read"], "ask": [], "deny": ["shell"] },
      "listens": ["support"],
      "inputs": { "model": "@HASH@", "role": "@HASH@" },
      "resources": {
        "ssh://agents-1.internal/file:/home/deploy/agents/reviewer/CLAUDE.md": {
          "label": "CLAUDE.md", "host": "agents-1.internal", "user": "deploy", "port": 2222, "hash": "@HASH@"
        },
        "ssh://agents-1.internal/file:/home/deploy/.openclaw/openclaw.json#/channels/slack/accounts/support": {
          "label": "openclaw.json (support)", "host": "agents-1.internal", "channel": "support",
          "bot": "SLACK_BOT_TOKEN", "vars": ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"], "hash": "@HASH@"
        }
      },
      "retiring": { "provider": "hermes", "target": "ops", "resources": {} }
    },
    "researcher": {
      "provider": "claude-managed-agents",
      "rights": { "allow": ["web.search"], "ask": [], "deny": [] },
      "resources": {
        "api://ANTHROPIC_API_KEY/agents/researcher": {
          "label": "agent researcher", "account": "ANTHROPIC_API_KEY", "hash": "@HASH@"
        }
      }
    }
  },
  "released": [
    {
      "bot": "ALERTS_BOT_TOKEN", "channel": "alerts", "agent": "oncall", "provider": "hermes",
      "target": "ops", "host": "agents-1.internal",
      "files": ["ssh://agents-1.internal/file:/home/deploy/.hermes/profiles/oncall/.env"]
    }
  ],
  "imported": {
    "triager": {
      "provider": "codex", "owner": "bob@acme.com",
      "rights": { "allow": [], "ask": [], "deny": [] }, "resources": {}
    }
  }
}
"#;

fn full() -> Value {
    serde_json::from_str(&FULL.replace("@HASH@", &format!("sha256-{}", "ab".repeat(32)))).unwrap()
}

/// What `read_pushed` says about `FULL` once `change` ran on it, as `state.json`.
fn refused(change: impl FnOnce(&mut Value), values: &[(String, String)]) -> Diagnostic {
    let mut value = full();
    change(&mut value);
    match read_pushed(value.to_string().as_bytes(), "state.json", values) {
        Err(Error::Diagnostic(d)) => *d,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// A change to `FULL`, and what `read_pushed` says about it.
type Case = (Box<dyn FnOnce(&mut Value)>, Diagnostic);

fn invalid(message: &str) -> Diagnostic {
    Diagnostic::error("state/invalid", message)
        .with_fix("fix state.json, then rerun escadre state push")
}

/// `state/invalid` for the field at `path` that isn't `what`.
fn not(path: &str, what: &str) -> Diagnostic {
    invalid(&format!("state.json: {path} isn't {what}"))
}

fn secret_at(path: &str) -> Diagnostic {
    Diagnostic::error(
        "state/secret-in-file",
        format!("state.json has something that looks like a secret at {path}"),
    )
    .with_fix("remove it; state never holds secrets")
}

fn reviewer(value: &mut Value) -> &mut Value {
    &mut value["agents"]["reviewer"]
}

fn first_resource(value: &mut Value) -> &mut Value {
    reviewer(value)["resources"]
        .as_object_mut()
        .unwrap()
        .values_mut()
        .next()
        .unwrap()
}

#[test]
fn reads_every_field_escadre_writes_as_it_is() {
    let text = serde_json::to_string_pretty(&full()).unwrap() + "\n";
    let state = read_pushed(text.as_bytes(), "state.json", &[]).unwrap();
    assert_eq!(state, serde_json::from_str::<State>(&text).unwrap());
    assert_eq!(
        serde_json::to_string_pretty(&state).unwrap() + "\n",
        text,
        "nothing lost"
    );
}

/// DECISIONS 184 (a): a local file's record holds its real folder.
#[test]
fn reads_the_real_folder_of_a_local_file() {
    let mut value = full();
    let workspace = &mut value["agents"]["researcher"];
    workspace["workspace"] = json!("/home/me/agents/researcher");
    workspace["resources"] = json!({
        "file:/home/me/agents/researcher/.claude/settings.json": {
            "label": ".claude/settings.json",
            "folder": "/home/me/agents/researcher/.claude",
            "hash": format!("sha256-{}", "ab".repeat(32))
        }
    });
    let text = serde_json::to_string_pretty(&value).unwrap() + "\n";
    let state = read_pushed(text.as_bytes(), "state.json", &[]).unwrap();
    let record = &state.agents["researcher"].resources["file:/home/me/agents/researcher/.claude/settings.json"];
    assert_eq!(
        record.folder.as_deref(),
        Some("/home/me/agents/researcher/.claude")
    );
    assert_eq!(state, serde_json::from_str::<State>(&text).unwrap());
}

#[test]
fn refuses_an_unknown_field_naming_where_it_is() {
    assert_eq!(
        refused(|v| reviewer(v)["note"] = json!("keep"), &[]),
        invalid("state.json has an unknown field \"note\" at agents.reviewer")
    );
    assert_eq!(
        refused(|v| first_resource(v)["mode"] = json!(420), &[]),
        invalid("state.json has an unknown field \"mode\" at agents.reviewer.resources[0]")
    );
    assert_eq!(
        refused(|v| v["released"][0]["when"] = json!("now"), &[]),
        invalid("state.json has an unknown field \"when\" at released[0]")
    );
    assert_eq!(
        refused(|v| v["comment"] = json!("x"), &[]),
        invalid("state.json has an unknown field \"comment\"")
    );
    // A field name that isn't a plain word is never quoted.
    assert_eq!(
        refused(|v| reviewer(v)["xoxb-1-example"] = json!(1), &[]),
        invalid("state.json has an unknown field at agents.reviewer")
    );
}

#[test]
fn reads_a_file_that_isnt_json_or_is_newer_with_its_name() {
    match read_pushed(b"{ not json", "state.json", &[]) {
        Err(Error::Diagnostic(d)) => {
            assert_eq!(*d, invalid("can't read state.json: line 1, column 3"))
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        refused(|v| v["version"] = json!(2), &[]),
        Diagnostic::error(
            "state/version",
            "state.json was written by a newer version of Escadre"
        )
        .with_fix("upgrade escadre")
    );
}

#[test]
fn checks_names_providers_targets_owners_and_the_audience() {
    let cases: Vec<Case> = vec![
        (
            Box::new(|v| {
                let r = v["agents"]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("reviewer")
                    .unwrap();
                v["agents"]["Bad Name"] = r;
            }),
            not("agents[1]", "an agent name"),
        ),
        (
            Box::new(|v| reviewer(v)["provider"] = json!("Claude Code")),
            not("agents.reviewer.provider", "a provider name"),
        ),
        (
            Box::new(|v| reviewer(v)["target"] = json!("ops prod")),
            not("agents.reviewer.target", "a target name"),
        ),
        (
            Box::new(|v| reviewer(v)["owner"] = json!("alice")),
            not(
                "agents.reviewer.owner",
                "an email, a @handle or a @org/team",
            ),
        ),
        (
            Box::new(|v| reviewer(v)["audience"] = json!("shared")),
            not(
                "agents.reviewer.audience",
                "private (a shared agent's record has no audience)",
            ),
        ),
        (
            Box::new(|v| reviewer(v)["listens"] = json!(["support", "no way"])),
            not("agents.reviewer.listens[1]", "a channel name"),
        ),
        (
            Box::new(|v| reviewer(v)["retiring"]["provider"] = json!("")),
            not("agents.reviewer.retiring.provider", "a provider name"),
        ),
        (
            Box::new(|v| v["released"][0]["agent"] = json!("on call")),
            not("released[0].agent", "an agent name"),
        ),
        (
            Box::new(|v| v["imported"]["triager"]["owner"] = json!("@acme/")),
            not(
                "imported.triager.owner",
                "an email, a @handle or a @org/team",
            ),
        ),
    ];
    for (change, expected) in cases {
        let message = expected.message.clone();
        assert_eq!(refused(change, &[]), expected, "{message}");
    }
}

#[test]
fn checks_rights_bots_vars_hashes_and_inputs() {
    let cases: Vec<Case> = vec![
        (
            Box::new(|v| reviewer(v)["rights"]["allow"] = json!(["files.read", "Files.Read"])),
            not("agents.reviewer.rights.allow[1]", "a right"),
        ),
        (
            Box::new(|v| {
                let r = reviewer(v)["resources"]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .nth(1)
                    .unwrap();
                r["bot"] = json!("slack-token");
            }),
            not("agents.reviewer.resources[1].bot", "a variable name"),
        ),
        (
            Box::new(|v| {
                let r = reviewer(v)["resources"]
                    .as_object_mut()
                    .unwrap()
                    .values_mut()
                    .nth(1)
                    .unwrap();
                r["vars"][1] = json!("2FA");
            }),
            not("agents.reviewer.resources[1].vars[1]", "a variable name"),
        ),
        (
            Box::new(|v| first_resource(v)["hash"] = json!("sha256-ABC")),
            not("agents.reviewer.resources[0].hash", "a sha256 hash"),
        ),
        (
            Box::new(|v| reviewer(v)["inputs"]["role"] = json!("md5-0")),
            not("agents.reviewer.inputs.role", "a sha256 hash"),
        ),
        (
            Box::new(|v| reviewer(v)["inputs"]["colour"] = reviewer(v)["inputs"]["role"].clone()),
            not("agents.reviewer.inputs.colour", "an input key"),
        ),
        (
            Box::new(|v| v["released"][0]["bot"] = json!("")),
            not("released[0].bot", "a variable name"),
        ),
    ];
    for (change, expected) in cases {
        let message = expected.message.clone();
        assert_eq!(refused(change, &[]), expected, "{message}");
    }
}

#[test]
fn checks_hosts_accounts_resource_ids_and_labels() {
    let cases: Vec<Case> = vec![
        (
            Box::new(|v| first_resource(v)["host"] = json!("-oProxyCommand=x")),
            not("agents.reviewer.resources[0].host", "a host"),
        ),
        (
            Box::new(|v| first_resource(v)["user"] = json!("de ploy")),
            not("agents.reviewer.resources[0].user", "a user name"),
        ),
        (
            Box::new(|v| first_resource(v)["port"] = json!(0)),
            not("agents.reviewer.resources[0].port", "a port"),
        ),
        (
            Box::new(|v| first_resource(v)["port"] = json!(65536)),
            not("agents.reviewer.resources[0].port", "a port"),
        ),
        (
            Box::new(|v| first_resource(v)["port"] = json!("22")),
            not("agents.reviewer.resources[0].port", "a port"),
        ),
        (
            Box::new(|v| {
                v["agents"]["researcher"]["resources"]["api://ANTHROPIC_API_KEY/agents/researcher"]
                    ["account"] = json!("anthropic key")
            }),
            not("agents.researcher.resources[0].account", "a variable name"),
        ),
        (
            Box::new(|v| {
                let r = reviewer(v)["resources"].as_object_mut().unwrap();
                let key = r.keys().next().unwrap().clone();
                let x = r.shift_remove(&key).unwrap();
                r.insert("http://example.com/x".into(), x);
            }),
            not("agents.reviewer.resources[1]", "a resource id"),
        ),
        (
            Box::new(|v| first_resource(v)["label"] = json!("CLAUDE\n.md")),
            not(
                "agents.reviewer.resources[0].label",
                "a printable label of at most 300 characters",
            ),
        ),
        (
            Box::new(|v| first_resource(v)["label"] = json!("x".repeat(301))),
            not(
                "agents.reviewer.resources[0].label",
                "a printable label of at most 300 characters",
            ),
        ),
        (
            Box::new(|v| first_resource(v)["folder"] = json!("agents/reviewer")),
            not(
                "agents.reviewer.resources[0].folder",
                "an absolute path of at most 4096 characters",
            ),
        ),
        (
            Box::new(|v| v["released"][0]["files"][0] = json!("ftp://x")),
            not("released[0].files[0]", "a resource id"),
        ),
    ];
    for (change, expected) in cases {
        let message = expected.message.clone();
        assert_eq!(refused(change, &[]), expected, "{message}");
    }
}

/// `state/invalid` for the record at `path`, whose id doesn't agree with its `host` and `account`.
fn mismatched(path: &str) -> Diagnostic {
    invalid(&format!(
        "state.json: {path} has an id that doesn't match its host or account"
    ))
}

/// Moves `agent`'s first resource under the id `id`, last.
fn rekey(value: &mut Value, agent: &str, id: &str) {
    let resources = value["agents"][agent]["resources"].as_object_mut().unwrap();
    let first = resources.keys().next().unwrap().clone();
    let resource = resources.shift_remove(&first).unwrap();
    resources.insert(id.into(), resource);
}

#[test]
fn refuses_a_resource_whose_id_doesnt_match_its_host_or_account() {
    let api = "api://ANTHROPIC_API_KEY/agents/researcher";
    let cases: Vec<Case> = vec![
        // ssh://K/ only on the record of host K, without an account.
        (
            Box::new(|v| first_resource(v)["host"] = json!("agents-2.internal")),
            mismatched("agents.reviewer.resources[0]"),
        ),
        (
            Box::new(|v| {
                first_resource(v)
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("host");
            }),
            mismatched("agents.reviewer.resources[0]"),
        ),
        (
            Box::new(|v| first_resource(v)["account"] = json!("ANTHROPIC_API_KEY")),
            mismatched("agents.reviewer.resources[0]"),
        ),
        // api://V/ only on the record of account V, without a host.
        (
            Box::new(move |v| {
                v["agents"]["researcher"]["resources"][api]["account"] = json!("OTHER_API_KEY")
            }),
            mismatched("agents.researcher.resources[0]"),
        ),
        (
            Box::new(move |v| {
                v["agents"]["researcher"]["resources"][api]["host"] = json!("agents-1.internal")
            }),
            mismatched("agents.researcher.resources[0]"),
        ),
        (
            Box::new(move |v| {
                v["agents"]["researcher"]["resources"][api]
                    .as_object_mut()
                    .unwrap()
                    .shift_remove("account");
            }),
            mismatched("agents.researcher.resources[0]"),
        ),
        // file: only on a record of this machine.
        (
            Box::new(|v| rekey(v, "reviewer", "file:/home/deploy/agents/reviewer/CLAUDE.md")),
            mismatched("agents.reviewer.resources[1]"),
        ),
        (
            Box::new(|v| rekey(v, "researcher", "file:/agents/researcher")),
            mismatched("agents.researcher.resources[0]"),
        ),
        // A host that is a prefix of the id's host isn't its host.
        (
            Box::new(|v| first_resource(v)["host"] = json!("agents-1.intern")),
            mismatched("agents.reviewer.resources[0]"),
        ),
        // A retiring record is checked as well.
        (
            Box::new(|v| {
                reviewer(v)["retiring"]["resources"]["ssh://agents-1.internal/file:/x"] = json!({
                    "label": "x", "hash": format!("sha256-{}", "ab".repeat(32))
                })
            }),
            mismatched("agents.reviewer.retiring.resources[0]"),
        ),
    ];
    for (change, expected) in cases {
        let message = expected.message.clone();
        assert_eq!(refused(change, &[]), expected, "{message}");
    }
    // A record of this machine has neither.
    let mut value = full();
    rekey(
        &mut value,
        "reviewer",
        "file:/home/deploy/agents/reviewer/CLAUDE.md",
    );
    let local = reviewer(&mut value)["resources"]["file:/home/deploy/agents/reviewer/CLAUDE.md"]
        .as_object_mut()
        .unwrap();
    for field in ["host", "user", "port"] {
        local.shift_remove(field);
    }
    assert!(read_pushed(value.to_string().as_bytes(), "state.json", &[]).is_ok());
}

#[test]
fn names_a_key_of_at_most_64_characters_and_a_longer_one_by_position() {
    let shown = "a".repeat(64);
    assert_eq!(
        refused(|v| v["agents"][&shown] = json!({ "note": 1 }), &[]),
        invalid(&format!(
            "state.json has an unknown field \"note\" at agents.{shown}"
        ))
    );
    let long = "a".repeat(65);
    assert_eq!(
        refused(|v| v["agents"][&long] = json!({ "note": 1 }), &[]),
        invalid("state.json has an unknown field \"note\" at agents[2]")
    );
}

#[test]
fn refuses_every_secret_shape_naming_only_the_json_path() {
    for value in [
        "xoxb-2401-example-token",
        "xapp-1-A0123-example",
        "123456789:AAH4example-token_0123456789abcd",
        "sk-ant-api03-example",
        "ghp_0123456789abcdefghij0123456789abcdef",
        "github_pat_11ABCDEFG0123456789_example",
        // Glued to a word, where the kit's rule looks for no prefix.
        "notesxoxb-2401",
        "notesghp_x",
    ] {
        let label = format!("CLAUDE.md {value}");
        let refusal = refused(|v| first_resource(v)["label"] = json!(label), &[]);
        assert_eq!(
            refusal,
            secret_at("agents.reviewer.resources[0].label"),
            "{value}"
        );
        assert!(!format!("{refusal:?}").contains(value));
    }
    // A key holds one too: named by its position, never by its text.
    let refusal = refused(
        |v| {
            let r = v["agents"]
                .as_object_mut()
                .unwrap()
                .shift_remove("reviewer")
                .unwrap();
            v["agents"]["xoxb-2401-example-token"] = r;
        },
        &[],
    );
    assert!(!format!("{refusal:?}").contains("xoxb-2401"), "{refusal:?}");
}

#[test]
fn refuses_the_value_of_a_variable_the_config_references() {
    let values = vec![("DOCS_TOKEN".to_string(), "docs-canary-0001".to_string())];
    let refusal = refused(
        |v| first_resource(v)["label"] = json!("notes docs-canary-0001"),
        &values,
    );
    assert_eq!(refusal, secret_at("agents.reviewer.resources[0].label"));
    assert!(!format!("{refusal:?}").contains("docs-canary-0001"));
    let text = serde_json::to_string_pretty(&full()).unwrap();
    assert!(read_pushed(text.as_bytes(), "state.json", &values).is_ok());
}

#[test]
fn refuses_a_rendered_id_that_claims_a_host_or_an_account() {
    for (id, scheme) in [
        ("api://KEY/agents/x", "api"),
        ("ssh://ops-1.internal/file:/x", "ssh"),
    ] {
        let provider = fake().with_host_render(move |agent, _host| {
            vec![Resource {
                id: id.to_string(),
                label: "role".into(),
                content: agent.role.clone(),
                channel: None,
                uploads: Vec::new(),
            }]
        });
        let dir = write_config(
            "agents:\n  reviewer:\n    provider: fake\n    role: ./role.md\n",
            &[("role.md", "Review.\n")],
        );
        let config = load_config(&config_path(&dir), "escadre.yaml")
            .config
            .unwrap();
        let resolution = resolve_config(&config, &resolver(vec![provider.arc()]), &test_host());
        let found: Vec<Diagnostic> = resolution
            .all_diagnostics()
            .into_iter()
            .filter(|d| d.code == "provider/bad-id")
            .map(|d| Diagnostic {
                location: None,
                ..d
            })
            .collect();
        assert_eq!(
            found,
            vec![
                Diagnostic::error(
                    "provider/bad-id",
                    format!("fake rendered a resource for reviewer whose id starts with {scheme}://, which only Escadre writes"),
                )
                .with_fix("this is a bug in fake: report it to its authors")
                .with_agent("reviewer")
                .with_path(vec!["agents".into(), "reviewer".into(), "provider".into()])
            ],
            "{id}"
        );
    }
}

#[test]
fn refuses_a_host_render_that_claims_another_host_or_an_account() {
    for (id, scheme) in [
        ("ssh://ops-2.internal/file:/x", "ssh"),
        ("api://KEY/agents/x", "api"),
    ] {
        let provider = fake()
            .with_host_render(move |_agent, _host| {
                vec![Resource {
                    id: id.to_string(),
                    label: "role".into(),
                    content: "Review.\n".into(),
                    channel: None,
                    uploads: Vec::new(),
                }]
            })
            .arc();
        let hosts = MemoryHosts::new(&["ops-1.internal"]);
        let out = compute_plan(
            &[on_target(
                "reviewer",
                target("ops", &["ops-1.internal"]),
                &provider,
            )],
            &State::empty(),
            &resolver([provider.clone()]),
            &hosts,
        );
        assert_eq!(
            out.diagnostics,
            vec![
                Diagnostic::error(
                    "provider/bad-id",
                    format!("fake rendered a resource for reviewer whose id starts with {scheme}://, which only Escadre writes"),
                )
                .with_fix("this is a bug in fake: report it to its authors")
                .with_agent("reviewer")
                .with_host("ops-1.internal")
                .with_path(vec!["agents".into(), "reviewer".into(), "provider".into()])
            ],
            "{id}"
        );
        assert!(out.plan.changes.is_empty(), "{id}");
    }
}

#[test]
fn lets_an_account_agent_render_ids_of_its_own() {
    let provider = cloud().with_host_render(|agent, _host| {
        vec![Resource {
            id: "api://agents/x".into(),
            label: "agent".into(),
            content: agent.role.clone(),
            channel: None,
            uploads: Vec::new(),
        }]
    });
    let dir = write_config(
        "agents:\n  researcher:\n    provider: cloud\n    role: ./role.md\n",
        &[("role.md", "Research.\n")],
    );
    let config = load_config(&config_path(&dir), "escadre.yaml")
        .config
        .unwrap();
    let providers = resolver(vec![provider.arc()]).with_api(CLOUD);
    let resolution = resolve_config(&config, &providers, &test_host());
    assert_eq!(resolution.all_diagnostics(), vec![]);
    assert_eq!(resolution.agents[0].resources[0].id, "api://agents/x");
}
