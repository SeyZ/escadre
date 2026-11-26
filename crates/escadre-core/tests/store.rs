//! The state store (M9 spec §5, §7.1, §7.3): `LocalStore` keeps M1's `.escadre/state.json` and
//! M7's lock, saves only under the lock and skips a save that changes nothing; `apply_through`
//! saves through a store exactly where M4 spec §6.4's four phases save, and its bookkeeping
//! save (§7.1 step 9) there too.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use common::{
    FakeResolver, MemoryFs, config_path, ctx_for, fakes, listener, resolver, test_host,
    write_config, write_fixture,
};
use escadre_core::{
    AgentState, Audience, Hosts, INPUT_KEYS, LocalStore, LockInfo, Plan, PlanInputs, ProcessCheck,
    ResourceState, Snapshot, StaleHash, State, StateStore, StoreSetup, Unlocked, apply_plan,
    apply_through, compute_plan_with, hash_content, load_config, lock_lost, open_store,
    resolve_config,
};
use escadre_provider::{Diagnostic, Error, FileSystem, Result};
use indexmap::IndexMap;
use tempfile::TempDir;

/// §7.8's lock record, as an interrupted `escadre apply` left it.
fn left() -> LockInfo {
    LockInfo {
        pid: 4242,
        command: "apply".into(),
        id: Some("3f9a1c07b2de".into()),
        who: Some("alice@laptop".into()),
        when: Some("2026-11-10T14:03:22Z".into()),
        host: Some("laptop".into()),
        machine: Some("5b8e3f0c-1d2a-4e6b-9c7f-0a1b2c3d4e5f".into()),
        escadre: Some("0.1.0".into()),
    }
}

/// This run's record, on machine `this-machine` called `laptop`.
fn mine() -> LockInfo {
    LockInfo::new(
        "apply",
        "alice@laptop".into(),
        "laptop".into(),
        Some("this-machine".into()),
        SystemTime::now(),
        std::process::id(),
    )
}

/// Every process is gone, so any lock on this machine is stale.
struct Gone;

impl ProcessCheck for Gone {
    fn is_running(&self, _pid: u32) -> Option<bool> {
        Some(false)
    }
}

fn error_of<T: std::fmt::Debug>(result: Result<T>) -> Error {
    match result {
        Err(error) => error,
        Ok(value) => panic!("expected an error, got {value:?}"),
    }
}

fn diagnostic_of<T: std::fmt::Debug>(result: Result<T>) -> Diagnostic {
    match error_of(result) {
        Error::Diagnostic(d) => *d,
        other => panic!("expected a diagnostic, got {other:?}"),
    }
}

fn state_file(dir: &Path) -> PathBuf {
    dir.join(".escadre/state.json")
}

fn lock_file(dir: &Path) -> PathBuf {
    dir.join(".escadre/state.lock")
}

/// What `state.json` holds for `state`.
fn json(state: &State) -> String {
    serde_json::to_string_pretty(state).unwrap() + "\n"
}

/// A state with one agent, `reviewer` on `fake`.
fn one_agent() -> State {
    let mut state = State::empty();
    state.agents.insert(
        "reviewer".into(),
        AgentState {
            provider: "fake".into(),
            ..Default::default()
        },
    );
    state
}

#[test]
fn reads_a_missing_state_as_empty_without_creating_anything() {
    let dir = write_fixture(&[]);
    let mut store = LocalStore::new(dir.path());
    assert_eq!(
        store.read().unwrap(),
        Snapshot {
            state: State::empty(),
            bytes: Vec::new(),
            source: None,
            held_by: None,
            diagnostics: Vec::new(),
        }
    );
    assert!(!dir.path().join(".escadre").exists());
}

#[test]
fn reads_the_state_with_its_bytes_as_stored() {
    let stored = "{\"version\":1,\"agents\":{\"reviewer\":{\"provider\":\"fake\",\"rights\":{\"allow\":[],\"ask\":[],\"deny\":[]},\"resources\":{}}}}";
    let dir = write_fixture(&[(".escadre/state.json", stored)]);
    let snapshot = LocalStore::new(dir.path()).read().unwrap();
    assert_eq!(snapshot.state, one_agent());
    assert_eq!(snapshot.bytes, stored.as_bytes());
    assert_eq!(
        (snapshot.source, snapshot.held_by, snapshot.diagnostics),
        (None, None, vec![])
    );
}

