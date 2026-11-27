//! Secret values (M4 spec §2): `.env`, where values come from, and the rules a value follows.

mod common;

use std::collections::BTreeMap;

use common::{config_path, fake, listener, resolver, test_host, write_config};
use escadre_core::{
    LoadedConfig, Resolution, Secrets, ValueMode, has_errors, known_values, load_config,
    parse_dotenv, resolve_config, resolve_values, values_of_names, written_names,
};
use escadre_provider::{Diagnostic, Location};
use tempfile::TempDir;

fn parsed(text: &[u8]) -> Result<Vec<(String, String)>, Vec<String>> {
    parse_dotenv(text, ".env")
        .map(|values| values.into_iter().collect())
        .map_err(|errors| {
            errors
                .iter()
                .map(|d| {
                    let at = d.location.as_ref().unwrap();
                    format!(
                        "{} | {} | {}:{}:{}",
                        d.code, d.message, at.file, at.line, at.col
                    )
                })
                .collect()
        })
}

fn pairs(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

#[test]
fn reads_names_and_values_the_way_env_files_write_them() {
    let text = b"\xEF\xBB\xBF# tokens\n\nSLACK_BOT_TOKEN=xoxb-1-example\r\n  export\tSLACK_APP_TOKEN = xapp-1-example  \nexport=keyword\nEMPTY=\nCOMMENTED= #x\nHASH=#x\nINLINE=abc #note\nSPACED=a b  \nSINGLE='a #b $X \\n'\nDOUBLE=\"q\\\"\\\\\\n\\t\\r\" # done\nRAW=${OTHER}\nlower_case=1\n";
    assert_eq!(
        parsed(text),
        Ok(pairs(&[
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
            ("SLACK_APP_TOKEN", "xapp-1-example"),
            ("export", "keyword"),
            ("EMPTY", ""),
            ("COMMENTED", ""),
            ("HASH", "#x"),
            ("INLINE", "abc"),
            ("SPACED", "a b"),
            ("SINGLE", "a #b $X \\n"),
            ("DOUBLE", "q\"\\\n\t\r"),
            ("RAW", "${OTHER}"),
            ("lower_case", "1"),
        ]))
    );
}

#[test]
fn locates_each_bad_line_without_quoting_it() {
    let text = b"SLACK BOT_TOKEN=xoxb-secret-1\n1X=xoxb-secret-2\n=xoxb-secret-3\nA='xoxb-secret-4\nB=\"xoxb-secret-5\nC=\"xoxb\\qsecret\"\nD='xoxb-secret-6' tail\nE=\"ok\"x\nF= 'xoxb-secret-7\"\nOK=1\nOK=2\nG=\x00xoxb\nH=\xff\n";
    let errors = parsed(text).unwrap_err();
    assert_eq!(
        errors,
        [
            "dotenv/syntax | .env line 1: expected NAME=value | .env:1:7",
            "dotenv/syntax | .env line 2: expected NAME=value | .env:2:1",
            "dotenv/syntax | .env line 3: expected NAME=value | .env:3:1",
            "dotenv/syntax | .env line 4: unclosed quote | .env:4:3",
            "dotenv/syntax | .env line 5: unclosed quote | .env:5:3",
            "dotenv/syntax | .env line 6: unknown escape | .env:6:8",
            "dotenv/syntax | .env line 7: unexpected text after the closing quote | .env:7:19",
            "dotenv/syntax | .env line 8: unexpected text after the closing quote | .env:8:7",
            "dotenv/syntax | .env line 9: unclosed quote | .env:9:4",
            "dotenv/duplicate | OK is set twice in .env | .env:11:1",
            "dotenv/encoding | .env line 12 holds a NUL byte | .env:12:1",
            "dotenv/encoding | .env line 13 isn't valid UTF-8 | .env:13:1",
        ]
    );
    assert!(
        errors
            .iter()
            .all(|e| !e.contains("secret") && !e.contains("xoxb"))
    );
    let fixes: Vec<Option<String>> = parse_dotenv(b"A=1\nA=2\nB=\xff\nC\n", ".env")
        .unwrap_err()
        .into_iter()
        .map(|d| d.fix)
        .collect();
    assert_eq!(
        fixes,
        [
            Some("keep one line".to_string()),
            Some("save .env as UTF-8 text".to_string()),
            None
        ]
    );
}

const CONFIG: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n  idle:\n    type: telegram\n    token: ${IDLE_BOT_TOKEN}\nagents:\n  support:\n    provider: fake\n    role: ./role.md\n    listens: [support]\n  oncall:\n    provider: fake\n    role: ./role.md\n    listens: [alerts]\n";

/// The config above, resolved, with `dotenv` as its `.env` (none when `None`).
fn project(dotenv: Option<&[u8]>) -> (TempDir, LoadedConfig, Resolution) {
    let dir = write_config(CONFIG, &[("role.md", "Answer.\n")]);
    if let Some(bytes) = dotenv {
        std::fs::write(dir.path().join(".env"), bytes).unwrap();
    }
    let config = load_config(&config_path(&dir), "escadre.yaml")
        .config
        .unwrap();
    let resolution = resolve_config(&config, &resolver([listener().arc()]), &test_host());
    assert_eq!(resolution.all_diagnostics(), vec![]);
    (dir, config, resolution)
}

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn at(line: usize, col: usize) -> Location {
    Location {
        file: "escadre.yaml".into(),
        line,
        col,
    }
}

const GOOD: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
    ("ALERTS_BOT_TOKEN", "123456:example-token"),
];

