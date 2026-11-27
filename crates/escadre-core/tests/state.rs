mod common;

use common::write_fixture;
use escadre_core::{
    AgentState, Released, ResourceState, RetiringState, RightsState, State, hash_content,
    read_state, write_state,
};
use escadre_provider::{Diagnostic, Error};
use indexmap::IndexMap;

#[test]
fn hashes_content_with_sha256() {
    assert_eq!(
        hash_content("hello"),
        "sha256-2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
    );
}

#[test]
fn treats_a_missing_state_file_as_empty() {
    let dir = write_fixture(&[]);
    assert_eq!(read_state(dir.path()), Ok(State::empty()));
    assert_eq!(
        State::empty(),
        State {
            released: Vec::new(),
            version: 1,
            agents: IndexMap::new(),
            imported: IndexMap::new(),
        }
    );
}

#[test]
fn round_trips_state_atomically() {
    let dir = write_fixture(&[]);
    let mut resources = IndexMap::new();
    resources.insert(
        "mem:/r".to_string(),
        ResourceState {
            label: "role".into(),
            host: None,
            user: None,
            port: None,
            hash: "sha256-x".into(),
            ..Default::default()
        },
    );
    let mut agents = IndexMap::new();
    agents.insert(
        "reviewer".to_string(),
        AgentState {
            provider: "fake".into(),
            target: None,
            rights: RightsState {
                allow: vec!["shell".into()],
                ask: vec![],
                deny: vec![],
            },
            resources,
            retiring: None,
            ..Default::default()
        },
    );
    let state = State {
        released: Vec::new(),
        version: 1,
        agents,
        imported: IndexMap::new(),
    };
    write_state(dir.path(), &state).unwrap();
    assert_eq!(read_state(dir.path()), Ok(state));
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap(),
        "{\n  \"version\": 1,\n  \"agents\": {\n    \"reviewer\": {\n      \"provider\": \"fake\",\n      \"rights\": {\n        \"allow\": [\n          \"shell\"\n        ],\n        \"ask\": [],\n        \"deny\": []\n      },\n      \"resources\": {\n        \"mem:/r\": {\n          \"label\": \"role\",\n          \"hash\": \"sha256-x\"\n        }\n      }\n    }\n  }\n}\n"
    );
    let names: Vec<String> = std::fs::read_dir(dir.path().join(".escadre"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["state.json"]);
}

#[test]
fn refuses_state_from_a_newer_version() {
    let dir = write_fixture(&[(
        ".escadre/state.json",
        "{\"version\":2,\"agents\":{\"x\":\"new shape\"}}",
    )]);
    assert_eq!(
        read_state(dir.path()),
        Err(Error::from(
            Diagnostic::error(
                "state/version",
                ".escadre/state.json was written by a newer version of Escadre"
            )
            .with_fix("upgrade escadre")
        ))
    );
}

#[test]
fn reports_a_corrupted_state_file() {
    let dir = write_fixture(&[(".escadre/state.json", "{ not json")]);
    let Err(Error::Diagnostic(d)) = read_state(dir.path()) else {
        panic!("expected a diagnostic")
    };
    assert_eq!(
        *d,
        Diagnostic::error(
            "state/invalid",
            "can't read .escadre/state.json: line 1, column 3"
        )
        .with_fix("restore it from git or a backup")
    );
    // A shape error has a position too, and no text from the file.
    let shape = "{\n  \"version\": 1,\n  \"agents\": { \"x\": 5 }\n}\n";
    let dir = write_fixture(&[(".escadre/state.json", shape)]);
    let Err(Error::Diagnostic(d)) = read_state(dir.path()) else {
        panic!("expected a diagnostic")
    };
    assert_eq!(
        d.message,
        "can't read .escadre/state.json: line 3, column 20"
    );
    let quoted = "{\n  \"version\": 1,\n  \"agents\": \"xoxb-test-state-0001\"\n}\n";
    let dir = write_fixture(&[(".escadre/state.json", quoted)]);
    let Err(Error::Diagnostic(d)) = read_state(dir.path()) else {
        panic!("expected a diagnostic")
    };
    assert_eq!(
        d.message,
        "can't read .escadre/state.json: line 3, column 34"
    );
}
#[test]
fn records_targets_and_hosts_and_reads_m1_state_unchanged() {
    let dir = write_fixture(&[]);
    let mut resources = IndexMap::new();
    resources.insert(
        "ssh://ci-1.internal/file:/home/deploy/agents/reviewer/CLAUDE.md".to_string(),
        ResourceState {
            label: "CLAUDE.md".into(),
            host: Some("ci-1.internal".into()),
            user: None,
            port: None,
            hash: "sha256-x".into(),
            ..Default::default()
        },
    );
    let mut agents = IndexMap::new();
    agents.insert(
        "reviewer".to_string(),
        AgentState {
            provider: "claude-code".into(),
            target: Some("ci".into()),
            rights: RightsState::default(),
            resources,
            retiring: None,
            ..Default::default()
        },
    );
    let state = State {
        released: Vec::new(),
        version: 1,
        agents,
        imported: IndexMap::new(),
    };
    write_state(dir.path(), &state).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap(),
        r#"{
  "version": 1,
  "agents": {
    "reviewer": {
      "provider": "claude-code",
      "target": "ci",
      "rights": {
        "allow": [],
        "ask": [],
        "deny": []
      },
      "resources": {
        "ssh://ci-1.internal/file:/home/deploy/agents/reviewer/CLAUDE.md": {
          "label": "CLAUDE.md",
          "host": "ci-1.internal",
          "hash": "sha256-x"
        }
      }
    }
  }
}
"#
    );
    assert_eq!(read_state(dir.path()), Ok(state));

    let m1 = "{\n  \"version\": 1,\n  \"agents\": {\n    \"reviewer\": {\n      \"provider\": \"claude-code\",\n      \"rights\": {\n        \"allow\": [],\n        \"ask\": [],\n        \"deny\": []\n      },\n      \"resources\": {\n        \"file:/w/CLAUDE.md\": {\n          \"label\": \"CLAUDE.md\",\n          \"hash\": \"sha256-x\"\n        }\n      }\n    }\n  }\n}\n";
    std::fs::write(dir.path().join(".escadre/state.json"), m1).unwrap();
    let read = read_state(dir.path()).unwrap();
    assert_eq!(read.agents["reviewer"].target, None);
    assert_eq!(
        read.agents["reviewer"].resources["file:/w/CLAUDE.md"].host,
        None
    );
    write_state(dir.path(), &read).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap(),
        m1
    );
}