#[test]
fn reports_an_invalid_state_with_m7s_wording() {
    let dir = write_fixture(&[(
        ".escadre/state.json",
        "{\n  \"version\": 1,\n  \"agents\": 3\n}\n",
    )]);
    assert_eq!(
        diagnostic_of(LocalStore::new(dir.path()).read()),
        Diagnostic::error(
            "state/invalid",
            "can't read .escadre/state.json: line 3, column 13"
        )
        .with_fix("restore it from git or a backup")
    );
}

#[test]
fn names_the_state_by_its_file() {
    let dir = write_fixture(&[]);
    assert_eq!(
        LocalStore::new(dir.path()).location(),
        ".escadre/state.json"
    );
}

#[test]
fn refuses_to_save_without_the_lock() {
    let dir = write_fixture(&[]);
    let mut store = LocalStore::new(dir.path());
    store.read().unwrap();
    let error = error_of(store.save(&one_agent()));
    assert!(
        matches!(&error, Error::Message(m) if m == "state saved without a lock"),
        "{error:?}"
    );
    assert!(!dir.path().join(".escadre").exists());
}

#[test]
fn refuses_to_save_once_unlocked() {
    let dir = write_fixture(&[]);
    let mut store = LocalStore::new(dir.path());
    store.lock(mine()).unwrap();
    store.save(&one_agent()).unwrap();
    assert_eq!(store.unlock().unwrap(), vec![]);
    let error = error_of(store.save(&State::empty()));
    assert!(
        matches!(&error, Error::Message(m) if m == "state saved without a lock"),
        "{error:?}"
    );
    assert_eq!(
        std::fs::read_to_string(state_file(dir.path())).unwrap(),
        json(&one_agent())
    );
}

#[test]
fn saves_m1s_bytes_under_the_lock_and_leaves_no_temp_file() {
    let dir = write_fixture(&[]);
    let mut store = LocalStore::new(dir.path());
    store.lock(mine()).unwrap();
    store.read().unwrap();
    store.save(&one_agent()).unwrap();
    assert_eq!(
        std::fs::read_to_string(state_file(dir.path())).unwrap(),
        json(&one_agent())
    );
    assert!(!dir.path().join(".escadre/state.json.tmp").exists());
    store.unlock().unwrap();
}

#[test]
fn skips_a_save_whose_bytes_didnt_change() {
    let dir = write_fixture(&[(".escadre/state.json", &json(&one_agent()))]);
    let mut store = LocalStore::new(dir.path());
    store.lock(mine()).unwrap();
    let snapshot = store.read().unwrap();
    // Changed behind the store's back, so a write would show.
    std::fs::write(state_file(dir.path()), "edited\n").unwrap();
    store.save(&snapshot.state).unwrap();
    assert_eq!(
        std::fs::read_to_string(state_file(dir.path())).unwrap(),
        "edited\n",
        "the same bytes as read: nothing written"
    );
    store.save(&State::empty()).unwrap();
    assert_eq!(
        std::fs::read_to_string(state_file(dir.path())).unwrap(),
        json(&State::empty())
    );
    std::fs::write(state_file(dir.path()), "edited again\n").unwrap();
    store.save(&State::empty()).unwrap();
    assert_eq!(
        std::fs::read_to_string(state_file(dir.path())).unwrap(),
        "edited again\n",
        "the same bytes as last saved: nothing written"
    );
    store.unlock().unwrap();
}

#[test]
fn takes_the_lock_with_this_runs_record_and_removes_it_at_unlock() {
    let dir = write_fixture(&[]);
    let mut store = LocalStore::new(dir.path());
    let record = mine();
    assert_eq!(store.lock(record.clone()).unwrap(), vec![]);
    assert_eq!(
        std::fs::read_to_string(lock_file(dir.path())).unwrap(),
        record.to_json()
    );
    assert_eq!(store.unlock().unwrap(), vec![]);
    assert!(!lock_file(dir.path()).exists());
    assert!(
        !dir.path().join(".escadre").exists(),
        "the directory the lock made goes when it's left empty"
    );
    assert_eq!(store.unlock().unwrap(), vec![], "nothing left to unlock");
}