#[test]
fn takes_values_from_the_environment_first_then_env_next_to_the_config() {
    let (_dir, config, resolution) = project(Some(
        b"SLACK_BOT_TOKEN=xoxb-from-dotenv\nSLACK_APP_TOKEN=xapp-from-dotenv\nALERTS_BOT_TOKEN=\n",
    ));
    let secrets = Secrets::new(
        env(&[
            ("SLACK_BOT_TOKEN", "xoxb-from-environment"),
            ("SLACK_APP_TOKEN", ""),
            ("IDLE_BOT_TOKEN", "never-asked-for"),
        ]),
        &config,
    );
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Plan);
    assert_eq!(
        out.values,
        env(&[
            ("SLACK_BOT_TOKEN", "xoxb-from-environment"),
            ("SLACK_APP_TOKEN", "xapp-from-dotenv"),
        ])
    );
    assert_eq!(out.unset, ["ALERTS_BOT_TOKEN"]);
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::warning(
                "secret/unresolved",
                "ALERTS_BOT_TOKEN isn't set, so plan skips the checks that need its value"
            )
            .with_fix("export it or add it to .env for a full plan; apply needs it")
            .with_agent("oncall")
            .with_path(vec!["channels".into(), "alerts".into(), "token".into()])
            .with_location(at(8, 5))
        ]
    );
}

#[test]
fn needs_every_value_to_apply() {
    let (_dir, config, resolution) = project(None);
    let secrets = Secrets::new(env(&GOOD[..1]), &config);
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Apply);
    let found: Vec<(String, String, String, Option<String>, usize)> = out
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.code.clone(),
                d.message.clone(),
                d.fix.clone().unwrap_or_default(),
                d.agent.clone(),
                d.location.as_ref().unwrap().line,
            )
        })
        .collect();
    let missing = |name: &str, agent: &str, line| {
        (
            "secret/missing".to_string(),
            format!("{name} isn't set"),
            "export it, or add it to .env next to escadre.yaml".to_string(),
            Some(agent.to_string()),
            line,
        )
    };
    assert_eq!(
        found,
        [
            missing("SLACK_APP_TOKEN", "support", 5),
            missing("ALERTS_BOT_TOKEN", "oncall", 8),
        ]
    );
}

#[test]
fn reads_env_only_when_a_needed_value_isnt_set() {
    // Broken, but nothing needs it.
    let (_dir, config, resolution) = project(Some(b"BROKEN LINE\n"));
    let secrets = Secrets::new(env(GOOD), &config);
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Apply);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(out.values.len(), 3);
    // Needed: its errors once, and the values it would have held count as unset.
    let secrets = Secrets::new(env(&GOOD[..2]), &config);
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Plan);
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["dotenv/syntax", "secret/unresolved"]);
    assert_eq!(
        out.diagnostics[0].location,
        Some(Location {
            file: ".env".into(),
            line: 1,
            col: 8
        })
    );
}

