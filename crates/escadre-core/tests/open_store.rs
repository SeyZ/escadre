//! `open_store` with the git backend (M9 spec §5, §7.4) and the messages earlier milestones
//! phrase with `.escadre/state.json`, as the git backend names the state (§4.3).

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::git::{GitFixture, fake_git};
use escadre_core::{LoadedConfig, ShowLine, StoreSetup, load_config, open_store, shared_wording};
use escadre_provider::Diagnostic;

/// `yaml` as the fixture's `escadre.yaml`, committed, and loaded.
fn commit_config(fixture: &GitFixture, yaml: &str) -> LoadedConfig {
    std::fs::write(fixture.work.join("escadre.yaml"), yaml).unwrap();
    fixture.commit(&fixture.work, "Keep the state in git");
    let path = fixture.work.join("escadre.yaml");
    load_config(&path, "escadre.yaml").config.unwrap()
}

#[test]
fn opens_a_git_store_on_the_configs_remote_and_prefix() {
    let fixture = GitFixture::new();
    let config = commit_config(
        &fixture,
        "state:\n  backend: git\n  prefix: refs/escadre/eu\nagents: {}\n",
    );
    let env = fixture.env();
    let setup = StoreSetup {
        env: &env,
        hidden: Vec::new(),
        init: false,
        take_over: false,
        mask: None,
    };
    let mut store = open_store(&config, setup);
    assert_eq!(store.location(), "the state on origin");
    let snapshot = store.read().unwrap();
    assert_eq!(
        snapshot.diagnostics,
        vec![
            Diagnostic::warning(
                "state/none",
                "origin has no state at refs/escadre/eu/state yet, so this starts from nothing"
            )
            .with_fix("if this repository has applied before, find the state before you apply")
            .with_path(vec!["state".into()])
        ]
    );
    assert!(!fixture.work.join(".escadre").exists());
    // Without `state`, the local store, whatever the setup holds.
    let config = commit_config(&fixture, "agents: {}\n");
    let setup = StoreSetup {
        env: &env,
        hidden: vec!["SLACK_BOT_TOKEN".into()],
        init: true,
        take_over: false,
        mask: None,
    };
    assert_eq!(open_store(&config, setup).location(), ".escadre/state.json");
}

#[test]
fn hands_git_only_the_allowlisted_environment() {
    let fixture = GitFixture::new();
    let config = commit_config(&fixture, "state:\n  backend: git\nagents: {}\n");
    let log = fixture.dir.path().join("git.env");
    let mut env: BTreeMap<String, String> = fixture.env();
    // The allowlist carries no variable of the test's own, so the script names its log and the
    // real git's directory itself.
    let fake = fake_git(&format!(
        "#!/bin/sh\n/usr/bin/env >> '{}'\nPATH='{}' exec git \"$@\"\n",
        log.display(),
        env["PATH"]
    ));
    env.insert("PATH".into(), fake.path().display().to_string());
    env.insert("SLACK_BOT_TOKEN".into(), "xoxb-canary-0001".into());
    env.insert("OLD_BOT_TOKEN".into(), "xoxb-old-canary-0001".into());
    env.insert("KEPT".into(), "kept-value".into());
    env.insert("LANG".into(), "C.UTF-8".into());
    env.insert("LC_ALL".into(), "C".into());
    env.insert("SSH_AUTH_SOCK".into(), "/tmp/agent.sock".into());
    let setup = StoreSetup {
        env: &env,
        hidden: vec!["SLACK_BOT_TOKEN".into()],
        init: false,
        take_over: false,
        mask: None,
    };
    open_store(&config, setup).read().unwrap();
    let logged = std::fs::read_to_string(&log).unwrap();
    for kept in [
        "LANG=C.UTF-8\n",
        "LC_ALL=C\n",
        "SSH_AUTH_SOCK=/tmp/agent.sock\n",
        "GIT_TERMINAL_PROMPT=0\n",
        "GIT_ALLOW_PROTOCOL=file:git:http:https:ssh\n",
        "GIT_PROTOCOL_FROM_USER=0\n",
    ] {
        assert!(logged.contains(kept), "{kept}: {logged}");
    }
    for gone in [
        "KEPT",
        "kept-value",
        "SLACK_BOT_TOKEN",
        "xoxb-canary-0001",
        "OLD_BOT_TOKEN",
        "xoxb-old-canary-0001",
    ] {
        assert!(!logged.contains(gone), "{gone}: {logged}");
    }
}

/// A store over a `git` that fails `ls-remote` printing `stderr`, its lines shown through `mask`.
fn failing_read(stderr: &str, mask: ShowLine) -> Diagnostic {
    let fixture = GitFixture::new();
    let config = commit_config(&fixture, "state:\n  backend: git\nagents: {}\n");
    let mut env = fixture.env();
    let printed = fixture.dir.path().join("stderr");
    std::fs::write(&printed, stderr).unwrap();
    let fake = fake_git(&format!(
        "#!/bin/sh\ncase \" $* \" in *\" ls-remote \"*) /bin/cat '{}' >&2; exit 128;; esac\nPATH='{}' exec git \"$@\"\n",
        printed.display(),
        env["PATH"]
    ));
    env.insert("PATH".into(), fake.path().display().to_string());
    let setup = StoreSetup {
        env: &env,
        hidden: Vec::new(),
        init: false,
        take_over: false,
        mask: Some(mask),
    };
    match open_store(&config, setup).read() {
        Err(error) => error.into_diagnostic("unexpected"),
        Ok(_) => panic!("the read went through"),
    }
}

