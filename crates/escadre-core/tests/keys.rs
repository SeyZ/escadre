//! Account keys as secrets (M6 spec §2.1, §3.2, §3.6): read like materialized values, checked by
//! the same rules, and never needed by `plan`.

mod common;

use std::collections::BTreeMap;

use common::{CLOUD, cloud, config_path, fake, resolver, test_host, write_config};
use escadre_core::{
    AgentState, KeyUse, LoadedConfig, Plan, ResourceState, Secrets, State, ValueMode, Values,
    config_keys, key_variables, known_values, load_config, plan_texts, resolve_config,
    resolve_values, state_keys,
};
use escadre_provider::{Diagnostic, Location, PathSegment, Resource, Upload};
use indexmap::IndexMap;
use tempfile::TempDir;

const CONFIG: &str = "targets:\n  prod:\n    api_key: ${PROD_CLOUD_API_KEY}\nagents:\n  researcher:\n    provider: cloud\n    on: prod\n    role: ./role.md\n  writer:\n    provider: cloud\n    on: prod\n    role: ./role.md\n  helper:\n    provider: cloud\n    role: ./role.md\n";

fn at(line: usize, col: usize) -> Location {
    Location {
        file: "escadre.yaml".into(),
        line,
        col,
    }
}

fn path(segments: &[&str]) -> Vec<PathSegment> {
    segments.iter().map(|s| PathSegment::from(*s)).collect()
}

fn project(yaml: &str, dotenv: Option<&str>) -> (TempDir, LoadedConfig) {
    let mut files = vec![("role.md", "Research.\n")];
    if let Some(text) = dotenv {
        files.push((".env", text));
    }
    let dir = write_config(yaml, &files);
    let config = load_config(&config_path(&dir), "escadre.yaml")
        .config
        .unwrap();
    (dir, config)
}

/// The keys `CONFIG`'s agents need, read from `env` with `mode`.
fn keys(env: &[(&str, &str)], dotenv: Option<&str>, mode: ValueMode) -> Values {
    let (_dir, config) = project(CONFIG, dotenv);
    let providers = resolver([cloud().arc(), fake().arc()]).with_api(CLOUD);
    let resolution = resolve_config(&config, &providers, &test_host());
    assert_eq!(resolution.diagnostics, vec![]);
    let env: BTreeMap<String, String> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let secrets = Secrets::new(env, &config);
    let mut values = resolve_values(&resolution, &config, &secrets, mode);
    values.resolve_keys(
        &config_keys(&resolution, &providers),
        &secrets,
        mode,
        &config,
    );
    values
}

#[test]
fn names_each_key_where_escadre_yaml_gives_it() {
    let (_dir, config) = project(CONFIG, None);
    let providers = resolver([cloud().arc(), fake().arc()]).with_api(CLOUD);
    let resolution = resolve_config(&config, &providers, &test_host());
    assert_eq!(
        config_keys(&resolution, &providers),
        [
            KeyUse {
                var: "PROD_CLOUD_API_KEY".into(),
                path: path(&["targets", "prod", "api_key"]),
                agent: Some("researcher".into()),
            },
            KeyUse {
                var: "CLOUD_API_KEY".into(),
                path: path(&["agents", "helper", "provider"]),
                agent: Some("helper".into()),
            },
        ]
    );
}

#[test]
fn warns_once_per_key_that_plan_runs_without() {
    let values = keys(&[], None, ValueMode::Plan);
    let unresolved = |name: &str| {
        Diagnostic::warning(
            "secret/unresolved",
            format!("{name} isn't set, so plan skips the checks that need its value"),
        )
        .with_fix("export it or add it to .env for a full plan; apply needs it")
    };
    assert_eq!(
        values.diagnostics,
        [
            unresolved("PROD_CLOUD_API_KEY")
                .with_agent("researcher")
                .with_path(path(&["targets", "prod", "api_key"]))
                .with_location(at(3, 5)),
            unresolved("CLOUD_API_KEY")
                .with_agent("helper")
                .with_path(path(&["agents", "helper", "provider"]))
                .with_location(at(14, 5)),
        ]
    );
    assert_eq!(values.unset, ["PROD_CLOUD_API_KEY", "CLOUD_API_KEY"]);
    assert!(values.values.is_empty());
}