#[test]
fn names_env_the_way_it_names_the_config() {
    let dir = write_config(CONFIG, &[("role.md", "Answer.\n")]);
    std::fs::write(dir.path().join(".env"), "1=x\n").unwrap();
    let config = load_config(&config_path(&dir), "../project/escadre.yaml")
        .config
        .unwrap();
    let resolution = resolve_config(&config, &resolver([listener().arc()]), &test_host());
    let out = resolve_values(
        &resolution,
        &config,
        &Secrets::new(env(&[]), &config),
        ValueMode::Plan,
    );
    // The .env error is reported once, then each missing variable
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(
        codes,
        [
            "dotenv/syntax",
            "secret/unresolved",
            "secret/unresolved",
            "secret/unresolved"
        ]
    );
    assert_eq!(
        out.diagnostics[0].location.as_ref().unwrap().file,
        "../project/.env"
    );
    assert_eq!(
        out.diagnostics[0].message,
        ".env line 1: expected NAME=value"
    );
}

#[test]
fn checks_each_value_without_showing_it() {
    let (_dir, config, resolution) = project(None);
    let secrets = Secrets::new(
        env(&[
            ("SLACK_BOT_TOKEN", "xoxb-1"),
            ("SLACK_APP_TOKEN", "xapp-1 has spaces"),
            ("ALERTS_BOT_TOKEN", "x#"),
        ]),
        &config,
    );
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Apply);
    let found: Vec<(String, String)> = out
        .diagnostics
        .iter()
        .map(|d| (d.code.clone(), d.message.clone()))
        .collect();
    let shown = |code: &str, message: &str| (code.to_string(), message.to_string());
    assert_eq!(
        found,
        [
            shown(
                "secret/too-short",
                "SLACK_BOT_TOKEN is shorter than 8 characters"
            ),
            shown(
                "secret/charset",
                "SLACK_APP_TOKEN has characters other than letters, digits and _ . : , @ / + = -"
            ),
            shown(
                "secret/too-short",
                "ALERTS_BOT_TOKEN is shorter than 8 characters"
            ),
            shown(
                "secret/charset",
                "ALERTS_BOT_TOKEN has characters other than letters, digits and _ . : , @ / + = -"
            ),
        ]
    );
    assert!(
        out.diagnostics
            .iter()
            .all(|d| d.fix.as_deref() == Some("use the token your service issued"))
    );
    assert!(out.values.is_empty());
    assert_eq!(
        out.unset,
        ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN", "ALERTS_BOT_TOKEN"]
    );
}

#[test]
fn warns_about_tokens_that_look_like_something_else() {
    let (_dir, config, resolution) = project(None);
    let secrets = Secrets::new(
        env(&[
            ("SLACK_BOT_TOKEN", "xapp-1-swapped"),
            ("SLACK_APP_TOKEN", "xoxb-1-swapped"),
            ("ALERTS_BOT_TOKEN", "123456-no-colon"),
        ]),
        &config,
    );
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Apply);
    let found: Vec<(String, String, String, usize)> = out
        .diagnostics
        .iter()
        .map(|d| {
            (
                d.message.clone(),
                d.fix.clone().unwrap(),
                d.agent.clone().unwrap(),
                d.location.as_ref().unwrap().line,
            )
        })
        .collect();
    let row = |m: &str, f: &str, a: &str, l| (m.to_string(), f.to_string(), a.to_string(), l);
    assert_eq!(
        found,
        [
            row(
                "SLACK_BOT_TOKEN doesn't look like a Slack bot token (xoxb-…)",
                "check that token and app_token aren't swapped",
                "support",
                4
            ),
            row(
                "SLACK_APP_TOKEN doesn't look like a Slack app-level token (xapp-…)",
                "check that token and app_token aren't swapped",
                "support",
                5
            ),
            row(
                "ALERTS_BOT_TOKEN doesn't look like a Telegram bot token (digits:letters)",
                "copy the token again from the bot's settings",
                "oncall",
                8
            ),
        ]
    );
    assert!(
        out.diagnostics
            .iter()
            .all(|d| d.code == "secret/format" && !d.is_error())
    );
    assert_eq!(out.values.len(), 3, "warnings keep the values");
}

