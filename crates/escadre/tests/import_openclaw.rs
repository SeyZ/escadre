//! `import` end to end for `openclaw` (M7 spec §0, §7.4, §7.6, §13): tokens in `openclaw.json`
//! become variables shown by name only, state hashes the placeholder render, `plan` and `drift`
//! pass with and without the values, and the imported channel holds its bot for M4's handovers.

mod common;

use common::sweep::{Canaries, Outcome, assert_no_canary};
use common::{Project, Tools, project_with};
use serde_json::json;

const BOT: &str = "xoxb-canary-4f1d9c-0000";
const APP: &str = "xapp-canary-77ab01-0000";
const CANARIES: &[(&str, &str)] = &[("SLACK_BOT_TOKEN", BOT), ("SLACK_APP_TOKEN", APP)];
/// The config `support` was applied from, elsewhere.
const ORIGINAL: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  support:\n    provider: openclaw\n    workspace: ~/agents/support\n    role: ./reviewer.md\n    listens: [support]\n";
/// `inspect`'s warning about the file the tokens are in, as in `plan`, at the new entry.
const PLAINTEXT: &str = "  ! support: ~/.openclaw/openclaw.json stores secrets in plaintext: SUPPORT_SLACK_BOT_TOKEN, SUPPORT_SLACK_APP_TOKEN  escadre.yaml:10:3\n    → keep it readable only by you (Escadre writes it with mode 600)\n";

/// Runs whose environment may hold a token never use `assert()`, which prints it on failure.
fn sweep() -> Canaries {
    Canaries {
        values: CANARIES,
        through_dotenv: false,
    }
}

/// `support` applied from another project, then forgotten: `openclaw.json` holds its entry, its
/// account with both tokens, and its binding.
fn written_elsewhere(tools: &Tools) -> Project {
    let p = project_with(ORIGINAL);
    let oc = p.home.path().join(".openclaw");
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(
        oc.join("openclaw.json"),
        "{\"agents\": {\"ownership\": \"explicit\"}}\n",
    )
    .unwrap();
    let mut apply = p.escadre_with(tools);
    apply
        .env("SLACK_BOT_TOKEN", BOT)
        .env("SLACK_APP_TOKEN", APP);
    let (code, _, stderr) = sweep().check(&mut apply, &["apply", "--yes"]);
    assert_eq!(code, Some(0), "{stderr}");
    std::fs::remove_dir_all(p.path(".escadre")).unwrap();
    p
}

/// Forgets `escadre.yaml` too: nothing in the project knows `support`.
fn forgotten(tools: &Tools) -> Project {
    let p = written_elsewhere(tools);
    std::fs::remove_file(p.path("escadre.yaml")).unwrap();
    p
}

/// `escadre <args>`, with the imported variables set when `values` is true, through the sweep.
fn run(p: &Project, tools: &Tools, values: bool, args: &[&str]) -> Outcome {
    let mut cmd = p.escadre_with(tools);
    if values {
        cmd.env("SUPPORT_SLACK_BOT_TOKEN", BOT)
            .env("SUPPORT_SLACK_APP_TOKEN", APP);
    }
    sweep().check(&mut cmd, args)
}