#[test]
fn refuses_to_apply_without_a_key() {
    let values = keys(
        &[("CLOUD_API_KEY", "sk-canary-5e1b7c")],
        None,
        ValueMode::Apply,
    );
    assert_eq!(
        values.diagnostics,
        [
            Diagnostic::error("secret/missing", "PROD_CLOUD_API_KEY isn't set")
                .with_fix("export it, or add it to .env next to escadre.yaml")
                .with_agent("researcher")
                .with_path(path(&["targets", "prod", "api_key"]))
                .with_location(at(3, 5))
        ]
    );
    assert_eq!(
        values.values,
        BTreeMap::from([("CLOUD_API_KEY".to_string(), "sk-canary-5e1b7c".to_string())])
    );
}

#[test]
fn checks_keys_like_every_other_secret() {
    let values = keys(
        &[
            ("PROD_CLOUD_API_KEY", "sk-1"),
            ("CLOUD_API_KEY", "sk canary 5e1b7c"),
        ],
        None,
        ValueMode::Plan,
    );
    let codes: Vec<(&str, &str)> = values
        .diagnostics
        .iter()
        .map(|d| (d.code.as_str(), d.message.as_str()))
        .collect();
    assert_eq!(
        codes,
        [
            (
                "secret/too-short",
                "PROD_CLOUD_API_KEY is shorter than 8 characters"
            ),
            (
                "secret/charset",
                "CLOUD_API_KEY has characters other than letters, digits and _ . : , @ / + = -"
            ),
        ]
    );
    assert!(
        values.values.is_empty(),
        "a key that breaks the rules isn't used"
    );
}

#[test]
fn reads_keys_from_dotenv_and_finds_them_where_they_shouldnt_be() {
    let values = keys(
        &[("CLOUD_API_KEY", "")],
        Some("PROD_CLOUD_API_KEY=sk-dotenv-0123\nCLOUD_API_KEY=sk-other-9876\n"),
        ValueMode::Apply,
    );
    assert_eq!(values.diagnostics, vec![]);
    assert_eq!(values.values["PROD_CLOUD_API_KEY"], "sk-dotenv-0123");
    assert_eq!(
        values.values["CLOUD_API_KEY"], "sk-other-9876",
        "empty counts as unset"
    );
    let (_dir, config) = project(CONFIG, None);
    assert_eq!(
        values.collisions(["a role that says sk-dotenv-0123"], &config),
        [Diagnostic::error(
            "secret/collides",
            "the value of PROD_CLOUD_API_KEY also appears in escadre.yaml or in what Escadre writes"
        )
        .with_fix("use the token your service issued")
        .with_agent("researcher")
        .with_path(path(&["targets", "prod", "api_key"]))
        .with_location(at(3, 5))]
    );
}

#[test]
fn finds_a_value_in_the_files_an_account_gets() {
    // DECISIONS 62: what Escadre uploads to an account counts as what it writes, its file names
    // included.
    let (_dir, config) = project(CONFIG, None);
    let uploading = fake().named("cloud").with_host_render(|a, _| {
        vec![Resource {
            id: format!("cloud://agents/{}", a.name),
            label: format!("agents/{}", a.name),
            content: a.role.clone(),
            channel: None,
            uploads: vec![
                Upload {
                    path: "notes/SKILL.md".into(),
                    content: "Call the API with sk-upload-0123.\n".into(),
                },
                Upload {
                    path: "sk-path-9876/SKILL.md".into(),
                    content: "Nothing here.\n".into(),
                },
            ],
        }]
    });
    let providers = resolver([uploading.arc(), fake().arc()]).with_api(CLOUD);
    let resolution = resolve_config(&config, &providers, &test_host());
    assert_eq!(resolution.diagnostics, vec![]);
    let env = BTreeMap::from([
        (
            "PROD_CLOUD_API_KEY".to_string(),
            "sk-upload-0123".to_string(),
        ),
        ("CLOUD_API_KEY".to_string(), "sk-path-9876".to_string()),
    ]);
    let secrets = Secrets::new(env, &config);
    let mut values = resolve_values(&resolution, &config, &secrets, ValueMode::Apply);
    values.resolve_keys(
        &config_keys(&resolution, &providers),
        &secrets,
        ValueMode::Apply,
        &config,
    );
    assert_eq!(values.diagnostics, vec![]);
    let texts = plan_texts(
        &config,
        &resolution.agents,
        &Plan::default(),
        &State::empty(),
    );
    let collides = |name: &str| {
        Diagnostic::error(
            "secret/collides",
            format!("the value of {name} also appears in escadre.yaml or in what Escadre writes"),
        )
        .with_fix("use the token your service issued")
    };
    assert_eq!(
        values.collisions(texts.iter().map(String::as_str), &config),
        [
            collides("CLOUD_API_KEY")
                .with_agent("helper")
                .with_path(path(&["agents", "helper", "provider"]))
                .with_location(at(14, 5)),
            collides("PROD_CLOUD_API_KEY")
                .with_agent("researcher")
                .with_path(path(&["targets", "prod", "api_key"]))
                .with_location(at(3, 5)),
        ]
    );
}