#[test]
fn refuses_one_bot_behind_two_variables() {
    let (_dir, config, resolution) = project(None);
    let secrets = Secrets::new(
        env(&[
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
            ("SLACK_APP_TOKEN", "xapp-1-example"),
            ("ALERTS_BOT_TOKEN", "xoxb-1-example"),
        ]),
        &config,
    );
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Plan);
    // Should have format warning for ALERTS_BOT_TOKEN, then shared-token error
    assert_eq!(out.diagnostics.len(), 2);
    assert_eq!(out.diagnostics[0].code, "secret/format");
    assert!(
        out.diagnostics[0]
            .message
            .contains("ALERTS_BOT_TOKEN doesn't look like a Telegram bot token")
    );
    assert_eq!(
        out.diagnostics[1],
        Diagnostic::error(
            "channel/shared-token",
            "channels support and alerts use the same bot (SLACK_BOT_TOKEN and ALERTS_BOT_TOKEN have the same value)"
        )
        .with_fix("give each channel its own bot")
        .with_path(vec!["channels".into(), "alerts".into(), "token".into()])
        .with_location(at(8, 5))
    );
}

#[test]
fn refuses_one_value_for_a_channels_token_and_app_token() {
    let (_dir, config, resolution) = project(None);
    let secrets = Secrets::new(
        env(&[
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
            ("SLACK_APP_TOKEN", "xoxb-1-example"),
            ("ALERTS_BOT_TOKEN", "123456:example-token"),
        ]),
        &config,
    );
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Plan);
    let shared: Vec<&Diagnostic> = out
        .diagnostics
        .iter()
        .filter(|d| d.code == "channel/shared-token")
        .collect();
    assert_eq!(
        shared,
        [&Diagnostic::error(
            "channel/shared-token",
            "channels.support uses one token twice (SLACK_BOT_TOKEN and SLACK_APP_TOKEN have the same value)"
        )
        .with_fix("set token to the bot token (xoxb-…) and app_token to the app-level token (xapp-…)")
        .with_path(vec!["channels".into(), "support".into(), "app_token".into()])
        .with_location(at(5, 5))]
    );
    assert!(has_errors(&out.diagnostics));
}

#[test]
fn reports_shared_variables_by_name_or_value_once() {
    // When the same variable name is used, Task 9's shared_variables catches it and drops
    // the channel (and fails its listener), so the by-value check never sees it.
    let config_text = "channels:\n  support:\n    type: slack\n    token: ${SHARED_BOT}\n    app_token: ${SHARED_APP}\n  help:\n    type: slack\n    token: ${SHARED_BOT}\n    app_token: ${HELP_APP}\nagents:\n  support:\n    provider: fake\n    role: ./role.md\n    listens: [support]\n  help:\n    provider: fake\n    role: ./role.md\n    listens: [help]\n";
    let dir = write_config(config_text, &[("role.md", "Answer.\n")]);
    let config = load_config(&config_path(&dir), "escadre.yaml")
        .config
        .unwrap();
    let resolution = resolve_config(&config, &resolver([listener().arc()]), &test_host());
    // Task 9 already caught the shared variable name
    assert_eq!(resolution.channel_diagnostics.len(), 1);
    assert_eq!(
        resolution.channel_diagnostics[0].code,
        "channel/shared-token"
    );
    assert!(
        resolution.channel_diagnostics[0]
            .message
            .contains("both use ${SHARED_BOT}")
    );
    // Task 9 dropped the 'help' channel from resolution.channels
    assert_eq!(resolution.channels.len(), 1);
    assert_eq!(resolution.channels[0].name(), "support");

    // Now resolve values - the by-value check never sees 'help'
    let secrets = Secrets::new(
        env(&[
            ("SHARED_BOT", "xoxb-shared-example"),
            ("SHARED_APP", "xapp-shared-example"),
            ("HELP_APP", "xapp-help-example"),
        ]),
        &config,
    );
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Plan);
    // No channel/shared-token from the by-value check since 'help' was already dropped
    assert!(
        !out.diagnostics
            .iter()
            .any(|d| d.code == "channel/shared-token"),
        "by-value check never sees a channel that Task 9 already dropped"
    );
}

