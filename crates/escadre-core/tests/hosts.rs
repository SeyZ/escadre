mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::{FakeSsh, MemoryFs, ctx_for, home_of};
use escadre_core::{
    AgentState, Host, HostPool, Hosts, ResolvedTarget, ResourceState, RetiringState, RightsState,
    State, known_hosts, located_id, provider_id,
};
use escadre_provider::{Diagnostic, Error, ProviderContext};
use indexmap::IndexMap;
use tempfile::TempDir;

fn pool<'a>(fs: &'a MemoryFs, run: Arc<FakeSsh>, hosts: &[&str]) -> HostPool<'a> {
    let env = BTreeMap::from([
        ("LOCAL_ONLY".to_string(), "1".to_string()),
        ("CLAUDE_CONFIG_DIR".to_string(), "/opt/claude".to_string()),
    ]);
    // A variable whose value isn't UTF-8 is known by name only.
    let local = ProviderContext {
        fs,
        home: "/home/test".into(),
        env,
        env_present: ["ODD_VALUE".to_string()].into(),
        http: None,
        account: None,
    };
    let hosts = hosts
        .iter()
        .map(|h| Host::new(h, None, None, None))
        .collect();
    HostPool::new(local, hosts, run, None)
}

#[test]
fn locates_remote_ids_and_keeps_local_ones() {
    assert_eq!(located_id(None, "file:/a/CLAUDE.md"), "file:/a/CLAUDE.md");
    let remote = located_id(
        Some("deploy@ci-1.internal:22"),
        "file:/home/deploy/CLAUDE.md",
    );
    assert_eq!(
        remote,
        "ssh://deploy@ci-1.internal:22/file:/home/deploy/CLAUDE.md"
    );
    assert_eq!(
        provider_id(Some("deploy@ci-1.internal:22"), &remote),
        "file:/home/deploy/CLAUDE.md"
    );
    assert_eq!(provider_id(None, "file:/a"), "file:/a");
    assert_eq!(provider_id(Some("other"), &remote), remote);
}

#[test]
fn gives_this_machine_its_own_context_with_only_the_declared_variables() {
    let (fs, root) = (MemoryFs::new(), TempDir::new().unwrap());
    let run = Arc::new(FakeSsh::new(root.path()));
    let hosts = pool(&fs, run.clone(), &["ci-1.internal"]);
    let ctx = hosts
        .context(None, &["CLAUDE_CONFIG_DIR".to_string()], &[])
        .unwrap();
    assert_eq!(ctx.home, "/home/test");
    assert_eq!(
        ctx.env,
        BTreeMap::from([("CLAUDE_CONFIG_DIR".to_string(), "/opt/claude".to_string())])
    );
    let declared = hosts
        .context(
            None,
            &["LOCAL_ONLY".to_string()],
            &[
                "CLAUDE_CONFIG_DIR".to_string(),
                "ODD_VALUE".to_string(),
                "UNSET".to_string(),
            ],
        )
        .unwrap();
    assert_eq!(
        declared.env,
        BTreeMap::from([("LOCAL_ONLY".to_string(), "1".to_string())])
    );
    assert_eq!(
        declared.env_present.into_iter().collect::<Vec<_>>(),
        ["CLAUDE_CONFIG_DIR", "ODD_VALUE"]
    );
    assert!(run.calls().is_empty());
    assert!(hosts.contacted().is_empty());
}

#[test]
fn creates_each_remote_context_once() {
    let (fs, root) = (MemoryFs::new(), TempDir::new().unwrap());
    let run = Arc::new(FakeSsh::new(root.path()).with_env(
        "ci-1.internal",
        "CLAUDE_CONFIG_DIR",
        "/opt/claude",
    ));
    let hosts = pool(&fs, run.clone(), &["ci-1.internal", "ci-2.internal"]);
    for _ in 0..2 {
        let ctx = hosts
            .context(
                Some("ci-1.internal"),
                &["CLAUDE_CONFIG_DIR".to_string()],
                &[],
            )
            .unwrap();
        assert_eq!(
            ctx.home,
            home_of(root.path(), "ci-1.internal").to_string_lossy()
        );
        assert_eq!(
            ctx.env.into_iter().collect::<Vec<_>>(),
            [("CLAUDE_CONFIG_DIR".to_string(), "/opt/claude".to_string())]
        );
    }
    assert_eq!(run.calls().len(), 1);
    let keys: Vec<&str> = hosts.contacted().iter().map(|h| h.key.as_str()).collect();
    assert_eq!(keys, ["ci-1.internal"]);
}

