//! `import` end to end for `hermes` (M7 spec §0, §7.4, §7.5, §13): a profile Escadre wrote
//! imports with its channel and tool values as variables, by name only, `plan` and `drift` pass
//! with and without the values, and a profile in `escadre.yaml` is matched by its name.

mod common;

use common::sweep::{Canaries, Outcome, assert_no_canary};
use common::{Project, Tools, project_with};

const BOT: &str = "xoxb-canary-4f1d9c-1111";
const APP: &str = "xapp-canary-77ab01-1111";
const GH: &str = "ghp-canary-0123456789";
const CANARIES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", BOT),
    ("SLACK_APP_TOKEN", APP),
    ("GH_TOKEN", GH),
];

/// The config `support` was applied from, elsewhere. No workspace: the profile is matched by
/// its name.
const CONFIG: &str = "tools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GH_TOKEN}\nchannels:\n  help:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n    users: [U024BE7LH]\nagents:\n  support:\n    provider: hermes\n    role: ./reviewer.md\n    tools: [github]\n    listens: [help]\n";

/// Runs whose environment may hold a value never use `assert()`, which prints it on failure.
fn sweep() -> Canaries {
    Canaries {
        values: CANARIES,
        through_dotenv: false,
    }
}

/// `support` applied from this project, whose state is then lost.
fn written_elsewhere(tools: &Tools) -> Project {
    let p = project_with(CONFIG);
    let hermes = p.home.path().join(".hermes");
    std::fs::create_dir_all(&hermes).unwrap();
    std::fs::write(hermes.join("config.yaml"), "model:\n  default: x\n").unwrap();
    let mut apply = p.escadre_with(tools);
    apply
        .env("SLACK_BOT_TOKEN", BOT)
        .env("SLACK_APP_TOKEN", APP)
        .env("GH_TOKEN", GH);
    let (code, _, stderr) = sweep().check(&mut apply, &["apply", "--yes"]);
    assert_eq!(code, Some(0), "{stderr}");
    std::fs::remove_dir_all(p.path(".escadre")).unwrap();
    p
}

/// `escadre <args>`, with the imported variables set when `values` is true, through the sweep.
fn run(p: &Project, tools: &Tools, values: bool, args: &[&str]) -> Outcome {
    let mut cmd = p.escadre_with(tools);
    if values {
        cmd.env("HELP_SLACK_BOT_TOKEN", BOT)
            .env("HELP_SLACK_APP_TOKEN", APP)
            .env("GITHUB_PERSONAL_ACCESS_TOKEN", GH);
    }
    sweep().check(&mut cmd, args)
}

const VARIABLES: &str = "\n  Variables to set before escadre apply:\n    GITHUB_PERSONAL_ACCESS_TOKEN  ~/.hermes/profiles/support/config.yaml (mcp_servers.github.env.GITHUB_PERSONAL_ACCESS_TOKEN)\n    HELP_SLACK_BOT_TOKEN          ~/.hermes/profiles/support/.env (channels.help: SLACK_BOT_TOKEN)\n    HELP_SLACK_APP_TOKEN          ~/.hermes/profiles/support/.env (channels.help: SLACK_APP_TOKEN)\n";