#[test]
fn refuses_a_value_that_also_appears_in_what_the_plan_prints() {
    let (_dir, config, resolution) = project(None);
    let secrets = Secrets::new(env(GOOD), &config);
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Apply);
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.collisions(["support", "Reply as xapp-1-example would."], &config),
        vec![
            Diagnostic::error(
                "secret/collides",
                "the value of SLACK_APP_TOKEN also appears in escadre.yaml or in what Escadre writes"
            )
            .with_fix("use the token your service issued")
            .with_agent("support")
            .with_path(vec!["channels".into(), "support".into(), "app_token".into()])
            .with_location(at(5, 5))
        ]
    );
    assert_eq!(out.collisions(["nothing in common"], &config), vec![]);
}

#[test]
fn never_shows_a_secret_in_debug_output() {
    let (_dir, config, resolution) = project(None);
    let secrets = Secrets::new(env(GOOD), &config);
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Apply);
    let debug = format!("{:?}", out);
    assert!(
        !debug.contains("xoxb-1-example"),
        "Values Debug must not show bot token"
    );
    assert!(
        !debug.contains("xapp-1-example"),
        "Values Debug must not show app token"
    );
    assert!(
        !debug.contains("123456:example-token"),
        "Values Debug must not show Telegram token"
    );
    // Debug should show variable names
    assert!(debug.contains("SLACK_BOT_TOKEN") || debug.contains("values"));
}

#[test]
fn reports_an_unreadable_env_file() {
    let (_dir, config, resolution) = project(None);
    // Create a directory named .env instead of a file
    std::fs::create_dir(config.dir.join(".env")).unwrap();
    let secrets = Secrets::new(env(&[]), &config);
    let out = resolve_values(&resolution, &config, &secrets, ValueMode::Apply);
    // Should get dotenv/unreadable error, not secret/missing
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes[0], "dotenv/unreadable");
    assert!(out.diagnostics[0].message.starts_with("can't read .env: "));
    assert_eq!(
        out.diagnostics[0].fix.as_deref(),
        Some("make .env a readable file, or remove it")
    );
    assert_eq!(out.diagnostics[0].location.as_ref().unwrap().file, ".env");
}

#[test]
fn also_resolves_the_variables_state_records() {
    let (_dir, config, resolution) = project(None);
    let secrets = Secrets::new(
        env(&[
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
            ("OLD_APP_TOKEN", "xapp-0-old-one"),
            ("SHORT_TOKEN", "x"),
        ]),
        &config,
    );
    let mut out = resolve_values(&resolution, &config, &secrets, ValueMode::Plan);
    let mut state = escadre_core::State::empty();
    let resource = |vars: &[&str]| escadre_core::ResourceState {
        label: "x".into(),
        vars: vars.iter().map(|v| v.to_string()).collect(),
        hash: "sha256-0".into(),
        ..Default::default()
    };
    let mut agent = escadre_core::AgentState::default();
    agent
        .resources
        .insert("a".into(), resource(&["OLD_APP_TOKEN", "SLACK_BOT_TOKEN"]));
    // A pending switch's record counts too.
    agent.retiring = Some(escadre_core::RetiringState {
        provider: "fake2".into(),
        target: None,
        resources: [("b".into(), resource(&["SHORT_TOKEN", "GONE_TOKEN"]))].into(),
    });
    state.agents.insert("support".into(), agent);
    let before = out.diagnostics.clone();
    let broken = out.add_recorded(&state, &secrets);
    assert_eq!(
        out.values,
        env(&[
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
            ("OLD_APP_TOKEN", "xapp-0-old-one")
        ])
    );
    assert_eq!(
        out.unset,
        [
            "SLACK_APP_TOKEN",
            "ALERTS_BOT_TOKEN",
            "SHORT_TOKEN",
            "GONE_TOKEN"
        ]
    );
    assert_eq!(out.diagnostics, before, "quietly");
    // Why a set value isn't used, for `drift` to say instead of "isn't set".
    assert_eq!(
        broken,
        [Diagnostic::error(
            "secret/too-short",
            "SHORT_TOKEN is shorter than 8 characters"
        )
        .with_fix("use the token your service issued")
        .with_agent("support")]
    );
}