#[test]
fn refuses_a_lock_another_run_holds_with_m7s_message_and_no_location() {
    let theirs = LockInfo {
        pid: std::process::id(),
        machine: Some("this-machine".into()),
        ..left()
    };
    let dir = write_fixture(&[(".escadre/state.lock", &theirs.to_json())]);
    let mut store = LocalStore::new(dir.path());
    let d = diagnostic_of(store.lock(mine()));
    assert_eq!(
        d,
        Diagnostic::error(
            "state/locked",
            format!(
                "escadre apply (pid {}) is using .escadre/state.json",
                std::process::id()
            )
        )
        .with_fix("wait for it to finish, or delete .escadre/state.lock if no escadre is running")
    );
    assert!(d.path.is_empty() && d.location.is_none());
    assert_eq!(
        std::fs::read_to_string(lock_file(dir.path())).unwrap(),
        theirs.to_json()
    );
    let error = error_of(store.save(&State::empty()));
    assert!(matches!(&error, Error::Message(m) if m == "state saved without a lock"));
}

#[test]
fn takes_over_a_stale_lock_with_m7s_warning() {
    let stale = LockInfo {
        command: "destroy".into(),
        machine: Some("this-machine".into()),
        ..left()
    };
    let dir = write_fixture(&[(".escadre/state.lock", &stale.to_json())]);
    let mut store = LocalStore::with_processes(dir.path(), Box::new(Gone));
    let record = mine();
    assert_eq!(
        store.lock(record.clone()).unwrap(),
        vec![Diagnostic::warning(
            "state/stale-lock",
            "removed a lock left by escadre destroy (pid 4242), which isn't running"
        )]
    );
    assert_eq!(
        std::fs::read_to_string(lock_file(dir.path())).unwrap(),
        record.to_json()
    );
    store.unlock().unwrap();
}

#[test]
fn unlock_warns_and_leaves_a_lock_another_run_put_in_its_place() {
    let dir = write_fixture(&[]);
    let mut store = LocalStore::new(dir.path());
    let record = mine();
    store.lock(record.clone()).unwrap();
    std::fs::write(lock_file(dir.path()), left().to_json()).unwrap();
    assert_eq!(
        store.unlock().unwrap(),
        vec![lock_lost(record.id.as_deref().unwrap())]
    );
    assert_eq!(
        std::fs::read_to_string(lock_file(dir.path())).unwrap(),
        left().to_json()
    );
}

#[test]
fn force_unlock_removes_the_named_lock_and_returns_its_record() {
    let dir = write_fixture(&[(".escadre/state.lock", &left().to_json())]);
    let mut store = LocalStore::new(dir.path());
    assert_eq!(
        store.force_unlock("3f9a1c07b2de").unwrap(),
        Unlocked {
            diagnostic: Diagnostic::warning(
                "state/force-unlocked",
                "removed lock 3f9a1c07b2de, taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC"
            ),
            lock: Some(left()),
        }
    );
    assert!(!lock_file(dir.path()).exists());
}

#[test]
fn force_unlock_without_a_lock_says_there_is_none() {
    let dir = write_fixture(&[]);
    assert_eq!(
        LocalStore::new(dir.path())
            .force_unlock("3f9a1c07b2de")
            .unwrap(),
        Unlocked {
            diagnostic: Diagnostic::warning("state/no-lock", "there's no lock to remove"),
            lock: None,
        }
    );
    assert!(!dir.path().join(".escadre").exists());
}

#[test]
fn force_unlock_refuses_another_id_and_leaves_the_lock() {
    let dir = write_fixture(&[(".escadre/state.lock", &left().to_json())]);
    assert_eq!(
        diagnostic_of(LocalStore::new(dir.path()).force_unlock("9b20c4d17e55")),
        Diagnostic::error(
            "state/unlock-mismatch",
            "the lock is 3f9a1c07b2de, taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC, not 9b20c4d17e55"
        )
        .with_fix("if that run is gone, rerun with 3f9a1c07b2de")
    );
    assert_eq!(
        std::fs::read_to_string(lock_file(dir.path())).unwrap(),
        left().to_json()
    );
}