#[test]
fn imports_a_hermes_profile_with_its_values_as_variables() {
    let tools = Tools::new(&["hermes"]);
    let p = written_elsewhere(&tools);
    std::fs::remove_file(p.path("escadre.yaml")).unwrap();
    let preview = format!(
        "\n  + support  hermes  profile support\n      + listens  help\n      + roles/support.md\n      + tools.github\n      + channels.help\n{VARIABLES}\n  1 to import\n"
    );
    let (code, stdout, stderr) = run(&p, &tools, false, &["import"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        format!("{preview}  Run escadre import --yes to bring it under management.\n")
    );
    let (_, json, _) = run(&p, &tools, false, &["import", "--json"]);
    let document: serde_json::Value = serde_json::from_str(&json).unwrap();
    let names: Vec<&str> = document["variables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "GITHUB_PERSONAL_ACCESS_TOKEN",
            "HELP_SLACK_BOT_TOKEN",
            "HELP_SLACK_APP_TOKEN"
        ]
    );
    let (code, stdout, stderr) = run(&p, &tools, false, &["import", "--yes"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        format!(
            "{preview}\n  ✓ support  hermes  imported\n\n  Done. 1 imported. Set the variables above before you run escadre apply.\n"
        )
    );
    assert_eq!(
        p.read("escadre.yaml"),
        "version: 1\n\ntools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_PERSONAL_ACCESS_TOKEN}\n\nchannels:\n  help:\n    type: slack\n    token: ${HELP_SLACK_BOT_TOKEN}\n    app_token: ${HELP_SLACK_APP_TOKEN}\n    users: [U024BE7LH]\n\nagents:\n  support:\n    provider: hermes\n    role: ./roles/support.md\n    tools: [github]\n    listens: [help]\n"
    );
    let state = p.read(".escadre/state.json");
    assert!(
        state.contains("\"bot\": \"HELP_SLACK_BOT_TOKEN\""),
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
        let (code, _, _) = run(&p, &tools, values, &["drift"]);
        assert_eq!(code, Some(0), "values {values}");
    }
    let (_, stdout, _) = run(&p, &tools, true, &["drift"]);
    assert_eq!(stdout, "\n  No drift. Everything matches the last apply.\n");
    let (code, stdout, _) = run(&p, &tools, false, &["import", "--json"]);
    assert_eq!(code, Some(0), "nothing left to import: {stdout}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["candidates"][0]["action"], "managed", "{stdout}");
    tools.assert_only_version();
}

#[test]
fn adopts_a_profile_escadre_yaml_names_and_needs_its_values_to_compare() {
    let tools = Tools::new(&["hermes"]);
    let p = written_elsewhere(&tools);
    // §7.6 step 3: each variable it materializes, at the first resource that holds it.
    let unset = |var: &str, file: &str| {
        format!(
            "      {var} isn't set, so import can't compare ~/.hermes/profiles/support/{file}\n        → export it, or add it to .env next to escadre.yaml, then rerun escadre import\n"
        )
    };
    let (code, stdout, stderr) = run(&p, &tools, false, &["import", "support"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert_eq!(
        stdout,
        format!(
            "\n  ✕ support  hermes  profile support\n{}{}{}\n  1 can't be imported\n",
            unset("SLACK_BOT_TOKEN", ".env (channels.help)"),
            unset("SLACK_APP_TOKEN", ".env (channels.help)"),
            unset("GH_TOKEN", "config.yaml (settings)"),
        )
    );
    let mut cmd = p.escadre_with(&tools);
    cmd.env("SLACK_BOT_TOKEN", BOT)
        .env("SLACK_APP_TOKEN", APP)
        .env("GH_TOKEN", GH);
    let (code, stdout, stderr) = sweep().check(&mut cmd, &["import", "--yes"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(
        stdout.contains(
            "  ~ support  hermes  profile support  (in escadre.yaml, not in state yet)\n"
        ),
        "{stdout}"
    );
    assert!(
        stdout.ends_with("\n  ✓ support  hermes  adopted\n\n  Done. 1 adopted.\n"),
        "{stdout}"
    );
    assert_eq!(p.read("escadre.yaml"), CONFIG);
    assert_no_canary(CANARIES, "state.json", &p.read(".escadre/state.json"));
    tools.assert_only_version();
}

/// A project whose `escadre.yaml` already has `tools.github` and `channels.help`, which agent
/// `other` uses, and whose home holds Hermes and the profile `profile` with `files` in it.
fn taken(tools: &Tools, profile: &str, files: &[(&str, &str)]) -> Project {
    let p = project_with(
        "tools:\n  github:\n    command: uvx\nchannels:\n  help:\n    type: slack\n    token: ${OTHER_BOT_TOKEN}\n    app_token: ${OTHER_APP_TOKEN}\n    users: [U024BE7LH]\nagents:\n  other:\n    provider: hermes\n    role: ./reviewer.md\n    tools: [github]\n    listens: [help]\n",
    );
    let hermes = p.home.path().join(".hermes");
    let dir = hermes.join("profiles").join(profile);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(hermes.join("config.yaml"), "model:\n  default: x\n").unwrap();
    std::fs::write(
        dir.join("SOUL.md"),
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nAnswer.\n",
    )
    .unwrap();
    for (file, text) in files {
        std::fs::write(dir.join(file), text).unwrap();
    }
    let _ = tools;
    p
}

const SLACK_BLOCK: &str = "# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-canary-4f1d9c-1111\nSLACK_APP_TOKEN=xapp-canary-77ab01-1111\nSLACK_ALLOWED_USERS=U024BE7LH\n# END escadre:channels.help\n";

/// DECISIONS 87: a profile whose name looks like a secret is judged on its own rows, so no core
/// rule builds a fix from its files, and nothing printed holds any part of its name.
#[test]
fn never_shows_a_profile_name_that_looks_like_a_secret() {
    let tools = Tools::new(&["hermes"]);
    let name = "ghp_testtoken0123456789abcdefABCD";
    let p = taken(
        &tools,
        name,
        &[
            (
                "config.yaml",
                "# BEGIN escadre:settings\nmcp_servers:\n  github:\n    command: \"npx\"\n# END escadre:settings\n",
            ),
            (".env", SLACK_BLOCK),
        ],
    );
    let (code, stdout, stderr) = run(&p, &tools, false, &["import"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert_eq!(
        stdout,
        "\n  ✕ agent-1  hermes  profile\n      profile has a name Escadre can't use as an agent name (it looks like it holds a secret, so it isn't shown)\n\n  1 can't be imported\n"
    );
    let (_, json, _) = run(&p, &tools, false, &["import", "--json"]);
    for text in [&stdout, &stderr, &json] {
        for part in ["testtoken", "ghp_", "abcdefABCD"] {
            assert!(!text.contains(part), "{part} showed: {text}");
        }
    }
    tools.assert_only_version();
}

/// §7.5 rule 4, DECISIONS 87: a Hermes channel that's taken is renamed in its profile's `.env`.
#[test]
fn says_to_rename_the_block_when_a_channel_is_taken() {
    let tools = Tools::new(&["hermes"]);
    let p = taken(
        &tools,
        "support",
        &[
            (
                "config.yaml",
                "# BEGIN escadre:settings\n# END escadre:settings\n",
            ),
            (".env", SLACK_BLOCK),
        ],
    );
    let (code, stdout, stderr) = run(&p, &tools, false, &["import"]);
    assert_eq!(code, Some(1), "{stdout}");
    assert!(
        stderr.contains("  ✕ channels.help in escadre.yaml differs from the one support uses, or another agent listens to it\n    → rename the block to channels.<other name> in ~/.hermes/profiles/support/.env\n"),
        "{stderr}"
    );
    tools.assert_only_version();
}

/// DECISIONS 87: a found value M4's rules refuse never masks what's printed: it can't be applied,
/// and its rows name the variable only.
#[test]
fn masks_nothing_with_a_value_that_cant_be_a_secret() {
    let tools = Tools::new(&["hermes"]);
    let p = taken(
        &tools,
        "support",
        &[(
            "config.yaml",
            "# BEGIN escadre:settings\nmcp_servers:\n  jira:\n    command: \"npx\"\n    env:\n      TEAM: \"support\"\n      LEVEL: \"1\"\n      SUPPORT_TOKEN: \"support\"\n      API_TOKEN: \"1\"\n# END escadre:settings\n",
        )],
    );
    let (code, stdout, stderr) = run(&p, &tools, false, &["import", "support"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert_eq!(
        stdout,
        "\n  ✕ support  hermes  profile support\n      SUPPORT_TOKEN is shorter than 8 characters\n      API_TOKEN is shorter than 8 characters\n\n  1 can't be imported\n"
    );
    let (_, json, _) = run(&p, &tools, false, &["import", "--json"]);
    let document: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(document["candidates"][0]["agent"], "support", "{json}");
    assert_eq!(document["candidates"][0]["native"], "profile support");
    assert!(!json.contains("${"), "{json}");
    tools.assert_only_version();
}

/// DECISIONS 95 (c): a channel block named like a secret takes the hidden form, and its name
/// becomes neither a channel nor a label.
#[test]
fn never_shows_a_channel_block_name_that_looks_like_a_secret() {
    let tools = Tools::new(&["hermes"]);
    let name = "sk-abcdefghijklmnopqrstu";
    let block = SLACK_BLOCK.replace("channels.help", &format!("channels.{name}"));
    let p = taken(
        &tools,
        "support",
        &[
            (
                "config.yaml",
                "# BEGIN escadre:settings\nmcp_servers:\n  github:\n    command: \"npx\"\n# END escadre:settings\n",
            ),
            (".env", &block),
        ],
    );
    let (_, stdout, stderr) = run(&p, &tools, false, &["import", "support"]);
    assert!(
        stdout.contains(".env has an Escadre block whose name isn't channels.<name> (it looks like it holds a secret, so it isn't shown)"),
        "{stdout}"
    );
    let (_, json, json_err) = run(&p, &tools, false, &["import", "--json"]);
    for text in [&stdout, &stderr, &json, &json_err] {
        assert!(!text.contains("abcdefghijklmnop"), "{text}");
    }
    tools.assert_only_version();
}