#[test]
fn records_how_a_host_was_reached() {
    let dir = write_fixture(&[]);
    let mut resources = IndexMap::new();
    resources.insert(
        "ssh://ci-1.internal/file:/home/deploy/CLAUDE.md".to_string(),
        ResourceState {
            label: "CLAUDE.md".into(),
            host: Some("ci-1.internal".into()),
            user: Some("deploy".into()),
            port: Some(2222),
            hash: "sha256-x".into(),
            ..Default::default()
        },
    );
    let mut agents = IndexMap::new();
    agents.insert(
        "reviewer".to_string(),
        AgentState {
            provider: "claude-code".into(),
            target: Some("ci".into()),
            rights: RightsState::default(),
            resources,
            retiring: None,
            ..Default::default()
        },
    );
    let state = State {
        released: Vec::new(),
        version: 1,
        agents,
        imported: IndexMap::new(),
    };
    write_state(dir.path(), &state).unwrap();
    let written = std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap();
    assert!(
        written.contains(
            "\"label\": \"CLAUDE.md\",\n          \"host\": \"ci-1.internal\",\n          \"user\": \"deploy\",\n          \"port\": 2222,\n          \"hash\": \"sha256-x\"\n"
        ),
        "{written}"
    );
    assert_eq!(read_state(dir.path()), Ok(state));
}

#[test]
fn writes_an_m3_state_file_back_byte_for_byte() {
    let m3 = r#"{
  "version": 1,
  "agents": {
    "reviewer": {
      "provider": "codex",
      "target": "ci",
      "rights": {
        "allow": [
          "shell"
        ],
        "ask": [],
        "deny": []
      },
      "resources": {
        "ssh://ci-1.internal/file:/home/deploy/AGENTS.md": {
          "label": "AGENTS.md",
          "host": "ci-1.internal",
          "user": "deploy",
          "port": 2222,
          "hash": "sha256-x"
        }
      },
      "retiring": {
        "provider": "claude-code",
        "target": "ci",
        "resources": {
          "ssh://ci-1.internal/file:/home/deploy/CLAUDE.md": {
            "label": "CLAUDE.md",
            "host": "ci-1.internal",
            "hash": "sha256-y"
          }
        }
      }
    }
  }
}
"#;
    let dir = write_fixture(&[(".escadre/state.json", m3)]);
    let read = read_state(dir.path()).unwrap();
    let agent = &read.agents["reviewer"];
    assert!(agent.listens.is_empty() && read.released.is_empty());
    let retiring = agent.retiring.as_ref().unwrap();
    for resource in agent.resources.values().chain(retiring.resources.values()) {
        assert!(resource.channel.is_none() && resource.bot.is_none() && resource.vars.is_empty());
    }
    write_state(dir.path(), &read).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap(),
        m3
    );
}