/// State whose `old` agent lives in the accounts `vars` (provider `cloud`).
fn state_with(vars: &[&str]) -> State {
    let mut state = State::empty();
    let mut resources = IndexMap::new();
    for var in vars {
        resources.insert(
            format!("api://{var}/cloud://agents/old"),
            ResourceState {
                label: "agents/old".into(),
                account: Some(var.to_string()),
                hash: "sha256-x".into(),
                ..ResourceState::default()
            },
        );
    }
    state.agents.insert(
        "old".into(),
        AgentState {
            provider: "cloud".into(),
            resources,
            ..AgentState::default()
        },
    );
    state
}

#[test]
fn locates_the_keys_only_state_records() {
    let (_dir, config) = project(CONFIG, None);
    let providers = resolver([cloud().arc(), fake().arc()]).with_api(CLOUD);
    let state = state_with(&["GONE_CLOUD_API_KEY", "PROD_CLOUD_API_KEY", "CLOUD_API_KEY"]);
    let uses = state_keys(&state, &config, &providers);
    assert_eq!(
        uses,
        [
            KeyUse {
                var: "GONE_CLOUD_API_KEY".into(),
                path: vec![],
                agent: Some("old".into()),
            },
            KeyUse {
                var: "PROD_CLOUD_API_KEY".into(),
                path: path(&["targets", "prod", "api_key"]),
                agent: Some("old".into()),
            },
            KeyUse {
                var: "CLOUD_API_KEY".into(),
                path: path(&["agents", "helper", "provider"]),
                agent: Some("old".into()),
            },
        ]
    );
    let secrets = Secrets::new(BTreeMap::new(), &config);
    let mut values = Values::default();
    values.resolve_keys(&uses[..1], &secrets, ValueMode::Apply, &config);
    assert_eq!(
        values.diagnostics,
        [
            Diagnostic::error("secret/missing", "GONE_CLOUD_API_KEY isn't set")
                .with_fix("export it, or add it to .env next to escadre.yaml")
                .with_agent("old")
        ]
    );
    // A target naming a default account's variable is where escadre.yaml gives that key.
    let yaml = CONFIG.replace(
        "agents:\n",
        "  shared:\n    api_key: ${CLOUD_API_KEY}\nagents:\n",
    );
    let (_dir, config) = project(&yaml, None);
    assert_eq!(
        state_keys(&state_with(&["CLOUD_API_KEY"]), &config, &providers),
        [KeyUse {
            var: "CLOUD_API_KEY".into(),
            path: path(&["targets", "shared", "api_key"]),
            agent: Some("old".into()),
        }]
    );
}

#[test]
fn reports_a_key_the_config_and_state_both_name_once() {
    // The most common `apply` without a key: an agent staying in its account.
    let (_dir, config) = project(CONFIG, None);
    let providers = resolver([cloud().arc(), fake().arc()]).with_api(CLOUD);
    let resolution = resolve_config(&config, &providers, &test_host());
    let mut uses = config_keys(&resolution, &providers);
    uses.extend(state_keys(
        &state_with(&["PROD_CLOUD_API_KEY"]),
        &config,
        &providers,
    ));
    let secrets = Secrets::new(BTreeMap::new(), &config);
    let mut values = Values::default();
    values.resolve_keys(&uses, &secrets, ValueMode::Apply, &config);
    let missing = |name: &str| {
        Diagnostic::error("secret/missing", format!("{name} isn't set"))
            .with_fix("export it, or add it to .env next to escadre.yaml")
    };
    assert_eq!(
        values.diagnostics,
        [
            missing("PROD_CLOUD_API_KEY")
                .with_agent("researcher")
                .with_path(path(&["targets", "prod", "api_key"]))
                .with_location(at(3, 5)),
            missing("CLOUD_API_KEY")
                .with_agent("helper")
                .with_path(path(&["agents", "helper", "provider"]))
                .with_location(at(14, 5)),
        ]
    );
}

