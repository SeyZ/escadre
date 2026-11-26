//! Imports with shared state (M9 spec §7.7, §7.1 step 9): `State.imported`, records nothing
//! destroys, taken as an agent's record once the config names it, and moved into `agents` by the
//! first apply that does.

mod common;

use std::collections::BTreeMap;

use common::bots::{CHANNELS, VALUES, agent, bots};
use common::{MemoryHosts, config_path, fake, resolver, test_host, write_config};
use escadre_core::{
    LoadedConfig, LocalStore, LockInfo, PlanInputs, PlanMode, PlanOutput, Snapshot, State,
    StateStore, Unlocked, apply_through, compute_plan_with, imported_diagnostics, imported_view,
    load_config, read_state, resolve_config,
};
use escadre_provider::{Diagnostic, Result};
use tempfile::TempDir;

const OWNED: &str =
    "agents:\n  reviewer:\n    provider: fake\n    owner: \"@alice\"\n    role: ./role.md\n";
const BOTH: &str = "agents:\n  reviewer:\n    provider: fake\n    owner: \"@alice\"\n    role: ./role.md\n  writer:\n    provider: fake\n    owner: \"@bob\"\n    role: ./role.md\n";

/// A store that keeps every state it's asked to save, then saves it as `LocalStore` would.
struct Saves {
    inner: LocalStore,
    seen: Vec<State>,
}