#[test]
fn reports_a_broken_env_once_when_only_state_needs_it() {
    let recorded = |names: &[&str]| {
        let mut state = escadre_core::State::empty();
        let mut agent = escadre_core::AgentState::default();
        for name in names {
            let resource = escadre_core::ResourceState {
                label: "x".into(),
                vars: vec![name.to_string()],
                hash: "sha256-0".into(),
                ..Default::default()
            };
            agent.resources.insert(name.to_string(), resource);
        }
        state.agents.insert("support".into(), agent);
        state
    };
    let syntax = Diagnostic::error("dotenv/syntax", ".env line 1: expected NAME=value")
        .with_location(Location {
            file: ".env".into(),
            line: 1,
            col: 1,
        });
    // Every value the config needs is in the environment, so only state's names read `.env`.
    let (_dir, config, resolution) = project(Some(b"=xoxb-broken\n"));
    let secrets = Secrets::new(env(GOOD), &config);
    let mut out = resolve_values(&resolution, &config, &secrets, ValueMode::Plan);
    let before = out.diagnostics.clone();
    out.add_recorded(&recorded(&["OLD_APP_TOKEN", "OLDER_APP_TOKEN"]), &secrets);
    let mut expected = before;
    expected.push(syntax.clone());
    assert_eq!(out.diagnostics, expected);
    assert_eq!(
        &out.unset[out.unset.len() - 2..],
        ["OLD_APP_TOKEN", "OLDER_APP_TOKEN"]
    );
    // Already reported while resolving the config's values: not again.
    let secrets = Secrets::new(env(&GOOD[..1]), &config);
    let mut out = resolve_values(&resolution, &config, &secrets, ValueMode::Plan);
    assert_eq!(out.diagnostics.iter().filter(|d| **d == syntax).count(), 1);
    let before = out.diagnostics.clone();
    out.add_recorded(&recorded(&["OLD_APP_TOKEN"]), &secrets);
    assert_eq!(out.diagnostics, before);
}

#[test]
fn knows_every_value_the_config_or_state_names() {
    let dir = write_config(
        "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\ntools:\n  docs:\n    command: npx\n    args: [\"${UNSET_TOKEN}/x\"]\n    env:\n      DOCS_API_KEY: ${DOCS_TOKEN}\n      SHORT: ${SHORT_TOKEN}\nagents:\n  support:\n    provider: fake\n    role: ./role.md\n    listens: [support]\n    tools: [docs]\n",
        &[
            ("role.md", "Answer.\n"),
            // One line resolution rejects; the others still count, a name set twice with both values.
            (
                ".env",
                "SLACK_APP_TOKEN=xapp-1-from-env-file\nBROKEN\nSLACK_APP_TOKEN=xapp-2-set-twice\n",
            ),
        ],
    );
    let config = load_config(&config_path(&dir), "escadre.yaml")
        .config
        .unwrap();
    let mut state = escadre_core::State::empty();
    let mut agent = escadre_core::AgentState::default();
    agent.resources.insert(
        "x".into(),
        escadre_core::ResourceState {
            label: "x".into(),
            channel: Some("old".into()),
            bot: Some("OLD_BOT_TOKEN".into()),
            vars: vec!["OLD_APP_TOKEN".into()],
            hash: "sha256-0".into(),
            ..Default::default()
        },
    );
    state.agents.insert("old".into(), agent);
    state.released.push(escadre_core::Released {
        bot: "GONE_BOT_TOKEN".into(),
        channel: "gone".into(),
        agent: "gone".into(),
        provider: "fake".into(),
        target: None,
        host: None,
        files: vec![],
    });
    let secrets = Secrets::new(
        env(&[
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
            ("DOCS_TOKEN", "docs-token-0001"),
            ("SHORT_TOKEN", "x"),
            ("OLD_BOT_TOKEN", "xoxb-0-old-bot"),
            ("OLD_APP_TOKEN", "xapp-0-old-app"),
            ("GONE_BOT_TOKEN", "xoxb-9-gone-bot"),
            ("UNNAMED_TOKEN", "xoxb-8-nobody"),
        ]),
        &config,
    );
    let mut known = known_values(&config, Some(&state), &secrets);
    known.sort();
    let pairs = |list: &[(&str, &str)]| -> Vec<(String, String)> {
        list.iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect()
    };
    assert_eq!(
        known,
        pairs(&[
            ("DOCS_TOKEN", "docs-token-0001"),
            ("GONE_BOT_TOKEN", "xoxb-9-gone-bot"),
            ("OLD_APP_TOKEN", "xapp-0-old-app"),
            ("OLD_BOT_TOKEN", "xoxb-0-old-bot"),
            ("SLACK_APP_TOKEN", "xapp-1-from-env-file"),
            ("SLACK_APP_TOKEN", "xapp-2-set-twice"),
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
        ])
    );
    // Without state, only the config's names.
    let known: Vec<String> = known_values(&config, None, &secrets)
        .into_iter()
        .map(|(name, _)| name)
        .collect();
    assert!(
        !known
            .iter()
            .any(|n| n.starts_with("OLD_") || n.starts_with("GONE_"))
    );
}