#[test]
fn force_unlock_refuses_a_record_without_an_id() {
    let dir = write_fixture(&[(
        ".escadre/state.lock",
        "{\"pid\": 4242, \"command\": \"apply\"}\n",
    )]);
    assert_eq!(
        diagnostic_of(LocalStore::new(dir.path()).force_unlock("3f9a1c07b2de")),
        Diagnostic::error(
            "state/unlock-mismatch",
            "the lock taken by an unknown user for escadre apply has no id, so it isn't 3f9a1c07b2de"
        )
        .with_fix("if no escadre is running, delete .escadre/state.lock")
    );
    assert!(lock_file(dir.path()).exists());
}

#[test]
fn checks_nothing_about_the_checkout_or_the_source() {
    let dir = write_config("agents: {}\n", &[]);
    let mut store = LocalStore::new(dir.path());
    store.check_checkout(&[config_path(&dir)]).unwrap();
    let snapshot = store.read().unwrap();
    store.check_source(&snapshot).unwrap();
}

#[test]
fn opens_the_local_store_for_a_config_without_state() {
    let dir = write_config(
        "agents: {}\n",
        &[(".escadre/state.json", &json(&one_agent()))],
    );
    let config = load_config(&config_path(&dir), "escadre.yaml")
        .config
        .unwrap();
    let env = BTreeMap::new();
    let mut store = open_store(
        &config,
        StoreSetup {
            env: &env,
            hidden: Vec::new(),
            init: false,
            take_over: false,
            mask: None,
        },
    );
    assert_eq!(store.location(), ".escadre/state.json");
    assert_eq!(store.read().unwrap().state, one_agent());
}

// apply_through

const VALUES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
];

const CHANNELS: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n";

/// `support` listens to the `support` channel; `triager` and `old` are plain `fake` agents.
const FIRST: &str = "agents:\n  support:\n    provider: fake\n    role: ./role.md\n    listens: [support]\n  triager:\n    provider: fake\n    role: ./role.md\n  old:\n    provider: fake\n    role: ./role.md\n";

/// Every phase has work: `support` changes its role and gives its channel to the new `oncall`
/// (phases 1 to 3), `triager` switches to `fake2` (phases 1 and 4) and `old` goes (phase 4).
const SECOND: &str = "agents:\n  support:\n    provider: fake\n    role: ./other.md\n  oncall:\n    provider: fake\n    role: ./role.md\n    listens: [support]\n  triager:\n    provider: fake2\n    role: ./role.md\n";

/// `fake` with channels, and `fake2`.
fn providers() -> FakeResolver {
    let (_, fake2) = fakes();
    resolver([listener().arc(), fake2])
}

/// A `MemoryFs` that notes what `state.json` holds right before each write and removal on the
/// host.
struct Watched {
    fs: MemoryFs,
    state: PathBuf,
    seen: Mutex<Vec<String>>,
}

impl Watched {
    fn new(dir: &Path) -> Watched {
        Watched {
            fs: MemoryFs::new(),
            state: state_file(dir),
            seen: Mutex::new(Vec::new()),
        }
    }

    fn note(&self, operation: &str, path: &str) {
        let state = std::fs::read_to_string(&self.state).unwrap_or_default();
        self.seen
            .lock()
            .unwrap()
            .push(format!("{operation} {path}\n{state}"));
    }

    fn seen(&self) -> Vec<String> {
        self.seen.lock().unwrap().clone()
    }
}

impl FileSystem for Watched {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.fs.read(path)
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.note("write", path);
        self.fs.write(path, content)
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.note("remove", path);
        self.fs.remove(path, prune_up_to)
    }
}

/// A `LocalStore` that notes each save it's asked for: every agent with its provider and the
/// labels of its resources, a switch's `retiring` record, and the bots in `released`; and each
/// state it saved, whole.
struct Recording {
    inner: LocalStore,
    saves: Vec<String>,
    states: Vec<State>,
}