#[test]
fn imports_an_openclaw_agent_with_its_channel_and_never_shows_a_token() {
    let tools = Tools::new(&["openclaw"]);
    let p = forgotten(&tools);
    let vars = "\n  Variables to set before escadre apply:\n    SUPPORT_SLACK_BOT_TOKEN  ~/.openclaw/openclaw.json (channels.slack.accounts.support.botToken)\n    SUPPORT_SLACK_APP_TOKEN  ~/.openclaw/openclaw.json (channels.slack.accounts.support.appToken)\n";
    let preview = format!(
        "\n  + support  openclaw  agents.entries.support\n      + listens  support\n      + roles/support.md\n      + channels.support\n{vars}\n  1 to import\n"
    );
    let (code, stdout, stderr) = run(&p, &tools, false, &["import"]);
    assert_eq!(
        (code, stderr.as_str()),
        (Some(0), PLAINTEXT),
        "inspect's warnings, as in plan"
    );
    assert_eq!(
        stdout,
        format!("{preview}  Run escadre import --yes to bring it under management.\n")
    );
    let (_, json, _) = run(&p, &tools, false, &["import", "--json"]);
    let document: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        document["variables"],
        json!([
            { "name": "SUPPORT_SLACK_BOT_TOKEN", "from": "~/.openclaw/openclaw.json (channels.slack.accounts.support.botToken)" },
            { "name": "SUPPORT_SLACK_APP_TOKEN", "from": "~/.openclaw/openclaw.json (channels.slack.accounts.support.appToken)" },
        ]),
        "{json}"
    );
    let (code, stdout, stderr) = run(&p, &tools, false, &["import", "--yes"]);
    assert_eq!((code, stderr.as_str()), (Some(0), PLAINTEXT));
    assert_eq!(
        stdout,
        format!(
            "{preview}\n  ✓ support  openclaw  imported\n\n  Done. 1 imported. Set the variables above before you run escadre apply.\n"
        )
    );
    assert_eq!(
        p.read("escadre.yaml"),
        "version: 1\n\nchannels:\n  support:\n    type: slack\n    token: ${SUPPORT_SLACK_BOT_TOKEN}\n    app_token: ${SUPPORT_SLACK_APP_TOKEN}\n\nagents:\n  support:\n    provider: openclaw\n    workspace: ~/agents/support\n    role: ./roles/support.md\n    listens: [support]\n"
    );
    assert_eq!(p.read("roles/support.md"), "Review pull requests.\n");
    let state = p.read(".escadre/state.json");
    assert!(
        state.contains("\"bot\": \"SUPPORT_SLACK_BOT_TOKEN\""),
        "{state}"
    );
    for (what, text) in [
        ("state.json", &state),
        ("escadre.yaml", &p.read("escadre.yaml")),
        ("roles/support.md", &p.read("roles/support.md")),
    ] {
        assert_no_canary(CANARIES, what, text);
    }
    for values in [false, true] {
        let (code, stdout, _) = run(&p, &tools, values, &["plan"]);
        assert_eq!(
            (code, stdout.as_str()),
            (Some(0), "\n  No changes. Your agents match escadre.yaml.\n"),
            "values {values}"
        );
        // Without the values, M4's drift can't check the account, and says so.
        let expected = match values {
            true => "\n  No drift. Everything matches the last apply.\n",
            false => {
                "\n  ? support  ~/.openclaw/openclaw.json (channels.slack.accounts.support)  not checked, SUPPORT_SLACK_BOT_TOKEN, SUPPORT_SLACK_APP_TOKEN aren't set\n\n  No drift in what Escadre could check. 1 resource wasn't checked.\n"
            }
        };
        let (code, stdout, _) = run(&p, &tools, values, &["drift"]);
        assert_eq!(
            (code, stdout.as_str()),
            (Some(0), expected),
            "values {values}"
        );
    }
    let (code, stdout, _) = run(&p, &tools, false, &["import", "--json"]);
    assert_eq!(code, Some(0), "nothing left to import: {stdout}");
    tools.assert_only_version();
}

#[test]
fn hands_an_imported_bot_over_only_with_handover() {
    let tools = Tools::new(&["openclaw", "hermes"]);
    let p = forgotten(&tools);
    let hermes = p.home.path().join(".hermes");
    std::fs::create_dir_all(&hermes).unwrap();
    std::fs::write(hermes.join("config.yaml"), "model:\n  default: x\n").unwrap();
    let (code, _, stderr) = run(
        &p,
        &tools,
        false,
        &["import", "--yes", "--provider", "openclaw"],
    );
    assert_eq!(code, Some(0), "{stderr}");
    std::fs::write(
        p.path("escadre.yaml"),
        "version: 1\n\nchannels:\n  support:\n    type: slack\n    token: ${SUPPORT_SLACK_BOT_TOKEN}\n    app_token: ${SUPPORT_SLACK_APP_TOKEN}\n    users: [U024BE7LH]\n\nagents:\n  helpdesk:\n    provider: hermes\n    role: ./roles/support.md\n    listens: [support]\n",
    )
    .unwrap();
    let (code, _, stderr) = run(&p, &tools, true, &["apply", "--yes"]);
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with(
            "  ✕ the bot behind support (SUPPORT_SLACK_BOT_TOKEN) is held by support on openclaw  escadre.yaml:4:3\n    → stop the OpenClaw gateway, then run escadre apply --handover\n"
        ),
        "M4's channel/handover, recorded by import: {stderr}"
    );
    let (code, stdout, stderr) = run(&p, &tools, true, &["apply", "--yes", "--handover"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        stdout.contains("  ✓ helpdesk  hermes    created\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  ✓ support   openclaw  destroyed\n"),
        "{stdout}"
    );
    tools.assert_only_version();
}

/// R14, DECISIONS 83 (b): a bot another state record holds would have two holders, so the
/// preview blocks the channel, says who holds the bot, and offers no fix.
#[test]
fn blocks_a_bot_another_state_record_holds() {
    // Applied, or imported and waiting for its commit (M9 spec §7.7).
    for map in ["agents", "imported"] {
        blocks_a_bot_held_in(map);
    }
}