#[test]
fn records_channels_and_released_bots_by_name_in_order() {
    let dir = write_fixture(&[]);
    let bot = |host: Option<&str>, channel: &str, vars: &[&str], hash: &str| ResourceState {
        label: format!("bots/{channel}"),
        folder: None,
        host: host.map(str::to_string),
        user: host.map(|_| "deploy".to_string()),
        port: host.map(|_| 2222),
        account: None,
        channel: Some(channel.into()),
        bot: Some(vars[0].into()),
        vars: vars.iter().map(|v| v.to_string()).collect(),
        hash: hash.into(),
    };
    let agent = AgentState {
        provider: "openclaw".into(),
        target: Some("ops".into()),
        rights: RightsState::default(),
        listens: vec!["support".into(), "alerts".into()],
        resources: [(
            "ssh://ops-1.internal/mem:/bots#support".to_string(),
            bot(
                Some("ops-1.internal"),
                "support",
                &["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"],
                "sha256-x",
            ),
        )]
        .into(),
        retiring: Some(RetiringState {
            provider: "hermes".into(),
            target: None,
            resources: [(
                "mem:/hermes/.env".to_string(),
                bot(None, "alerts", &["ALERTS_BOT_TOKEN"], "sha256-y"),
            )]
            .into(),
        }),
        ..AgentState::default()
    };
    let state = State {
        version: 1,
        agents: [("support".to_string(), agent)].into(),
        released: vec![
            Released {
                bot: "HELP_BOT_TOKEN".into(),
                channel: "help".into(),
                agent: "helper".into(),
                provider: "openclaw".into(),
                target: None,
                host: None,
                files: vec!["mem:/bots".into()],
            },
            Released {
                bot: "OLD_BOT_TOKEN".into(),
                channel: "old".into(),
                agent: "oncall".into(),
                provider: "hermes".into(),
                target: Some("ops".into()),
                host: Some("ops-1.internal".into()),
                files: vec!["mem:/hermes/.env".into(), "mem:/hermes/config".into()],
            },
        ],
        imported: IndexMap::new(),
    };
    write_state(dir.path(), &state).unwrap();
    assert_eq!(
        std::fs::read_to_string(dir.path().join(".escadre/state.json")).unwrap(),
        r##"{
  "version": 1,
  "agents": {
    "support": {
      "provider": "openclaw",
      "target": "ops",
      "rights": {
        "allow": [],
        "ask": [],
        "deny": []
      },
      "listens": [
        "support",
        "alerts"
      ],
      "resources": {
        "ssh://ops-1.internal/mem:/bots#support": {
          "label": "bots/support",
          "host": "ops-1.internal",
          "user": "deploy",
          "port": 2222,
          "channel": "support",
          "bot": "SLACK_BOT_TOKEN",
          "vars": [
            "SLACK_BOT_TOKEN",
            "SLACK_APP_TOKEN"
          ],
          "hash": "sha256-x"
        }
      },
      "retiring": {
        "provider": "hermes",
        "resources": {
          "mem:/hermes/.env": {
            "label": "bots/alerts",
            "channel": "alerts",
            "bot": "ALERTS_BOT_TOKEN",
            "vars": [
              "ALERTS_BOT_TOKEN"
            ],
            "hash": "sha256-y"
          }
        }
      }
    }
  },
  "released": [
    {
      "bot": "HELP_BOT_TOKEN",
      "channel": "help",
      "agent": "helper",
      "provider": "openclaw",
      "files": [
        "mem:/bots"
      ]
    },
    {
      "bot": "OLD_BOT_TOKEN",
      "channel": "old",
      "agent": "oncall",
      "provider": "hermes",
      "target": "ops",
      "host": "ops-1.internal",
      "files": [
        "mem:/hermes/.env",
        "mem:/hermes/config"
      ]
    }
  ]
}
"##
    );
    assert_eq!(read_state(dir.path()), Ok(state));
}

#[test]
fn refuses_a_recorded_user_that_isnt_a_user_name_in_any_record() {
    const RIGHTS: &str = r#"{"allow": [], "ask": [], "deny": []}"#;
    let resource = |user: &str| {
        format!(
            r#"{{"ssh://ci-1.internal/file:/home/a/CLAUDE.md": {{"label": "CLAUDE.md", "host": "ci-1.internal", "user": "{user}", "hash": "sha256-{}"}}}}"#,
            "0".repeat(64)
        )
    };
    let own = |user: &str| {
        format!(
            r#"{{"version": 1, "agents": {{"a": {{"provider": "claude-code", "rights": {RIGHTS}, "resources": {}}}}}}}"#,
            resource(user)
        )
    };
    let retiring = |user: &str| {
        format!(
            r#"{{"version": 1, "agents": {{"a": {{"provider": "codex", "rights": {RIGHTS}, "resources": {{}}, "retiring": {{"provider": "claude-code", "resources": {}}}}}}}}}"#,
            resource(user)
        )
    };
    for (text, at) in [
        (own("-oProxyCommand=x"), "agents.a.resources[0].user"),
        (own("deploy%r"), "agents.a.resources[0].user"),
        (retiring("$(id)"), "agents.a.retiring.resources[0].user"),
    ] {
        let dir = write_fixture(&[(".escadre/state.json", &text)]);
        let Err(Error::Diagnostic(d)) = read_state(dir.path()) else {
            panic!("{text} was read");
        };
        assert_eq!(d.code, "state/invalid");
        assert_eq!(
            d.message,
            format!(".escadre/state.json: {at} isn't a user name")
        );
    }
    let dir = write_fixture(&[(".escadre/state.json", &own("deploy"))]);
    let read = read_state(dir.path());
    assert!(read.is_ok(), "{read:?}");
}