impl Recording {
    fn new(dir: &Path) -> Recording {
        Recording {
            inner: LocalStore::new(dir),
            saves: Vec::new(),
            states: Vec::new(),
        }
    }
}

impl StateStore for Recording {
    fn location(&self) -> String {
        self.inner.location()
    }
    fn read(&mut self) -> Result<Snapshot> {
        self.inner.read()
    }
    fn check_checkout(&mut self, files: &[PathBuf]) -> Result<()> {
        self.inner.check_checkout(files)
    }
    fn lock(&mut self, lock: LockInfo) -> Result<Vec<Diagnostic>> {
        self.inner.lock(lock)
    }
    fn check_source(&mut self, snapshot: &Snapshot) -> Result<()> {
        self.inner.check_source(snapshot)
    }
    fn save(&mut self, state: &State) -> Result<()> {
        self.saves.push(describe(state));
        self.states.push(state.clone());
        self.inner.save(state)
    }
    fn remove_started(&mut self) -> std::result::Result<(), Box<Diagnostic>> {
        self.inner.remove_started()
    }
    fn unlock(&mut self) -> Result<Vec<Diagnostic>> {
        self.inner.unlock()
    }
    fn force_unlock(&mut self, id: &str) -> Result<Unlocked> {
        self.inner.force_unlock(id)
    }
}

fn describe(state: &State) -> String {
    let labels = |resources: &IndexMap<String, ResourceState>| {
        let labels: Vec<&str> = resources.values().map(|r| r.label.as_str()).collect();
        labels.join(",")
    };
    let mut parts: Vec<String> = Vec::new();
    for (name, agent) in &state.agents {
        parts.push(format!(
            "{name}:{}[{}]",
            agent.provider,
            labels(&agent.resources)
        ));
        if let Some(retiring) = &agent.retiring {
            parts.push(format!(
                "retiring:{}[{}]",
                retiring.provider,
                labels(&retiring.resources)
            ));
        }
    }
    for released in &state.released {
        parts.push(format!("released:{}", released.bot));
    }
    parts.join(" ")
}

/// `apply`'s plan of `agents` (after `CHANNELS`) against `state`, with every channel token set.
fn plan(dir: &TempDir, agents: &str, state: &State, hosts: &dyn Hosts) -> Plan {
    std::fs::write(config_path(dir), format!("{CHANNELS}{agents}")).unwrap();
    let config = load_config(&config_path(dir), "escadre.yaml")
        .config
        .unwrap();
    let resolution = resolve_config(&config, &providers(), &test_host());
    assert_eq!(resolution.all_diagnostics(), vec![]);
    let inputs = PlanInputs {
        values: VALUES
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        // Rendered with the values, as `apply` plans (M4 spec §2.3).
        for_apply: true,
        config: Some(&config),
        ..Default::default()
    };
    let out = compute_plan_with(&resolution.agents, state, &providers(), hosts, &inputs);
    let errors: Vec<&Diagnostic> = out
        .diagnostics
        .iter()
        .chain(&out.channel_diagnostics)
        .filter(|d| d.is_error())
        .collect();
    assert!(errors.is_empty(), "{errors:?}");
    out.plan
}

/// What applying `FIRST`, then `SECOND`, left: what each host operation saw in `state.json`,
/// the final `state.json`, and the saves each apply asked of the store (none through
/// `apply_plan`).
struct Applied {
    seen: Vec<String>,
    last: String,
    saves: Vec<Vec<String>>,
}