fn blocks_a_bot_held_in(map: &str) {
    let tools = Tools::new(&["openclaw"]);
    let p = forgotten(&tools);
    let mut state = json!({
        "version": 1,
        "agents": {
            "old-support": {
                "provider": "hermes",
                "rights": { "allow": [], "ask": [], "deny": [] },
                "listens": ["support"],
                "resources": {
                    "file:/elsewhere/.env#escadre:support": {
                        "label": "~/.hermes/.env (channels.support)",
                        "channel": "support",
                        "bot": "SUPPORT_SLACK_BOT_TOKEN",
                        "hash": "0000"
                    }
                }
            }
        }
    });
    if map == "imported" {
        let held = state["agents"].take();
        state["agents"] = json!({});
        state["imported"] = held;
    }
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    std::fs::write(p.path(".escadre/state.json"), state.to_string()).unwrap();
    let before = p.read(".escadre/state.json");
    let (code, stdout, stderr) = run(&p, &tools, false, &["import"]);
    assert_eq!(
        (code, stdout.as_str()),
        (
            Some(1),
            "\n  ✕ support  openclaw  agents.entries.support\n      channels.support is taken\n\n  1 can't be imported\n"
        ),
        "{map}"
    );
    assert_eq!(
        stderr,
        format!(
            "{PLAINTEXT}  ✕ SUPPORT_SLACK_BOT_TOKEN is recorded for old-support in .escadre/state.json\n"
        )
    );
    let (code, _, _) = run(&p, &tools, false, &["import", "--yes"]);
    assert_eq!(code, Some(1));
    assert_eq!(p.read(".escadre/state.json"), before, "nothing recorded");
    assert!(!p.path("escadre.yaml").exists());
    tools.assert_only_version();
}

/// §7.6 step 3 for an agent `escadre.yaml` already has: a value it materializes that isn't set
/// blocks with the resource that holds it, as §7.6 shows it. Set, the agent is adopted.
#[test]
fn says_which_resource_it_cant_compare_without_a_value() {
    let tools = Tools::new(&["openclaw"]);
    let p = written_elsewhere(&tools);
    let fix =
        "        → export it, or add it to .env next to escadre.yaml, then rerun escadre import\n";
    let (code, stdout, _) = run(&p, &tools, false, &["import", "support"]);
    assert_eq!(
        (code, stdout),
        (
            Some(1),
            format!(
                "\n  ✕ support  openclaw  agents.entries.support\n      SLACK_BOT_TOKEN isn't set, so import can't compare ~/.openclaw/openclaw.json (channels.slack.accounts.support)\n{fix}      SLACK_APP_TOKEN isn't set, so import can't compare ~/.openclaw/openclaw.json (channels.slack.accounts.support)\n{fix}\n  1 can't be imported\n"
            )
        )
    );
    let mut cmd = p.escadre_with(&tools);
    cmd.envs(CANARIES.iter().copied());
    let (code, stdout, stderr) = sweep().check(&mut cmd, &["import", "--yes"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        stdout.contains(
            "  ~ support  openclaw  agents.entries.support  (in escadre.yaml, not in state yet)\n"
        ) && stdout.contains("  ✓ support  openclaw  adopted\n"),
        "{stdout}"
    );
    assert_eq!(
        p.read("escadre.yaml"),
        ORIGINAL,
        "adopting leaves escadre.yaml alone"
    );
    assert_no_canary(CANARIES, "state.json", &p.read(".escadre/state.json"));
    tools.assert_only_version();
}

/// DECISIONS 83 (c): with `.env` unreadable, no variable name can be checked as free, so a
/// candidate whose tokens need names is blocked, and `.env`'s error is reported once.
#[test]
fn blocks_a_candidate_whose_secrets_it_cant_name_while_env_cant_be_read() {
    let tools = Tools::new(&["openclaw"]);
    let p = forgotten(&tools);
    std::fs::create_dir(p.path(".env")).unwrap();
    let (code, stdout, stderr) = run(&p, &tools, false, &["import"]);
    assert_eq!(
        (code, stdout.as_str()),
        (
            Some(1),
            "\n  ✕ support  openclaw  agents.entries.support\n      has a secret import can't name while .env can't be read\n\n  1 can't be imported\n"
        ),
        "{stderr}"
    );
    assert_eq!(
        stderr,
        "  ✕ can't read .env: Is a directory (os error 21)  .env:1:1\n    → make .env a readable file, or remove it\n",
        "reported once"
    );
    tools.assert_only_version();
}

/// §7.5 rule 4: an OpenClaw channel that's taken is renamed with its account and bindings, in
/// `openclaw.json`.
#[test]
fn says_to_rename_the_account_when_a_channel_is_taken() {
    let tools = Tools::new(&["openclaw"]);
    let p = forgotten(&tools);
    std::fs::write(
        p.path("escadre.yaml"),
        "channels:\n  support:\n    type: slack\n    token: ${OTHER_BOT_TOKEN}\n    app_token: ${OTHER_APP_TOKEN}\nagents: {}\n",
    )
    .unwrap();
    let (code, stdout, stderr) = run(&p, &tools, false, &["import"]);
    assert_eq!(code, Some(1), "{stdout}");
    assert!(
        stderr.contains("  ✕ channels.support in escadre.yaml differs from the one support uses, or another agent listens to it\n    → rename the account and its bindings in openclaw.json\n"),
        "{stderr}"
    );
    tools.assert_only_version();
}

/// A host `cat` that reads `openclaw.json` once, for the listing, then fails every later read
/// of it, copying the file's bot token line to stderr, as a broken host might.
const CAT_ONCE: &str = r#"#!/bin/sh
case "$*" in
  *openclaw.json*)
    count="$HOME/../cat-count"
    if [ -e "$count" ]; then
      /usr/bin/grep -m 1 botToken "$1" >&2
      exit 1
    fi
    : > "$count" ;;