/// Masks `xoxb-canary-0123456789` as the CLI's masker would.
fn canary_mask() -> ShowLine {
    Arc::new(|line: &str| line.replace("xoxb-canary-0123456789", "${SLACK_BOT_TOKEN}"))
}

#[test]
fn masks_a_git_line_before_cutting_it_and_after_removing_hidden_characters() {
    // The value straddles character 200: cut first, its head would be left for no masker to know.
    let pad = "a".repeat(190);
    let d = failing_read(
        &format!("fatal: {pad} xoxb-canary-0123456789 tail\n"),
        canary_mask(),
    );
    assert_eq!(
        d.message,
        format!(
            "can't read the state from origin: {}",
            format!("{pad} ${{SLACK_BOT_TOKEN}} tail")
                .chars()
                .take(200)
                .collect::<String>()
        )
    );
    // Split by a zero-width space and a BEL, it's still the value.
    let d = failing_read(
        "fatal: token xoxb-canary-\u{200b}0123\u{7}456789 refused\n",
        canary_mask(),
    );
    assert_eq!(
        d.message,
        "can't read the state from origin: token ${SLACK_BOT_TOKEN} refused"
    );
}

#[test]
fn never_shows_a_git_line_that_looks_like_it_holds_a_secret() {
    // Not a value Escadre knows: the line is judged whole, hidden characters gone, before the cut.
    for stderr in [
        "fatal: bad token ghp_0123456789abcdefghijABCDEFGHIJ0123\n".to_string(),
        "fatal: bad token gh\u{200b}p_0123456789abcdefghijABCDEFGHIJ0123\n".to_string(),
        format!(
            "fatal: {} ghp_0123456789abcdefghijABCDEFGHIJ0123\n",
            "a".repeat(196)
        ),
    ] {
        let d = failing_read(&stderr, canary_mask());
        assert_eq!(
            d.message,
            "can't read the state from origin: what git printed (it looks like it holds a secret, so it isn't shown)",
            "{stderr:?}"
        );
    }
}

#[test]
fn names_the_shared_state_in_messages_that_named_the_local_file() {
    let held = Diagnostic::error(
        "state/channel-held-twice",
        ".escadre/state.json says support and oncall both hold SLACK_BOT_TOKEN",
    )
    .with_fix("remove the stale agent from .escadre/state.json, then plan again");
    assert_eq!(
        shared_wording(held, "origin"),
        Diagnostic::error(
            "state/channel-held-twice",
            "the state on origin says support and oncall both hold SLACK_BOT_TOKEN",
        )
        .with_fix("remove the stale agent from the state with escadre state push, then plan again")
    );
    let unavailable = |fix: &str| {
        Diagnostic::error(
            "provider/unavailable",
            "provider \"x\" isn't available for old",
        )
        .with_fix(fix)
        .with_agent("old")
    };
    assert_eq!(
        shared_wording(
            unavailable("install escadre-provider-x, or remove old from .escadre/state.json"),
            "https://git.example.com/acme/agents.git"
        ),
        unavailable(
            "install escadre-provider-x, or remove old from the state with escadre state push"
        )
    );
    assert_eq!(
        shared_wording(
            unavailable(
                "install escadre-provider-x, or remove the retiring entry of old from .escadre/state.json"
            ),
            "origin"
        ),
        unavailable(
            "install escadre-provider-x, or remove the retiring entry of old from the state with escadre state push"
        )
    );
    let gone = |fix: &str| {
        Diagnostic::error("ssh/unreachable", "can't reach old-1.internal").with_fix(fix)
    };
    assert_eq!(
        shared_wording(
            gone(
                "if old-1.internal is gone for good, remove its resources from .escadre/state.json"
            ),
            "origin"
        ),
        gone(
            "if old-1.internal is gone for good, remove its resources from the state with escadre state push"
        )
    );
    // The local file named on purpose stays: what the git backend says about it.
    let ignored = Diagnostic::warning(
        "state/local-file-ignored",
        "Escadre keeps the state in origin and ignores .escadre/state.json",
    )
    .with_fix(
        "delete .escadre/state.json, or bring it in with escadre state push .escadre/state.json",
    );
    assert_eq!(shared_wording(ignored.clone(), "origin"), ignored);
    // Any other code comes back as it went in, even with the phrases.
    let other = Diagnostic::error(
        "import/exists",
        ".escadre/state.json says reviewer is there, remove it from .escadre/state.json",
    )
    .with_fix("remove reviewer from .escadre/state.json");
    assert_eq!(shared_wording(other.clone(), "origin"), other);
}