#[test]
fn asks_each_host_which_presence_keys_it_sets_once_per_set_of_keys() {
    let (fs, root) = (MemoryFs::new(), TempDir::new().unwrap());
    let run = Arc::new(FakeSsh::new(root.path()).with_env("ci-1.internal", "SLACK_SOCKET", "1"));
    let hosts = pool(&fs, run.clone(), &["ci-1.internal"]);
    let keys = ["SLACK_SOCKET".to_string(), "UNSET".to_string()];
    for _ in 0..2 {
        let ctx = hosts.context(Some("ci-1.internal"), &[], &keys).unwrap();
        assert_eq!(
            ctx.env_present.into_iter().collect::<Vec<_>>(),
            ["SLACK_SOCKET"]
        );
        assert_eq!(ctx.env, BTreeMap::new(), "a name, never its value");
    }
    assert_eq!(run.calls().len(), 1);
    // Other presence keys are another question for the host.
    let other = hosts
        .context(Some("ci-1.internal"), &[], &["UNSET".to_string()])
        .unwrap();
    assert!(other.env_present.is_empty());
    assert_eq!(run.calls().len(), 2);
}

#[test]
fn remembers_an_unreachable_host() {
    let (fs, root) = (MemoryFs::new(), TempDir::new().unwrap());
    let run = Arc::new(FakeSsh::new(root.path()));
    let hosts = pool(&fs, run.clone(), &["down.internal"]);
    let unreachable = || match hosts.context(Some("down.internal"), &[], &[]) {
        Err(Error::Diagnostic(d)) => *d,
        other => panic!("expected a diagnostic, got {:?}", other.map(|c| c.home)),
    };
    let expected = Diagnostic::error(
        "ssh/unreachable",
        "can't reach down.internal: ssh: connect to host down.internal port 22: Connection refused",
    )
    .with_fix("check that ssh down.internal works without a password prompt")
    .with_host("down.internal");
    assert_eq!(unreachable(), expected);
    assert_eq!(unreachable(), expected);
    assert_eq!(run.calls().len(), 1);
    assert_eq!(hosts.contacted().len(), 1);
}

#[test]
fn a_bare_context_is_this_machine_only() {
    let fs = MemoryFs::new();
    let ctx = ctx_for(&fs);
    assert_eq!(ctx.context(None, &[], &[]).unwrap().home, "/home/test");
    assert_eq!(
        ctx.context(Some("ci-1.internal"), &[], &[]).map(|c| c.home),
        Err(Error::Message("ci-1.internal isn't a known host".into()))
    );
}

#[test]
fn knows_the_hosts_of_targets_then_the_hosts_in_state() {
    let ci1 = Host::new("ci-1.internal", Some("deploy"), None, Some("/keys/ci"));
    let targets = [
        ResolvedTarget {
            name: "ci".into(),
            hosts: vec![ci1.clone()],
            api_key: None,
        },
        ResolvedTarget {
            name: "also".into(),
            hosts: vec![Host::new("ci-1.internal", Some("deploy"), None, None)],
            api_key: None,
        },
    ];
    let mut resources = IndexMap::new();
    for (i, host) in [
        "deploy@ci-1.internal",
        "admin@old.internal:2222",
        "-oBad",
        "admin@old.internal:2222",
    ]
    .into_iter()
    .enumerate()
    {
        resources.insert(
            format!("ssh://{host}/file:/x{i}"),
            ResourceState {
                label: "x".into(),
                host: Some(host.into()),
                user: None,
                port: None,
                hash: "sha256-x".into(),
                ..Default::default()
            },
        );
    }
    resources.insert(
        "ssh://gone.internal/file:/y".into(),
        ResourceState {
            label: "y".into(),
            host: Some("gone.internal".into()),
            user: Some("deploy".into()),
            port: Some(2222),
            hash: "sha256-x".into(),
            ..Default::default()
        },
    );
    resources.insert(
        "file:/local".into(),
        ResourceState {
            label: "local".into(),
            host: None,
            user: None,
            port: None,
            hash: "sha256-x".into(),
            ..Default::default()
        },
    );
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake".into(),
            target: Some("gone".into()),
            rights: RightsState::default(),
            resources,
            retiring: None,
            ..Default::default()
        },
    );
    assert_eq!(
        known_hosts(&targets, &state),
        [
            ci1,
            Host {
                unlisted: true,
                ..Host::new("old.internal", Some("admin"), Some(2222), None)
            },
            Host {
                key: "gone.internal".into(),
                unlisted: true,
                ..Host::new("gone.internal", Some("deploy"), Some(2222), None)
            },
        ]
    );
}

#[test]
fn knows_the_hosts_of_a_pending_switch() {
    let mut old = IndexMap::new();
    old.insert(
        "ssh://old.internal/file:/x".to_string(),
        ResourceState {
            label: "x".into(),
            host: Some("old.internal".into()),
            user: Some("deploy".into()),
            port: Some(2222),
            hash: "sha256-x".into(),
            ..Default::default()
        },
    );
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake2".into(),
            target: None,
            rights: RightsState::default(),
            resources: IndexMap::new(),
            retiring: Some(RetiringState {
                provider: "fake".into(),
                target: Some("gone".into()),
                resources: old,
            }),
            ..Default::default()
        },
    );
    assert_eq!(
        known_hosts(&[], &state),
        [Host {
            key: "old.internal".into(),
            unlisted: true,
            ..Host::new("old.internal", Some("deploy"), Some(2222), None)
        }]
    );
}