esac
exec /bin/cat "$@"
"#;

/// DECISIONS 46, 73: a value a listing finds masks what's printed from the moment `list`
/// returns. For `support`, which you didn't name, that is the only way its token reaches the
/// masker, and the host error about `helper`, which you named, quotes the line that holds it.
#[test]
fn masks_a_value_the_listing_found_in_a_host_error_that_follows() {
    let ci = "targets:\n  ci:\n    hosts: [ci-1.internal]\n";
    let fleet = common::Fleet::new(&format!(
        "{ci}{}",
        ORIGINAL.replace(
            "    provider: openclaw\n",
            "    provider: openclaw\n    on: ci\n"
        ) + "  helper:\n    provider: openclaw\n    on: ci\n    workspace: ~/agents/helper\n    role: ./reviewer.md\n"
    ));
    let oc = fleet.home("ci-1.internal").join(".openclaw");
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(
        oc.join("openclaw.json"),
        "{\"agents\": {\"ownership\": \"explicit\"}}\n",
    )
    .unwrap();
    let mut apply = fleet.escadre();
    apply
        .env("SLACK_BOT_TOKEN", BOT)
        .env("SLACK_APP_TOKEN", APP);
    let (code, _, stderr) = sweep().check(&mut apply, &["apply", "--yes"]);
    assert_eq!(code, Some(0), "{stderr}");
    std::fs::remove_dir_all(fleet.project.path(".escadre")).unwrap();
    fleet.configure(ci);
    let bin = fleet.root.path().join("ci-1.internal/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let tools = Tools::new(&[]);
    tools.install(&bin, "openclaw");
    std::fs::write(bin.join("cat"), CAT_ONCE).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(bin.join("cat"), std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let (code, stdout, stderr) =
        sweep().check(&mut fleet.escadre(), &["import", "--on", "ci", "helper"]);
    assert_eq!(
        (code, stderr.as_str()),
        (Some(1), "  ✕ helper can't be imported\n"),
        "{stdout}"
    );
    assert_eq!(
        stdout,
        "\n  ✕ helper  openclaw  agents.entries.helper  on ci\n      command failed on ci-1.internal: \"botToken\": \"${SUPPORT_SLACK_BOT_TOKEN}\"\n\n  1 can't be imported\n"
    );
    tools.assert_only_version();
}

/// DECISIONS 95 (c): an entry id that is a valid name but looks like a secret takes the hidden
/// form: it becomes neither the agent's name, its label nor a fix, and never reaches escadre.yaml.
#[test]
fn never_shows_an_agent_id_that_looks_like_a_secret() {
    let tools = Tools::new(&["openclaw"]);
    let id = "sk-abcdefghijklmnopqrstu";
    let p = project_with("agents: {}\n");
    let oc = p.home.path().join(".openclaw");
    std::fs::create_dir_all(&oc).unwrap();
    let workspace = p.home.path().join("agents/x");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::write(
        oc.join("openclaw.json"),
        json!({ "agents": { "ownership": "explicit", "entries": { id: {
            "contextInjection": "always",
            "workspace": workspace.to_string_lossy(),
            "model": "anthropic/claude-opus-4-6"
        } } } })
        .to_string(),
    )
    .unwrap();
    let (_, stdout, stderr) = run(&p, &tools, false, &["import"]);
    assert!(
        stdout.contains("agents.entries has an id Escadre can't use as an agent name (it looks like it holds a secret, so it isn't shown)"),
        "{stdout}"
    );
    let (_, json, json_err) = run(&p, &tools, false, &["import", "--json"]);
    let (_, yes, yes_err) = run(&p, &tools, false, &["import", "--yes"]);
    let yaml = std::fs::read_to_string(p.path("escadre.yaml")).unwrap_or_default();
    for text in [&stdout, &stderr, &json, &json_err, &yes, &yes_err, &yaml] {
        assert!(!text.contains("abcdefghijklmnop"), "{text}");
    }
    tools.assert_only_version();
}
