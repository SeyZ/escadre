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
            hash: "sha256-x".into(),
        },
    );
    let mut agents = IndexMap::new();
    agents.insert(
        "reviewer".to_string(),
        AgentState {
            provider: "fake".into(),
            rights: RightsState {
                allow: vec!["shell".into()],
                ask: vec![],
                deny: vec![],
            },
            resources,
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