#[test]
fn names_every_variable_escadre_could_have_written_on_a_host() {
    let dir = write_config(
        "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n  spare:\n    type: telegram\n    token: ${SPARE_BOT_TOKEN}\ntools:\n  docs:\n    command: npx\n    env:\n      DOCS_API_KEY: ${DOCS_TOKEN}\n  made:\n    command: npx\n    env:\n      MADE_KEY: ${MADE_TOKEN}\nagents:\n  a:\n    provider: fake\n    role: ./role.md\n    listens: [support]\n    tools: [docs]\n  b:\n    provider: maker\n    role: ./role.md\n    tools: [made]\n",
        &[
            ("role.md", "Answer.\n"),
            (".env", "SLACK_APP_TOKEN=xapp-1-from-env-file\nBROKEN\n"),
        ],
    );
    let config = load_config(&config_path(&dir), "escadre.yaml")
        .config
        .unwrap();
    let maker = fake().named("maker").with_materialized(&["MADE_TOKEN"]);
    let resolution = resolve_config(
        &config,
        &resolver([listener().arc(), maker.arc()]),
        &test_host(),
    );
    assert!(!has_errors(&resolution.all_diagnostics()));
    let mut state = escadre_core::State::empty();
    let mut agent = escadre_core::AgentState::default();
    agent.resources.insert(
        "x".into(),
        escadre_core::ResourceState {
            label: "x".into(),
            channel: Some("old".into()),
            bot: Some("OLD_BOT_TOKEN".into()),
            vars: vec!["OLD_APP_TOKEN".into()],
            hash: "sha256-0".into(),
            ..Default::default()
        },
    );
    state.agents.insert("old".into(), agent);
    state.released.push(escadre_core::Released {
        bot: "GONE_BOT_TOKEN".into(),
        channel: "gone".into(),
        agent: "gone".into(),
        provider: "fake".into(),
        target: None,
        host: None,
        files: vec![],
    });
    // Every channel's secrets, what a provider materializes, what state records; not DOCS_TOKEN,
    // which only a tool names and no provider writes as a value.
    let names = written_names(&config, &resolution, &state);
    assert_eq!(
        names,
        [
            "GONE_BOT_TOKEN",
            "MADE_TOKEN",
            "OLD_APP_TOKEN",
            "OLD_BOT_TOKEN",
            "SLACK_APP_TOKEN",
            "SLACK_BOT_TOKEN",
            "SPARE_BOT_TOKEN"
        ]
    );
    // Their values: the environment's, else each one a line of `.env` that parses gives, that
    // follows the rules.
    let secrets = Secrets::new(
        env(&[
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
            ("DOCS_TOKEN", "docs-token-0001"),
            ("MADE_TOKEN", "x"),
        ]),
        &config,
    );
    assert_eq!(
        values_of_names(&names, &secrets),
        pairs(&[
            ("SLACK_APP_TOKEN", "xapp-1-from-env-file"),
            ("SLACK_BOT_TOKEN", "xoxb-1-example"),
        ])
    );
}