/// Applies `FIRST`, then `SECOND`, with `apply_plan`, or with `apply_through` and a recording
/// `LocalStore` that holds the lock (`through`).
fn apply_both(through: bool) -> Applied {
    let dir = write_config(
        "agents: {}\n",
        &[("role.md", "Answer.\n"), ("other.md", "Triage.\n")],
    );
    let fs = Watched::new(dir.path());
    let hosts = ctx_for(&fs);
    let mut store = Recording::new(dir.path());
    store.lock(mine()).unwrap();
    let mut state = store.read().unwrap().state;
    let mut saves = Vec::new();
    for agents in [FIRST, SECOND] {
        let plan = plan(&dir, agents, &state, &hosts);
        state = match through {
            true => apply_through(
                &plan,
                &state,
                &mut store,
                &providers(),
                &hosts,
                &mut |_, _| {},
            ),
            false => apply_plan(&plan, &state, dir.path(), &providers(), &hosts, &mut |_| {}),
        }
        .unwrap();
        saves.push(std::mem::take(&mut store.saves));
    }
    store.unlock().unwrap();
    Applied {
        seen: fs.seen(),
        last: std::fs::read_to_string(state_file(dir.path())).unwrap(),
        saves,
    }
}

#[test]
fn saves_through_the_store_where_each_of_the_four_phases_saves() {
    let applied = apply_both(true);
    assert_eq!(
        applied.saves[0],
        [
            // Phase 1: each agent recorded before its role is written.
            "support:fake[role]",
            "support:fake[role] triager:fake[role]",
            "support:fake[role] triager:fake[role] old:fake[role]",
            // Phase 3: the channel recorded before it's bound, then its tombstones dropped.
            "support:fake[role,channels/support] triager:fake[role] old:fake[role]",
            "support:fake[role,channels/support] triager:fake[role] old:fake[role]",
        ]
    );
    assert_eq!(
        applied.saves[1],
        [
            // Phase 1: the update, the create and the switch's create, each before its writes.
            "support:fake[role,channels/support] triager:fake[role] old:fake[role]",
            "support:fake[role,channels/support] triager:fake[role] old:fake[role] oncall:fake[role]",
            "support:fake[role,channels/support] triager:fake2[role] retiring:fake[role] old:fake[role] oncall:fake[role]",
            // Phase 2: the channel removed, with a tombstone for its bot.
            "support:fake[role] triager:fake2[role] retiring:fake[role] old:fake[role] oncall:fake[role] released:SLACK_BOT_TOKEN",
            // Phase 3: bound to oncall, then the tombstone dropped.
            "support:fake[role] triager:fake2[role] retiring:fake[role] old:fake[role] oncall:fake[role,channels/support] released:SLACK_BOT_TOKEN",
            "support:fake[role] triager:fake2[role] retiring:fake[role] old:fake[role] oncall:fake[role,channels/support]",
            // Phase 4: the switch's old record, then old.
            "support:fake[role] triager:fake2[role] old:fake[role] oncall:fake[role,channels/support]",
            "support:fake[role] triager:fake2[role] oncall:fake[role,channels/support]",
        ]
    );
}

#[test]
fn every_host_operation_sees_the_state_apply_plan_would_have_saved() {
    let (plain, through) = (apply_both(false), apply_both(true));
    assert_eq!(plain.saves, [Vec::<String>::new(), Vec::new()]);
    assert_eq!(plain.seen.len(), 11, "{:#?}", plain.seen);
    assert_eq!(through.seen, plain.seen);
    assert_eq!(through.last, plain.last);
}

#[test]
fn apply_through_touches_no_host_without_the_lock() {
    let dir = write_config("agents: {}\n", &[("role.md", "Answer.\n")]);
    let fs = Watched::new(dir.path());
    let hosts = ctx_for(&fs);
    let mut store = LocalStore::new(dir.path());
    let state = store.read().unwrap().state;
    let plan = plan(&dir, FIRST, &state, &hosts);
    let d = diagnostic_of(apply_through(
        &plan,
        &state,
        &mut store,
        &providers(),
        &hosts,
        &mut |_, _| {},
    ));
    assert_eq!(
        d,
        Diagnostic::error("apply/failed", "state saved without a lock").with_agent("support")
    );
    assert_eq!(fs.seen(), Vec::<String>::new());
    assert!(fs.fs.files().is_empty());
    assert!(!state_file(dir.path()).exists());
}

/// `triager` has an owner, so the file has team features (M9 spec §3.3).
const OWNED: &str =
    "agents:\n  triager:\n    provider: fake\n    owner: \"@alice\"\n    role: ./role.md\n";

