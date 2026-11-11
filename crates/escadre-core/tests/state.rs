mod common;

use common::write_fixture;
use escadre_core::{
    AgentState, ResourceState, RightsState, State, hash_content, read_state, write_state,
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
            version: 1,
            agents: IndexMap::new()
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
        },
    );
    let state = State { version: 1, agents };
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
    assert_eq!(d.code, "state/invalid");
    assert!(
        d.message.starts_with(".escadre/state.json isn't valid: "),
        "{}",
        d.message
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
        },
    );
    let state = State { version: 1, agents };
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
        },
    );
    let state = State { version: 1, agents };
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
