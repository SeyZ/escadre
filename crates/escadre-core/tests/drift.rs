mod common;

use common::{MemoryFs, ctx_for, fake, fakes, resolved, resolver, spec, state_for};
use escadre_core::{DriftItem, DriftKind, RetiringState, detect_drift};
use escadre_provider::Diagnostic;

#[test]
fn finds_changed_and_deleted_resources() {
    let fake = fake().arc();
    let fs = MemoryFs::new();
    let state = state_for(
        &[
            resolved(spec("a"), &fake),
            resolved(spec("b"), &fake),
            resolved(spec("c"), &fake),
        ],
        &fs,
    );
    fs.set("mem:/a/role", "edited");
    fs.delete("mem:/b/role");
    let out = detect_drift(&state, &resolver([fake]), &ctx_for(&fs));
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.items,
        vec![
            DriftItem {
                unset: Vec::new(),
                agent: "a".into(),
                host: None,
                label: "role".into(),
                kind: DriftKind::Changed,
                account: None
            },
            DriftItem {
                unset: Vec::new(),
                agent: "b".into(),
                host: None,
                label: "role".into(),
                kind: DriftKind::Deleted,
                account: None
            },
        ]
    );
}

#[test]
fn reports_agents_whose_provider_is_gone() {
    let fake = fake().arc();
    let fs = MemoryFs::new();
    let mut state = state_for(&[resolved(spec("a"), &fake)], &fs);
    state.agents["a"].provider = "gone".into();
    let out = detect_drift(&state, &resolver([fake]), &ctx_for(&fs));
    assert_eq!(out.items, vec![]);
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "provider/unavailable",
                "provider \"gone\" isn't available for a"
            )
            .with_fix("install escadre-provider-gone, or remove a from .escadre/state.json")
            .with_agent("a")
        ]
    );
}

#[test]
fn ignores_files_a_pending_switch_is_about_to_remove() {
    let (fake, fake2) = fakes();
    let fs = MemoryFs::new();
    let mut next = spec("reviewer");
    next.provider = "fake2".into();
    let mut state = state_for(&[resolved(next, &fake2)], &fs);
    let old = state_for(&[resolved(spec("reviewer"), &fake)], &fs).agents["reviewer"].clone();
    state.agents["reviewer"].retiring = Some(RetiringState {
        provider: old.provider,
        target: None,
        resources: old.resources,
    });
    fs.delete("mem:/reviewer/role");
    let out = detect_drift(&state, &resolver([fake, fake2]), &ctx_for(&fs));
    assert_eq!((out.diagnostics, out.items), (vec![], vec![]));
}

mod secrets {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use escadre_core::{
        AgentState, DriftItem, DriftKind, Released, ResourceState, Secrets, State, Values,
        detect_drift, detect_drift_with, hash_content, render_drift,
    };
    use escadre_provider::{FileSystem, Result};

    use super::common::{MemoryFs, ctx_for, fake, resolver};

    const PLACEHOLDERS: &str =
        "SLACK_BOT_TOKEN=${SLACK_BOT_TOKEN}\nSLACK_APP_TOKEN=${SLACK_APP_TOKEN}\n";

    /// `support`'s Slack account as apply leaves it: the values on disk, the placeholder hash in state.
    fn applied(fs: &MemoryFs) -> State {
        fs.set(
            "mem:/support/channels/support",
            "SLACK_BOT_TOKEN=xoxb-1-example\nSLACK_APP_TOKEN=xapp-1-example\n",
        );
        fs.set("mem:/support/role", "Answer.\n");
        let mut agent = AgentState {
            provider: "fake".into(),
            ..Default::default()
        };
        agent.resources.insert(
            "mem:/support/role".into(),
            ResourceState {
                label: "role".into(),
                hash: hash_content("Answer.\n"),
                ..Default::default()
            },
        );
        agent.resources.insert(
            "mem:/support/channels/support".into(),
            ResourceState {
                label: "channels/support".into(),
                channel: Some("support".into()),
                bot: Some("SLACK_BOT_TOKEN".into()),
                vars: vec!["SLACK_BOT_TOKEN".into(), "SLACK_APP_TOKEN".into()],
                hash: hash_content(PLACEHOLDERS),
                ..Default::default()
            },
        );
        let mut state = State::empty();
        state.agents.insert("support".into(), agent);
        state
    }

    fn values(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    }

    const SET: &[(&str, &str)] = &[
        ("SLACK_BOT_TOKEN", "xoxb-1-example"),
        ("SLACK_APP_TOKEN", "xapp-1-example"),
    ];

