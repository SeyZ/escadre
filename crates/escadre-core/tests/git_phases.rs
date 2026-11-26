//! M4's four apply phases under one shared lock (M9 spec §7.1, §7.4, §7.11): between phase 2 and
//! phase 3 a bot is bound to nobody, and no other run can lock that state while a plan reading
//! it sees the tombstone and `state/in-use`.

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use common::bots::{CHANNELS, VALUES, agent, bots};
use common::git::{GitFixture, RecordingGit};
use common::{MemoryHosts, fake, resolver, test_host};
use escadre_core::{
    GitRunner, GitStore, LockInfo, PlanInputs, StateStore, apply_through, compute_plan_with,
    load_config, resolve_config,
};
use escadre_provider::Error;

fn record(who: &str, id: &str) -> LockInfo {
    LockInfo {
        pid: 4242,
        command: "apply".into(),
        id: Some(id.into()),
        who: Some(who.into()),
        when: Some("2026-11-10T14:03:22Z".into()),
        host: Some("laptop".into()),
        machine: None,
        escadre: Some("0.1.0".into()),
    }
}

fn store<R: GitRunner>(fixture: &GitFixture, init: bool, run: R) -> GitStore<R> {
    GitStore::new(
        &fixture.work,
        "escadre.yaml",
        "origin",
        "refs/escadre",
        init,
        run,
    )
}

/// Commits `yaml`, then plans and applies it from the fixture's checkout, as `apply --yes
/// --handover` does: locked, read, planned, the four phases through the store, unlocked.
fn apply<R: GitRunner>(fixture: &GitFixture, hosts: &MemoryHosts, yaml: &str, init: bool, run: R) {
    std::fs::write(fixture.work.join("escadre.yaml"), yaml).unwrap();
    std::fs::write(fixture.work.join("role.md"), "Answer.\n").unwrap();
    fixture.commit(&fixture.work, "Change the agents");
    let config = load_config(&fixture.work.join("escadre.yaml"), "escadre.yaml")
        .config
        .unwrap();
    let providers = resolver(vec![bots("bots").arc(), bots("relay").arc(), fake().arc()]);
    let resolution = resolve_config(&config, &providers, &test_host());
    assert_eq!(resolution.all_diagnostics(), vec![]);
    let mut store = store(fixture, init, run);
    assert_eq!(
        store.lock(record("alice@laptop", "3f9a1c07b2de")),
        Ok(vec![])
    );
    let snapshot = store.read().unwrap();
    assert_eq!(snapshot.diagnostics, vec![]);
    let values: BTreeMap<String, String> = VALUES
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let inputs = PlanInputs {
        values,
        refuse_handovers: false,
        for_apply: true,
        config: Some(&config),
        ..PlanInputs::default()
    };
    let out = compute_plan_with(
        &resolution.agents,
        &snapshot.state,
        &providers,
        hosts,
        &inputs,
    );
    apply_through(
        &out.plan,
        &snapshot.state,
        &mut store,
        &providers,
        hosts,
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(store.unlock(), Ok(vec![]));
}

#[test]
fn holds_the_lock_across_all_four_phases_while_a_plan_sees_the_tombstone() {
    let scenarios = [
        // A move between agents: support hands its bot to oncall.
        (
            format!(
                "{CHANNELS}agents:\n{}{}",
                agent("support", "bots", "support"),
                agent("oncall", "bots", "")
            ),
            format!(
                "{CHANNELS}agents:\n{}{}",
                agent("support", "bots", ""),
                agent("oncall", "bots", "support")
            ),
        ),
        // A provider switch: support moves from bots to relay with its bot.
        (
            format!("{CHANNELS}agents:\n{}", agent("support", "bots", "support")),
            format!(
                "{CHANNELS}agents:\n{}",
                agent("support", "relay", "support")
            ),
        ),
    ];
    for (before, after) in scenarios {
        let fixture = GitFixture::new();
        let hosts = MemoryHosts::new(&[]);
        apply(&fixture, &hosts, &before, true, fixture.spawn());
        let checked = Arc::new(AtomicBool::new(false));
        let git = Arc::new(RecordingGit::new(fixture.spawn()));
        for nth in 1..=30 {
            let checked = checked.clone();
            let (reader, other) = (fixture.spawn(), fixture.spawn());
            let work = fixture.work.clone();
            git.pause(&["push", "--porcelain"], nth, move || {
                if checked.load(Ordering::SeqCst) {
                    return;
                }
                let at = |run| {
                    GitStore::new(&work, "escadre.yaml", "origin", "refs/escadre", false, run)
                };
                let snapshot = at(reader).read().unwrap();
                if snapshot.state.released.is_empty() {
                    return;
                }
                // Phase 2 is saved and phase 3 hasn't run: the bot is bound to nobody.
                assert_eq!(snapshot.state.released[0].bot, "SLACK_BOT_TOKEN");
                let codes: Vec<&str> = snapshot
                    .diagnostics
                    .iter()
                    .map(|d| d.code.as_str())
                    .collect();
                assert_eq!(codes, ["state/in-use"]);
                match at(other).lock(record("bob@laptop", "9b20c4d17e55")) {
                    Err(Error::Diagnostic(d)) => assert_eq!(d.code, "state/locked"),
                    result => {
                        panic!("another run locked a state between phase 2 and 3: {result:?}")
                    }
                }
                checked.store(true, Ordering::SeqCst);
            });
        }
        apply(&fixture, &hosts, &after, false, git.clone());
        assert!(
            checked.load(Ordering::SeqCst),
            "no save between phase 2 and phase 3"
        );
        let snapshot = store(&fixture, false, fixture.spawn()).read().unwrap();
        assert!(snapshot.state.released.is_empty(), "phase 3 bound the bot");
        assert!(snapshot.state.agents.contains_key("support"));
        assert_eq!(snapshot.diagnostics, vec![]);
    }
}