#[test]
fn records_owners_and_inputs_through_the_store_and_saves_a_refresh_there_once() {
    let dir = write_config("agents: {}\n", &[("role.md", "Answer.\n")]);
    let fs = Watched::new(dir.path());
    let hosts = ctx_for(&fs);
    let mut store = Recording::new(dir.path());
    store.lock(mine()).unwrap();
    let empty = store.read().unwrap().state;
    let plan_one = plan(&dir, OWNED, &empty, &hosts);
    let created = apply_through(
        &plan_one,
        &empty,
        &mut store,
        &providers(),
        &hosts,
        &mut |_, _| {},
    )
    .unwrap();
    let record = &created.agents["triager"];
    assert_eq!(record.owner.as_deref(), Some("@alice"));
    assert_eq!(record.audience, Audience::Shared);
    assert_eq!(record.inputs.keys().collect::<Vec<_>>(), INPUT_KEYS);
    assert_eq!(record.inputs, plan_one.changes[0].next_inputs);
    // A record that lost its digests: the plan changes nothing and refreshes it.
    let mut stale = created.clone();
    stale.agents["triager"].inputs.clear();
    store.save(&stale).unwrap();
    let refresh = plan(&dir, OWNED, &stale, &hosts);
    assert_eq!(refresh.changes, vec![]);
    assert_eq!(refresh.refresh.keys().collect::<Vec<_>>(), ["triager"]);
    store.saves.clear();
    let operations = fs.seen().len();
    let refreshed = apply_through(
        &refresh,
        &stale,
        &mut store,
        &providers(),
        &hosts,
        &mut |_, _| {},
    )
    .unwrap();
    assert_eq!(refreshed, created);
    assert_eq!(store.saves.len(), 1);
    assert_eq!(fs.seen().len(), operations);
    assert_eq!(
        std::fs::read_to_string(state_file(dir.path())).unwrap(),
        json(&created)
    );
    store.unlock().unwrap();
}

/// `triager` as `OWNED` writes it, and a new `second`.
const OWNED_AND_SECOND: &str = "agents:\n  triager:\n    provider: fake\n    owner: \"@alice\"\n    role: ./role.md\n  second:\n    provider: fake\n    owner: \"@alice\"\n    role: ./role.md\n";

#[test]
fn saves_a_stale_hash_through_the_store_before_phase_1() {
    let dir = write_config("agents: {}\n", &[("role.md", "Answer.\n")]);
    let fs = Watched::new(dir.path());
    let hosts = ctx_for(&fs);
    let mut store = Recording::new(dir.path());
    store.lock(mine()).unwrap();
    let empty = store.read().unwrap().state;
    let first = plan(&dir, OWNED, &empty, &hosts);
    let created = apply_through(
        &first,
        &empty,
        &mut store,
        &providers(),
        &hosts,
        &mut |_, _| {},
    )
    .unwrap();
    let (id, recorded) = created.agents["triager"].resources.first().unwrap();
    let mut next = plan(&dir, OWNED_AND_SECOND, &created, &hosts);
    assert_eq!(next.changes.len(), 1, "only second is created");
    // triager's file was edited to what the config renders anyway: a stale hash.
    next.stale_hashes.push(StaleHash {
        agent: "triager".into(),
        id: id.clone(),
        hash: hash_content("Edited.\n"),
        channel: recorded.channel.clone(),
        bot: recorded.bot.clone(),
        vars: recorded.vars.clone(),
    });
    store.states.clear();
    let operations = fs.seen().len();
    apply_through(
        &next,
        &created,
        &mut store,
        &providers(),
        &hosts,
        &mut |_, _| {},
    )
    .unwrap();
    let mut refreshed = created.clone();
    refreshed.agents["triager"].resources[id.as_str()].hash = hash_content("Edited.\n");
    assert_eq!(
        store.states.first(),
        Some(&refreshed),
        "saved first, before phase 1 records second"
    );
    assert!(store.states.len() > 1);
    assert!(
        fs.seen()[operations].contains(&hash_content("Edited.\n")),
        "the first host operation sees it saved"
    );
    store.unlock().unwrap();
}