    /// `MemoryFs` that also logs every path read.
    struct Reads<'a> {
        fs: &'a MemoryFs,
        log: Mutex<Vec<String>>,
    }

    impl Reads<'_> {
        fn new(fs: &MemoryFs) -> Reads<'_> {
            Reads {
                fs,
                log: Mutex::new(Vec::new()),
            }
        }

        fn paths(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    impl FileSystem for Reads<'_> {
        fn read(&self, path: &str) -> Result<Option<String>> {
            self.log.lock().unwrap().push(path.to_string());
            self.fs.read(path)
        }
        fn write(&self, path: &str, content: &str) -> Result<()> {
            self.fs.write(path, content)
        }
        fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
            self.fs.remove(path, prune_up_to)
        }
    }

    #[test]
    fn checks_a_resource_holding_values_through_them() {
        let fs = MemoryFs::new();
        let state = applied(&fs);
        let check = |fs: &MemoryFs| {
            detect_drift_with(
                &state,
                &resolver([fake().arc()]),
                &ctx_for(fs),
                &values(SET),
            )
        };
        let out = check(&fs);
        assert_eq!((out.items, out.diagnostics), (vec![], vec![]));
        fs.set(
            "mem:/support/channels/support",
            "SLACK_BOT_TOKEN=xoxb-2-rotated\nSLACK_APP_TOKEN=xapp-1-example\n",
        );
        let out = check(&fs);
        let kinds: Vec<DriftKind> = out.items.iter().map(|i| i.kind).collect();
        assert_eq!(kinds, [DriftKind::Changed]);
        // Neither the old value nor the new one shows anywhere.
        let shown = [
            format!("{:?}", out.items),
            format!("{:?}", out.diagnostics),
            serde_json::to_string(&out.items).unwrap(),
            render_drift(&out.items, false),
        ];
        for value in ["xoxb-1-example", "xoxb-2-rotated", "xapp-1-example"] {
            assert!(
                shown.iter().all(|s| !s.contains(value)),
                "a value shows in {shown:?}"
            );
        }
    }

    #[test]
    fn leaves_a_resource_unchecked_when_one_of_its_values_isnt_set() {
        let fs = MemoryFs::new();
        let state = applied(&fs);
        fs.set("mem:/support/role", "edited\n");
        let reads = Reads::new(&fs);
        let out = detect_drift_with(
            &state,
            &resolver([fake().arc()]),
            &ctx_for(&reads),
            &values(&SET[..1]),
        );
        assert_eq!(out.diagnostics, vec![]);
        assert_eq!(
            out.items,
            vec![
                DriftItem {
                    agent: "support".into(),
                    host: None,
                    label: "role".into(),
                    kind: DriftKind::Changed,
                    unset: vec![],
                    account: None,
                },
                DriftItem {
                    agent: "support".into(),
                    host: None,
                    label: "channels/support".into(),
                    kind: DriftKind::Unchecked,
                    unset: vec!["SLACK_APP_TOKEN".into()],
                    account: None,
                },
            ]
        );
        assert_eq!(
            render_drift(&out.items, false),
            "\n  ~ support  role              changed outside Escadre\n  ? support  channels/support  not checked, SLACK_APP_TOKEN isn't set\n\n  1 resource changed outside Escadre. Run escadre apply to restore it. 1 resource wasn't checked.\n"
        );
        assert_eq!(
            serde_json::to_value(&out.items[1]).unwrap(),
            serde_json::json!({ "agent": "support", "label": "channels/support", "kind": "unchecked", "unset": ["SLACK_APP_TOKEN"] })
        );
        // The unchecked file is never read, and nothing is written.
        assert_eq!(reads.paths(), ["mem:/support/role"]);
        assert_eq!(fs.ops(), Vec::<String>::new());
    }

    #[test]
    fn says_there_was_no_drift_only_in_what_it_could_check() {
        let fs = MemoryFs::new();
        let state = applied(&fs);
        let out = detect_drift(&state, &resolver([fake().arc()]), &ctx_for(&fs));
        assert_eq!(
            render_drift(&out.items, false),
            "\n  ? support  channels/support  not checked, SLACK_BOT_TOKEN, SLACK_APP_TOKEN aren't set\n\n  No drift in what Escadre could check. 1 resource wasn't checked.\n"
        );
        assert_eq!(
            render_drift(&out.items, true),
            "\n  \x1b[2m?\x1b[22m support  channels/support  not checked, SLACK_BOT_TOKEN, SLACK_APP_TOKEN aren't set\n\n  No drift in what Escadre could check. 1 resource wasn't checked.\n"
        );
        let unchecked = |label: &str| DriftItem {
            agent: "support".into(),
            host: None,
            label: label.into(),
            kind: DriftKind::Unchecked,
            unset: vec!["X_TOKEN".into()],
            account: None,
        };
        let deleted = DriftItem {
            agent: "support".into(),
            host: None,
            label: "role".into(),
            kind: DriftKind::Deleted,
            unset: vec![],
            account: None,
        };
        assert!(
            render_drift(&[deleted.clone(), deleted, unchecked("a"), unchecked("b")], false)
                .ends_with("\n  2 resources changed outside Escadre. Run escadre apply to restore them. 2 resources weren't checked.\n")
        );
    }

    #[test]
    fn leaves_the_files_a_tombstone_names_alone() {
        let fs = MemoryFs::new();
        let mut state = applied(&fs);
        // `oncall` was destroyed and released its bot: its file is gone, on purpose.
        state.released.push(Released {
            bot: "ONCALL_BOT_TOKEN".into(),
            channel: "oncall".into(),
            agent: "oncall".into(),
            provider: "fake".into(),
            target: None,
            host: None,
            files: vec!["mem:/oncall/channels/oncall".into()],
        });
        let reads = Reads::new(&fs);
        let out = detect_drift_with(
            &state,
            &resolver([fake().arc()]),
            &ctx_for(&reads),
            &values(SET),
        );
        assert_eq!((out.items, out.diagnostics), (vec![], vec![]));
        assert_eq!(
            reads.paths(),
            ["mem:/support/role", "mem:/support/channels/support"]
        );
        // Nor does drift look up the value of a bot only a tombstone names.
        let dir = tempfile::TempDir::new().unwrap();
        let unreadable = Secrets::at(BTreeMap::new(), dir.path().into(), ".env".into());
        let mut tombstone_only = State::empty();
        tombstone_only.released = state.released.clone();
        let mut found = Values::default();
        found.add_recorded(&tombstone_only, &unreadable);
        assert_eq!(found, Values::default());
    }
}
