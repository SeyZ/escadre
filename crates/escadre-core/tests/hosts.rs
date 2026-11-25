mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::{CLOUD, FakeSsh, MemoryFs, ctx_for, home_of};
use escadre_core::{
    AccountUse, Accounts, AgentState, ApiClient, Connector, Host, HostPool, Hosts, ResolvedTarget,
    ResourceState, RetiringState, RightsState, State, ThreadSleeper, detect_account, detect_on,
    known_hosts, located_id, provider_id,
};
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Error, HostInfo, Provider, ProviderContext,
    Resource, Result,
};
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
        system_root: "/".into(),
        state: None,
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

/// The `cloud` provider, detecting nothing but the system root and state its context has.
struct Rooted;

impl Provider for Rooted {
    fn name(&self) -> &str {
        "cloud"
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn read(&self, _id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn detect(&self, ctx: &DetectContext) -> Detection {
        Detection {
            installed: false,
            version: Some(format!("{} {:?}", ctx.host.system_root, ctx.host.state)),
            diagnostics: Vec::new(),
        }
    }
}

/// An account no request ever reaches: its key is never known here.
struct NoClient;

impl Connector for NoClient {
    fn connect(&self, _base_url: &str) -> Result<Box<dyn ApiClient>> {
        Err(Error::Message("no client".into()))
    }
}

#[test]
fn gives_this_machine_every_host_and_every_account_the_same_system_root_and_no_state() {
    let (fs, root) = (MemoryFs::new(), TempDir::new().unwrap());
    let run = Arc::new(FakeSsh::new(root.path()));
    let local = ProviderContext {
        system_root: "/sys-root/m8".into(),
        ..ctx_for(&fs)
    };
    let accounts = Accounts::new(
        vec![AccountUse {
            service: CLOUD,
            key_var: "CLOUD_API_KEY".into(),
            target: None,
        }],
        &BTreeMap::new(),
        Arc::new(NoClient),
        Arc::new(ThreadSleeper),
    );
    let hosts = HostPool::new(
        local,
        vec![Host::new("ci-1.internal", None, None, None)],
        run.clone(),
        None,
    )
    .with_accounts(accounts);
    let here = hosts.context(None, &[], &[]).unwrap();
    let there = hosts.context(Some("ci-1.internal"), &[], &[]).unwrap();
    let account = hosts.account("cloud", "CLOUD_API_KEY").unwrap();
    for ctx in [&here, &there, &account] {
        assert_eq!(
            (ctx.system_root.as_str(), &ctx.state),
            ("/sys-root/m8", &None)
        );
    }
    assert_eq!(
        there.home,
        home_of(root.path(), "ci-1.internal").to_string_lossy()
    );
    // What `detect` sees, on each placement.
    let seen = Some("/sys-root/m8 None".to_string());
    assert_eq!(detect_on(&Rooted, &hosts, None).version, seen);
    assert_eq!(
        detect_on(&Rooted, &hosts, Some("ci-1.internal")).version,
        seen
    );
    assert_eq!(
        detect_account(&Rooted, &CLOUD, &hosts, "CLOUD_API_KEY").version,
        seen
    );
    // A bare context passes its own on.
    let bare = ProviderContext {
        system_root: "/sys-root/bare".into(),
        ..ctx_for(&fs)
    };
    let local = bare.context(None, &[], &[]).unwrap();
    assert_eq!(
        (local.system_root.as_str(), local.state),
        ("/sys-root/bare", None)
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