impl StateStore for Saves {
    fn location(&self) -> String {
        self.inner.location()
    }
    fn read(&mut self) -> Result<Snapshot> {
        self.inner.read()
    }
    fn check_checkout(&mut self, files: &[std::path::PathBuf]) -> Result<()> {
        self.inner.check_checkout(files)
    }
    fn lock(&mut self, lock: LockInfo) -> Result<Vec<Diagnostic>> {
        self.inner.lock(lock)
    }
    fn check_source(&mut self, snapshot: &Snapshot) -> Result<()> {
        self.inner.check_source(snapshot)
    }
    fn save(&mut self, state: &State) -> Result<()> {
        self.seen.push(state.clone());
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

struct Site {
    dir: TempDir,
    hosts: MemoryHosts,
}

impl Site {
    fn new() -> Site {
        Site {
            dir: write_config("agents: {}\n", &[("role.md", "Answer.\n")]),
            hosts: MemoryHosts::new(&[]),
        }
    }

    fn config(&self, yaml: &str) -> LoadedConfig {
        std::fs::write(config_path(&self.dir), yaml).unwrap();
        load_config(&config_path(&self.dir), "escadre.yaml")
            .config
            .unwrap()
    }

    fn providers() -> common::FakeResolver {
        resolver(vec![fake().arc(), bots("bots").arc()])
    }

    /// `yaml` planned on `state` as `run.rs` plans it: on the view, with `Plan::imported` set.
    fn plan(&self, yaml: &str, state: &State, mode: PlanMode) -> PlanOutput {
        self.plan_and_view(yaml, state, mode).0
    }

    fn plan_and_view(&self, yaml: &str, state: &State, mode: PlanMode) -> (PlanOutput, State) {
        self.plan_through(yaml, state, mode, &Site::providers())
    }

    /// `plan_and_view` through `providers`.
    fn plan_through(
        &self,
        yaml: &str,
        state: &State,
        mode: PlanMode,
        providers: &common::FakeResolver,
    ) -> (PlanOutput, State) {
        let config = self.config(yaml);
        let resolution = resolve_config(&config, providers, &test_host());
        assert_eq!(resolution.all_diagnostics(), vec![]);
        let configured: Vec<&str> = resolution
            .agents
            .iter()
            .map(|a| a.spec.name.as_str())
            .collect();
        let (view, moved) = imported_view(state, &configured);
        let values: BTreeMap<String, String> = VALUES
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        let inputs = PlanInputs {
            values,
            refuse_handovers: false,
            for_apply: true,
            config: Some(&config),
            mode,
        };
        let mut out = compute_plan_with(&resolution.agents, &view, providers, &self.hosts, &inputs);
        out.plan.imported = moved;
        (out, view)
    }

    /// Plans `yaml` on the state on disk and applies it through a locked store. Returns every
    /// state the apply asked the store to save.
    fn apply(&self, yaml: &str) -> Vec<State> {
        let state = read_state(self.dir.path()).unwrap();
        let (out, view) = self.plan_and_view(yaml, &state, PlanMode::Online);
        let mut store = Saves {
            inner: LocalStore::new(self.dir.path()),
            seen: Vec::new(),
        };
        let env = BTreeMap::new();
        store.lock(LockInfo::this_run("apply", &env)).unwrap();
        store.read().unwrap();
        apply_through(
            &out.plan,
            &view,
            &mut store,
            &Site::providers(),
            &self.hosts,
            &mut |_, _| {},
        )
        .unwrap();
        store.unlock().unwrap();
        store.seen
    }

    /// Moves `agent`'s record from `agents` to `imported` in the state on disk, as an import with
    /// the git backend would have left it.
    fn import_by_hand(&self, agent: &str) -> State {
        let mut state = read_state(self.dir.path()).unwrap();
        let record = state.agents.shift_remove(agent).unwrap();
        state.imported.insert(agent.to_string(), record);
        escadre_core::write_state(self.dir.path(), &state).unwrap();
        state
    }
}

fn keys<T>(map: &indexmap::IndexMap<String, T>) -> Vec<&str> {
    map.keys().map(String::as_str).collect()
}

#[test]
fn writes_imported_after_released_and_nothing_when_empty() {
    let empty = serde_json::to_string_pretty(&State::empty()).unwrap();
    assert_eq!(empty, "{\n  \"version\": 1,\n  \"agents\": {}\n}");
    let site = Site::new();
    site.apply(OWNED);
    let state = site.import_by_hand("reviewer");
    let text = std::fs::read_to_string(site.dir.path().join(".escadre/state.json")).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let top: Vec<&str> = value
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    assert_eq!(top, ["version", "agents", "imported"]);
    assert_eq!(serde_json::from_str::<State>(&text).unwrap(), state);
}

#[test]
fn takes_the_imported_record_of_a_configured_agent_as_its_record() {
    let site = Site::new();
    site.apply(OWNED);
    let state = site.import_by_hand("reviewer");
    let (view, moved) = imported_view(&state, &["reviewer"]);
    assert_eq!(moved, ["reviewer"]);
    assert_eq!(keys(&view.agents), ["reviewer"]);
    assert!(view.imported.is_empty());
    let out = site.plan(OWNED, &state, PlanMode::Online);
    assert_eq!(
        out.plan.changes,
        vec![],
        "unchanged against its imported record"
    );
    assert_eq!(out.plan.imported, ["reviewer"]);
    assert_eq!(
        imported_diagnostics(
            &state,
            &["reviewer"],
            "the state on origin",
            true,
            "escadre.yaml"
        ),
        vec![]
    );
}

#[test]
fn leaves_an_imported_agent_the_config_lacks_alone_and_warns_once() {
    let site = Site::new();
    site.apply(BOTH);
    let state = site.import_by_hand("writer");
    let out = site.plan(OWNED, &state, PlanMode::Online);
    assert_eq!(out.plan.changes, vec![], "never destroyed");
    let warning = Diagnostic::warning(
        "state/imported",
        "writer was imported, and waits for a commit that adds it to escadre.yaml",
    )
    .with_fix("merge the change that adds it, or remove it from the state with escadre state push");
    assert_eq!(
        imported_diagnostics(
            &state,
            &["reviewer"],
            "the state on origin",
            true,
            "escadre.yaml"
        ),
        vec![warning.clone().with_path(vec!["state".into()])]
    );
    assert_eq!(
        imported_diagnostics(
            &state,
            &["reviewer"],
            ".escadre/state.json",
            false,
            "escadre.yaml"
        ),
        vec![warning]
    );
    // The config file it names is the one this run read (`--config fleets/eu.yaml`).
    assert_eq!(
        imported_diagnostics(
            &state,
            &["reviewer"],
            ".escadre/state.json",
            false,
            "eu.yaml"
        )[0]
        .message,
        "writer was imported, and waits for a commit that adds it to eu.yaml"
    );
    let saves = site.apply(OWNED);
    assert!(
        saves.iter().all(|s| keys(&s.imported) == ["writer"]),
        "kept in imported"
    );
    assert_eq!(
        keys(&read_state(site.dir.path()).unwrap().imported),
        ["writer"]
    );
}

#[test]
fn refuses_an_agent_both_applied_and_imported() {
    let site = Site::new();
    site.apply(OWNED);
    let mut state = read_state(site.dir.path()).unwrap();
    state
        .imported
        .insert("reviewer".into(), state.agents["reviewer"].clone());
    assert_eq!(
        imported_diagnostics(
            &state,
            &["reviewer"],
            "the state on origin",
            true,
            "escadre.yaml"
        ),
        vec![
            Diagnostic::error(
                "state/imported-twice",
                "the state on origin lists reviewer both as applied and as imported",
            )
            .with_fix("remove one of the two with escadre state push")
            .with_path(vec!["state".into()])
        ]
    );
    let (view, moved) = imported_view(&state, &["reviewer"]);
    assert!(moved.is_empty(), "the applied record stays the agent's");
    assert_eq!(view.agents, state.agents);
}

#[test]
fn moves_a_changed_imported_record_into_agents_with_its_first_save() {
    let site = Site::new();
    site.apply(BOTH);
    site.import_by_hand("reviewer");
    site.import_by_hand("writer");
    // reviewer changes; writer isn't configured any more.
    std::fs::write(site.dir.path().join("role.md"), "Answer briefly.\n").unwrap();
    let saves = site.apply(OWNED);
    assert!(!saves.is_empty());
    assert_eq!(
        keys(&saves[0].agents),
        ["reviewer"],
        "phase 1 records it under agents"
    );
    assert_eq!(keys(&saves[0].imported), ["writer"]);
    let last = read_state(site.dir.path()).unwrap();
    assert_eq!(keys(&last.agents), ["reviewer"]);
    assert_eq!(keys(&last.imported), ["writer"]);
}

#[test]
fn moves_an_unchanged_imported_record_in_the_bookkeeping_save() {
    let site = Site::new();
    site.apply(BOTH);
    site.import_by_hand("writer");
    let saves = site.apply(BOTH);
    assert_eq!(saves.len(), 1, "the bookkeeping save alone");
    assert_eq!(keys(&saves[0].agents), ["reviewer", "writer"]);
    assert!(saves[0].imported.is_empty());
    // Nothing left to move: every save it offers holds the state as read.
    let before = read_state(site.dir.path()).unwrap();
    assert!(site.apply(BOTH).iter().all(|s| *s == before));
}

#[test]
fn never_destroys_an_imported_record() {
    let site = Site::new();
    site.apply(OWNED);
    let state = site.import_by_hand("reviewer");
    let out = site.plan("agents: {}\n", &state, PlanMode::Online);
    assert_eq!(out.plan.changes, vec![]);
    let out = site.plan("agents: {}\n", &state, PlanMode::Offline);
    assert_eq!(out.plan.changes, vec![]);
}

#[test]
fn plans_an_imported_record_offline_as_the_agents_record() {
    let site = Site::new();
    site.apply(OWNED);
    let state = site.import_by_hand("reviewer");
    let out = site.plan(OWNED, &state, PlanMode::Offline);
    assert_eq!(out.plan.changes, vec![], "its inputs match");
    std::fs::write(site.dir.path().join("role.md"), "Answer briefly.\n").unwrap();
    let out = site.plan(OWNED, &state, PlanMode::Offline);
    assert_eq!(out.plan.changes.len(), 1);
    assert_eq!(out.plan.changes[0].inputs, ["role"]);
}

#[test]
fn refuses_to_hand_over_a_bot_an_imported_agent_the_config_lacks_holds() {
    let site = Site::new();
    let before = format!("{CHANNELS}agents:\n{}", agent("support", "bots", "support"));
    site.apply(&before);
    let state = site.import_by_hand("support");
    let after = format!("{CHANNELS}agents:\n{}", agent("oncall", "bots", "support"));
    for mode in [PlanMode::Online, PlanMode::Offline] {
        let out = site.plan(&after, &state, mode);
        let handover: Vec<&Diagnostic> = out
            .channel_diagnostics
            .iter()
            .filter(|d| d.code == "channel/handover")
            .collect();
        assert_eq!(
            handover.len(),
            1,
            "{mode:?}: {:?} {:?}",
            out.channel_diagnostics,
            out.diagnostics
        );
        assert!(
            handover[0].is_error(),
            "even when apply is given --handover"
        );
        assert_eq!(
            handover[0].message,
            "the bot behind support (SLACK_BOT_TOKEN) is held by support on bots"
        );
        assert_eq!(
            handover[0].fix.as_deref(),
            Some(
                "merge the change that adds support, or remove it from the state with escadre state push"
            )
        );
    }
}

#[test]
fn counts_imported_records_as_holders_of_a_bot_held_twice() {
    let site = Site::new();
    let before = format!("{CHANNELS}agents:\n{}", agent("support", "bots", "support"));
    site.apply(&before);
    let mut state = site.import_by_hand("support");
    state
        .agents
        .insert("oncall".into(), state.imported["support"].clone());
    let after = format!("{CHANNELS}agents:\n{}", agent("oncall", "bots", "support"));
    for mode in [PlanMode::Online, PlanMode::Offline] {
        let out = site.plan(&after, &state, mode);
        let twice: Vec<&str> = out
            .channel_diagnostics
            .iter()
            .filter(|d| d.code == "state/channel-held-twice")
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(
            twice,
            [".escadre/state.json says oncall and support both hold SLACK_BOT_TOKEN"],
            "{mode:?}"
        );
    }
}

#[test]
fn keeps_an_unrecorded_imported_record_in_imported_until_the_bookkeeping_save() {
    let site = Site::new();
    site.apply(BOTH);
    site.import_by_hand("writer");
    // reviewer changes hands; writer, configured and unchanged, waits for the last save.
    let saves = site.apply(&BOTH.replacen("\"@alice\"", "\"@carol\"", 1));
    assert_eq!(saves.len(), 2, "phase 1's save, then the bookkeeping save");
    assert_eq!(keys(&saves[0].agents), ["reviewer"]);
    assert_eq!(keys(&saves[0].imported), ["writer"]);
    assert_eq!(keys(&saves[1].agents), ["reviewer", "writer"]);
    assert!(saves[1].imported.is_empty());
}

#[test]
fn keeps_pending_imported_records_in_imported_in_the_early_refresh_save() {
    let site = Site::new();
    site.apply(BOTH);
    let mut state = site.import_by_hand("writer");
    // reviewer's file is as the config wants it, but its record holds another hash: refreshed in
    // the save before phase 1, which a new agent makes run.
    for record in state.agents["reviewer"].resources.values_mut() {
        record.hash = "0000".into();
    }
    escadre_core::write_state(site.dir.path(), &state).unwrap();
    let three = format!("{BOTH}  helper:\n    provider: fake\n    role: ./role.md\n");
    let saves = site.apply(&three);
    assert!(saves.len() >= 2, "{saves:?}");
    assert_ne!(
        saves[0].agents["reviewer"], state.agents["reviewer"],
        "refreshed"
    );
    assert_eq!(keys(&saves[0].agents), ["reviewer"]);
    assert_eq!(keys(&saves[0].imported), ["writer"], "still waiting");
    let last = read_state(site.dir.path()).unwrap();
    assert_eq!(keys(&last.agents), ["reviewer", "writer", "helper"]);
    assert!(last.imported.is_empty());
}

/// A name with a terminal escape, as a hostile state could hold it, and how it's shown.
const ESCAPED: (&str, &str) = ("rev\u{1b}[2Jiewer\u{202e}", "rev[2Jiewer");
/// A name that looks like a token, and how it's shown.
const TOKEN: (&str, &str) = (
    "ghp_a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8",
    "an agent (it looks like it holds a secret, so it isn't shown)",
);
/// A token that is also an agent name (DECISIONS 160 (c)), and how it's shown.
const NAMED_TOKEN: (&str, &str) = (
    "sk-ant-api03-a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6",
    "an agent (it looks like it holds a secret, so it isn't shown)",
);

/// `state` with `from`'s record under `map` renamed `to`.
fn renamed(mut state: State, imported: bool, from: &str, to: &str) -> State {
    let map = match imported {
        true => &mut state.imported,
        false => &mut state.agents,
    };
    let record = map.shift_remove(from).unwrap();
    map.insert(to.into(), record);
    state
}

#[test]
fn shows_agent_names_from_the_state_without_hidden_characters_or_secrets() {
    let site = Site::new();
    site.apply(OWNED);
    let applied = read_state(site.dir.path()).unwrap();
    for (name, shown) in [ESCAPED, TOKEN] {
        // `state/imported` and `state/imported-twice`.
        let mut state = renamed(site.import_by_hand("reviewer"), true, "reviewer", name);
        escadre_core::write_state(site.dir.path(), &applied).unwrap();
        let found = imported_diagnostics(&state, &[], "the state on origin", false, "escadre.yaml");
        assert_eq!(
            found[0].message,
            format!("{shown} was imported, and waits for a commit that adds it to escadre.yaml")
        );
        state
            .agents
            .insert(name.into(), state.imported[name].clone());
        let found = imported_diagnostics(&state, &[], "the state on origin", false, "escadre.yaml");
        assert_eq!(
            found[0].message,
            format!("the state on origin lists {shown} both as applied and as imported")
        );
        // Destroy lines, planned and applied.
        let state = renamed(applied.clone(), false, "reviewer", name);
        let out = site.plan("agents: {}\n", &state, PlanMode::Online);
        let plan = escadre_core::render_plan(&out.plan, false, "escadre.yaml");
        assert!(
            plan.starts_with(&format!("\n  - {shown}  fake  destroy  ")),
            "{plan:?}"
        );
        let columns = escadre_core::plan_columns(&out.plan);
        let line = escadre_core::render_apply_line(&out.plan.changes[0], &columns, false);
        assert_eq!(line, format!("  ✓ {shown}  fake  destroyed"));
    }
}

#[test]
fn shows_an_imported_holders_name_in_a_handover_without_hidden_characters_or_secrets() {
    let site = Site::new();
    let before = format!("{CHANNELS}agents:\n{}", agent("support", "bots", "support"));
    site.apply(&before);
    let imported = site.import_by_hand("support");
    let after = format!("{CHANNELS}agents:\n{}", agent("oncall", "bots", "support"));
    for (name, shown) in [ESCAPED, TOKEN] {
        let state = renamed(imported.clone(), true, "support", name);
        let out = site.plan(&after, &state, PlanMode::Offline);
        let handover = out
            .channel_diagnostics
            .iter()
            .find(|d| d.code == "channel/handover")
            .unwrap();
        assert_eq!(
            handover.message,
            format!("the bot behind support (SLACK_BOT_TOKEN) is held by {shown} on bots")
        );
        assert_eq!(
            handover.fix.as_deref(),
            Some(
                format!(
                    "merge the change that adds {shown}, or remove it from the state with escadre state push"
                )
                .as_str()
            )
        );
    }
}

#[test]
fn shows_a_destroyed_agents_owner_and_provider_only_when_they_are_safe() {
    let site = Site::new();
    site.apply(OWNED);
    let out = site.plan(
        "agents: {}\n",
        &read_state(site.dir.path()).unwrap(),
        PlanMode::Online,
    );
    let line = |provider: &str, owner: &str| {
        let mut plan = out.plan.clone();
        plan.changes[0].provider = provider.into();
        plan.changes[0].owner = Some(owner.into());
        let columns = escadre_core::plan_columns(&plan);
        (
            escadre_core::render_plan(&plan, false, "escadre.yaml"),
            escadre_core::render_apply_line(&plan.changes[0], &columns, false),
        )
    };
    let shown = |provider: &str, owned: &str| {
        (
            format!("\n  - reviewer  {provider}  destroy{owned}\n\n  1 to destroy\n"),
            format!("  ✓ reviewer  {provider}  destroyed"),
        )
    };
    // Sanitized, as written when it follows the provider-name grammar.
    assert_eq!(
        line("fake", "@al\u{1b}[31mice"),
        shown("fake", "  owned by @al[31mice")
    );
    assert_eq!(
        line("@escadre/fake", "@alice"),
        shown("@escadre/fake", "  owned by @alice")
    );
    // An owner that looks like a secret once its hidden characters are gone reads as missing
    // (DECISIONS 133); any other provider is `another provider` (DECISIONS 153 (e)).
    for provider in ["fa\u{1b}[2Jke", "Fake Provider", "@other/fake"] {
        assert_eq!(
            line(provider, "ghp\u{200b}_a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8"),
            shown("another provider", ""),
            "{provider:?}"
        );
    }
}

/// U9, DECISIONS 154 (b): a holder read from the state, in a handover's message and fix. Its name
/// reaches the provider's `gateway_name` only when it's an agent name.
#[test]
fn names_a_holder_and_its_gateway_safely_and_asks_the_provider_only_for_agent_names() {
    let site = Site::new();
    let before = format!("{CHANNELS}agents:\n{}", agent("support", "bots", "support"));
    site.apply(&before);
    let applied = read_state(site.dir.path()).unwrap();
    let after = format!("{CHANNELS}agents:\n{}", agent("oncall", "bots", "support"));
    let named = resolver(vec![
        fake().arc(),
        bots("bots").with_gateway_name("the Bots gateway").arc(),
    ]);
    for (name, shown, stop) in [
        ("support", "support", "the Bots gateway".to_string()),
        (
            ESCAPED.0,
            ESCAPED.1,
            format!("the bots gateway for {}", ESCAPED.1),
        ),
        (
            TOKEN.0,
            TOKEN.1,
            format!("the bots gateway for {}", TOKEN.1),
        ),
        (
            NAMED_TOKEN.0,
            NAMED_TOKEN.1,
            format!("the bots gateway for {}", NAMED_TOKEN.1),
        ),
    ] {
        let state = renamed(applied.clone(), false, "support", name);
        let (out, _) = site.plan_through(&after, &state, PlanMode::Online, &named);
        let handover = out
            .channel_diagnostics
            .iter()
            .find(|d| d.code == "channel/handover")
            .unwrap();
        assert_eq!(
            handover.message,
            format!("the bot behind support (SLACK_BOT_TOKEN) is held by {shown} on bots")
        );
        assert_eq!(
            handover.fix.as_deref(),
            Some(format!("stop {stop}, then run escadre apply --handover").as_str())
        );
    }
}

/// U14: a destroyed holder's `channel/restart`, its path without a name it can't show.
#[test]
fn names_a_destroyed_agents_gateway_restart_safely() {
    let site = Site::new();
    let before = format!("{CHANNELS}agents:\n{}", agent("support", "bots", "support"));
    site.apply(&before);
    let applied = read_state(site.dir.path()).unwrap();
    for (name, shown, path) in [
        ("support", "support", vec!["agents", "support"]),
        (ESCAPED.0, ESCAPED.1, vec!["agents"]),
        (TOKEN.0, TOKEN.1, vec!["agents"]),
        (NAMED_TOKEN.0, NAMED_TOKEN.1, vec!["agents"]),
    ] {
        let state = renamed(applied.clone(), false, "support", name);
        let hinting = resolver(vec![
            fake().arc(),
            bots("bots").with_gateway_hint("restart the gateway").arc(),
        ]);
        let (out, _) = site.plan_through("agents: {}\n", &state, PlanMode::Online, &hinting);
        // DECISIONS 154 (b): only an agent name reaches the provider's `gateway_hint`.
        let hint = out.plan.changes[0].hint.as_deref();
        match shown {
            "support" => assert_eq!(hint, Some("restart the gateway")),
            _ => assert_eq!(hint, None, "{name:?}"),
        }
        let restart = out
            .channel_diagnostics
            .iter()
            .find(|d| d.code == "channel/restart")
            .unwrap();
        assert_eq!(
            restart.message,
            format!("{shown}'s gateway keeps answering on support until it restarts")
        );
        assert_eq!(
            restart.fix.as_deref(),
            Some(format!("restart the bots gateway for {shown} right after apply").as_str())
        );
        let path: Vec<escadre_provider::PathSegment> = path.into_iter().map(Into::into).collect();
        assert_eq!(restart.path, path, "{name:?}");
    }
}

/// U10: two records the state says hold one bot.
#[test]
fn names_two_holders_of_one_bot_safely() {
    let site = Site::new();
    let before = format!("{CHANNELS}agents:\n{}", agent("support", "bots", "support"));
    site.apply(&before);
    let mut state = renamed(
        read_state(site.dir.path()).unwrap(),
        false,
        "support",
        ESCAPED.0,
    );
    state
        .imported
        .insert(TOKEN.0.into(), state.agents[ESCAPED.0].clone());
    let out = site.plan(&before, &state, PlanMode::Offline);
    let twice: Vec<&str> = out
        .channel_diagnostics
        .iter()
        .filter(|d| d.code == "state/channel-held-twice")
        .map(|d| d.message.as_str())
        .collect();
    assert_eq!(
        twice,
        [format!(
            ".escadre/state.json says {} and {} both hold SLACK_BOT_TOKEN",
            ESCAPED.1, TOKEN.1
        )]
    );
}

/// U11: a switch the state says is still going, between providers the config doesn't name.
#[test]
fn names_the_providers_of_a_switch_in_progress_only_when_they_are_provider_names() {
    let site = Site::new();
    site.apply(OWNED);
    let mut state = read_state(site.dir.path()).unwrap();
    let record = state.agents.get_mut("reviewer").unwrap();
    record.provider = "fa\u{1b}[2Jke".into();
    record.retiring = Some(
        serde_json::from_value(serde_json::json!({ "provider": "ghp_a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8", "resources": {} }))
            .unwrap(),
    );
    let out = site.plan(&OWNED.replace("fake", "bots"), &state, PlanMode::Online);
    let d = out
        .diagnostics
        .iter()
        .find(|d| d.code == "state/switch-in-progress")
        .unwrap();
    assert_eq!(
        d.message,
        "reviewer is still switching from another provider to another provider"
    );
    assert_eq!(
        d.fix.as_deref(),
        Some(
            "set provider: another provider (or another provider) and apply to finish that switch first"
        )
    );
}