#[test]
fn checks_the_keys_drift_reads_for_collisions() {
    let (_dir, config) = project(CONFIG, None);
    let mut state = state_with(&["OLD_CLOUD_API_KEY"]);
    let old = state.agents.get_mut("old").unwrap();
    old.resources[0].label = "agents/sk-old-key-0123".into();
    // A recorded value in a label: M4's `drift` never checked those, and still doesn't.
    old.resources.insert(
        "cloud://bot".into(),
        ResourceState {
            label: "bot xoxb-recorded-0001".into(),
            vars: vec!["SLACK_BOT_TOKEN".into()],
            hash: "sha256-x".into(),
            ..ResourceState::default()
        },
    );
    let env = BTreeMap::from([
        (
            "OLD_CLOUD_API_KEY".to_string(),
            "sk-old-key-0123".to_string(),
        ),
        (
            "SLACK_BOT_TOKEN".to_string(),
            "xoxb-recorded-0001".to_string(),
        ),
    ]);
    let secrets = Secrets::new(env, &config);
    let mut values = Values::default();
    assert_eq!(values.add_recorded(&state, &secrets), vec![]);
    assert_eq!(values.values.len(), 2);
    assert_eq!(
        values.key_collisions(&state, &config),
        [Diagnostic::error(
            "secret/collides",
            "the value of OLD_CLOUD_API_KEY also appears in escadre.yaml or in what Escadre writes"
        )
        .with_fix("use the token your service issued")
        .with_agent("old")]
    );
}

#[test]
fn reads_the_keys_state_records_quietly() {
    let (_dir, config) = project(CONFIG, None);
    let env = BTreeMap::from([
        ("PROD_CLOUD_API_KEY".to_string(), "sk-prod-0123".to_string()),
        ("CLOUD_API_KEY".to_string(), "short".to_string()),
    ]);
    let secrets = Secrets::new(env, &config);
    let mut values = Values::default();
    let broken = values.add_recorded(
        &state_with(&["PROD_CLOUD_API_KEY", "CLOUD_API_KEY", "GONE_CLOUD_API_KEY"]),
        &secrets,
    );
    assert_eq!(values.diagnostics, vec![]);
    assert_eq!(
        values.values,
        BTreeMap::from([("PROD_CLOUD_API_KEY".to_string(), "sk-prod-0123".to_string())])
    );
    assert_eq!(values.unset, ["CLOUD_API_KEY", "GONE_CLOUD_API_KEY"]);
    // A key that breaks a rule stops `drift`, as a recorded value does (M4 spec §6.7).
    assert_eq!(
        broken,
        [Diagnostic::error(
            "secret/too-short",
            "CLOUD_API_KEY is shorter than 8 characters"
        )
        .with_fix("use the token your service issued")
        .with_agent("old")]
    );
}

#[test]
fn lists_every_variable_that_may_hold_a_key() {
    let yaml = CONFIG.replace(
        "agents:\n",
        "  twin:\n    api_key: ${PROD_CLOUD_API_KEY}\n  broken:\n    api_key: \"${bad key}\"\n  ci:\n    hosts: [ci-1.internal]\nagents:\n",
    );
    let (_dir, config) = project(&yaml, None);
    let providers = resolver([cloud().arc(), fake().arc()]).with_api(CLOUD);
    let state = state_with(&["GONE_CLOUD_API_KEY", "PROD_CLOUD_API_KEY"]);
    assert_eq!(
        key_variables(&config, &state, &providers),
        ["PROD_CLOUD_API_KEY", "CLOUD_API_KEY", "GONE_CLOUD_API_KEY"]
    );
    assert_eq!(
        key_variables(&config, &State::empty(), &resolver([fake().arc()])),
        ["PROD_CLOUD_API_KEY"],
        "a target's key is hidden whatever uses it"
    );
}

#[test]
fn masks_what_plugins_print_with_every_key_the_config_or_state_names() {
    // DECISIONS 60: before any key is resolved, and in `validate`, which resolves none.
    let yaml = CONFIG.replace(
        "agents:\n",
        "  broken:\n    api_key: \"${bad key}\"\nagents:\n",
    );
    let (_dir, config) = project(
        &yaml,
        Some("GONE_CLOUD_API_KEY=sk-gone-0123\nCLOUD_API_KEY=sk-cloud-0123\n"),
    );
    let env = BTreeMap::from([
        ("PROD_CLOUD_API_KEY".to_string(), "sk-prod-0123".to_string()),
        ("UNNAMED_API_KEY".to_string(), "sk-nobody-0123".to_string()),
    ]);
    let secrets = Secrets::new(env, &config);
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    assert_eq!(
        known_values(
            &config,
            Some(&state_with(&["GONE_CLOUD_API_KEY"])),
            &secrets
        ),
        pairs(&[
            ("GONE_CLOUD_API_KEY", "sk-gone-0123"),
            ("PROD_CLOUD_API_KEY", "sk-prod-0123"),
        ]),
        "a default key variable is the CLI's to add: the core can't tell an API provider here"
    );
    assert_eq!(
        known_values(&config, None, &secrets),
        pairs(&[("PROD_CLOUD_API_KEY", "sk-prod-0123")])
    );
}
