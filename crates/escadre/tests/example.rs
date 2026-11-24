mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{Project, Tools, copy_to_temp, empty_project, temp_dir};
use escadre_claude_managed_agents::testing::{FakeAccount, serve, serve_workspaces};
use predicates::str::contains;
use serde_json::{Value, json};

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn keeps_the_example_valid() {
    // Run in a copy of the example, with a fresh home and a cleared environment, so the jail's
    // roots stay out of the checkout.
    let p = Project::in_dir(copy_to_temp(&repo().join("examples/basic")));
    let config = p.path("escadre.yaml");
    p.escadre()
        .arg("validate")
        .arg("--config")
        .arg(&config)
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    p.escadre()
        .arg("plan")
        .arg("--config")
        .arg(&config)
        .assert()
        .code(0)
        .stdout(contains("  + reviewer  claude-code  create\n"));
}

#[test]
fn keeps_the_readme_getting_started_config_valid() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let start = readme.find("```yaml\n").expect("README has a yaml block") + "```yaml\n".len();
    let yaml = &readme[start..start + readme[start..].find("```").unwrap()];
    let dir = temp_dir();
    let path = dir.path().join("escadre.yaml");
    std::fs::write(&path, yaml).unwrap();
    assert_eq!(
        escadre_core::load_config(&path, "escadre.yaml").diagnostics,
        vec![]
    );
}

#[test]
fn keeps_the_example_state_out_of_git() {
    let ignore =
        std::fs::read_to_string(repo().join("examples/basic/.gitignore")).unwrap_or_default();
    assert!(
        ignore.lines().any(|line| line == ".escadre/"),
        "examples/basic/.gitignore should list .escadre/"
    );
}

/// The first yaml block after `heading` in the README.
fn readme_yaml(readme: &str, heading: &str) -> String {
    let section = &readme[readme.find(heading).expect("README has the section")..];
    let start = section
        .find("```yaml\n")
        .expect("the section has a yaml block")
        + "```yaml\n".len();
    section[start..start + section[start..].find("```").unwrap()].to_string()
}

#[test]
fn keeps_the_readme_fleet_example_valid() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let dir = temp_dir();
    let path = dir.path().join("escadre.yaml");
    std::fs::write(&path, readme_yaml(&readme, "## Deploying to Machines")).unwrap();
    let loaded = escadre_core::load_config(&path, "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![]);
    let raw = loaded.config.unwrap().raw;
    assert_eq!(
        raw.targets["ci"].hosts,
        Some(vec![
            "ci-1.internal".to_string(),
            "deploy@ci-2.internal:2222".to_string()
        ])
    );
    let reviewer = &raw.agents["reviewer"];
    assert_eq!(reviewer.on.as_deref(), Some("ci"));
    assert_eq!(reviewer.workspace.as_deref(), Some("~/agents/reviewer"));
    assert!(readme.contains("npx escadre plan --json"));
    assert!(
        readme.contains(
            "If a host is gone for good, remove its resources from `.escadre/state.json`"
        )
    );
    assert!(
        !readme.contains('\u{2014}'),
        "the README never uses em dashes"
    );
}

/// The text of the first ``` block after `marker`, without its first line (`$ npx escadre plan`).
fn readme_output(readme: &str, marker: &str) -> String {
    let after = &readme[readme.find(marker).expect("README has the marker")..];
    let start = after
        .find("```\n$ npx escadre plan\n")
        .expect("an output block")
        + "```\n$ npx escadre plan\n".len();
    let output = &after[start..];
    let end = output.find("```").unwrap();
    output[..end].to_string()
}

#[test]
fn keeps_the_readme_provider_switch_true() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let p = Project::in_dir(temp_dir());
    let dir = &p.dir;
    let config = dir.path().join("escadre.yaml");
    std::fs::create_dir_all(dir.path().join("roles")).unwrap();
    std::fs::create_dir_all(dir.path().join("skills/code-review")).unwrap();
    std::fs::write(
        dir.path().join("roles/reviewer.md"),
        "Review pull requests.\n",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("skills/code-review/SKILL.md"),
        "# Code review\n",
    )
    .unwrap();
    let yaml = SWITCHED_REVIEWER.to_string();
    std::fs::write(&config, &yaml).unwrap();
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.args(args);
        cmd
    };
    run(&["apply", "--yes"]).assert().code(0).stderr("");

    let switched = yaml.replace("provider: claude-code", "provider: codex");
    std::fs::write(&config, &switched).unwrap();
    run(&["plan"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(readme_output(&readme, "## Switching Providers"));

    let asking = switched.replace("      deny: [shell]\n", "").replace(
        "ask: [github.add_issue_comment]",
        "ask: [github.add_issue_comment, shell]",
    );
    std::fs::write(&config, asking).unwrap();
    run(&["plan"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(readme_output(
            &readme,
            "If your Codex agent lists `shell` under `ask`",
        ));

    assert!(readme.contains("| Claude Code | `@escadre/claude-code` | Available |"));
    assert!(readme.contains("| Codex | `@escadre/codex` | Available |"));
    assert!(readme.contains("provider: \"@escadre/codex\""));
}

#[test]
fn keeps_the_readme_channels_example_valid() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let p = Project::in_dir(temp_dir());
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/support.md"), "Answer.\n").unwrap();
    let config = p.path("escadre.yaml");
    std::fs::write(&config, readme_yaml(&readme, "## Channels")).unwrap();
    p.escadre()
        .arg("validate")
        .arg("--config")
        .arg(&config)
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    assert!(readme.contains("```bash\nnpx escadre apply --handover\n```"));
    assert!(readme.contains("| OpenClaw | `@escadre/openclaw` | Available |"));
    assert!(readme.contains("```json\n{ \"agents\": { \"ownership\": \"explicit\" } }\n```"));
    assert!(readme.contains("\n### Secrets\n"));
    assert!(
        !readme.contains('\u{2014}'),
        "the README never uses em dashes"
    );
}

/// `yaml` with `diff` applied: ` ` lines (and blank ones) must match, `-` lines go, `+` lines
/// come in.
fn patch(yaml: &str, diff: &str) -> String {
    let mut lines = yaml.lines();
    let mut out = String::new();
    for change in diff.lines() {
        let (sign, text) = change.split_at(change.len().min(1));
        if sign == "+" {
            out.push_str(&format!("{text}\n"));
            continue;
        }
        assert_eq!(lines.next(), Some(text), "the diff applies to the example");
        if sign != "-" {
            out.push_str(&format!("{text}\n"));
        }
    }
    lines.for_each(|line| out.push_str(&format!("{line}\n")));
    out
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn keeps_the_readme_channel_switch_true() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let p = Project::in_dir(temp_dir());
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/support.md"), "Answer.\n").unwrap();
    std::fs::create_dir_all(p.home.path().join(".openclaw")).unwrap();
    std::fs::write(
        p.home.path().join(".openclaw/openclaw.json"),
        "{ \"agents\": { \"ownership\": \"explicit\" } }\n",
    )
    .unwrap();
    // The profile's .env already holds your model key, as the README tells you to put it.
    let profile = p.home.path().join(".hermes/profiles/support");
    std::fs::create_dir_all(&profile).unwrap();
    std::fs::write(profile.join(".env"), "OPENROUTER_API_KEY=sk-or-example\n").unwrap();
    let config = p.path("escadre.yaml");
    let yaml = readme_yaml(&readme, "## Channels");
    std::fs::write(&config, &yaml).unwrap();
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.env("SLACK_BOT_TOKEN", "xoxb-1-example")
            .env("SLACK_APP_TOKEN", "xapp-1-example")
            .env("ALERTS_BOT_TOKEN", "123456:example-token")
            .args(args);
        cmd
    };
    run(&["apply", "--yes"]).assert().code(0);

    let marker = "Channels move with the agent when it changes provider.";
    let after = &readme[readme.find(marker).expect("README has the paragraph")..];
    let start = after.find("```diff\n").unwrap() + "```diff\n".len();
    let diff = &after[start..start + after[start..].find("```").unwrap()];

    // Without the users lines, plan names each line to add.
    let provider_only: String = diff
        .lines()
        .filter(|line| !line.starts_with("+    users:"))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&config, patch(&yaml, &provider_only)).unwrap();
    run(&["plan"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains(
            "    → add users to channels.support, e.g. users: [U024BE7LH]\n",
        ))
        .stderr(contains(
            "    → add users to channels.alerts, e.g. users: [123456789]\n",
        ));

    std::fs::write(&config, patch(&yaml, diff)).unwrap();
    run(&["plan"])
        .assert()
        .code(0)
        .stdout(readme_output(&readme, marker))
        .stderr(contains(
            "hermes support for channels through one gateway per profile is experimental",
        ));
    run(&["apply", "--yes"]).assert().code(1).stdout("");
    run(&["apply", "--yes", "--handover"])
        .assert()
        .code(0)
        .stdout(contains(
            "  ✓ support  hermes    created\n      → start its gateway with hermes -p support gateway\n",
        ));
    for file in ["SOUL.md", "config.yaml", ".env"] {
        assert_eq!(mode(&profile.join(file)), 0o600, "{file}");
    }
    let env = std::fs::read_to_string(profile.join(".env")).unwrap();
    assert!(
        env.starts_with("OPENROUTER_API_KEY=sk-or-example\n\n# BEGIN escadre:channels.support\n"),
        "your line stays first, Escadre's blocks follow"
    );

    assert!(readme.contains(
        "Stop the OpenClaw gateway, then run `npx escadre apply --handover`. Escadre sets up the new agent, moves its bots, then removes the old one."
    ));
    assert!(readme.contains("| Hermes Agent | `@escadre/hermes` | Available |"));
    assert!(readme.contains("```bash\nhermes -p support gateway\n```"));
    assert!(
        !readme.contains('\u{2014}'),
        "the README never uses em dashes"
    );
}

#[test]
fn keeps_the_readme_budget_example_true() {
    // The README's channels example with a budget, which openclaw can't keep.
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let p = Project::in_dir(temp_dir());
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/support.md"), "Answer.\n").unwrap();
    let yaml = readme_yaml(&readme, "## Channels") + "    budget: 50usd/month\n";
    std::fs::write(p.path("escadre.yaml"), yaml).unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr(readme_output(&readme, "Nothing is dropped silently."));
}

/// The README's Claude Managed Agents keys: obviously fake, and only ever sent to the fake
/// server.
const README_KEY: &str = "sk-ant-readme-1a2b3c";
const README_PROD_KEY: &str = "sk-ant-readme-prod-4d5e6f";

/// `escadre <args>` in `p`, reaching the fake server at `url`, with `key` set when given.
fn reaching(
    p: &Project,
    url: &str,
    key: Option<(&str, &str)>,
    args: &[&str],
) -> assert_cmd::Command {
    let mut cmd = p.escadre();
    cmd.env("ESCADRE_ANTHROPIC_BASE_URL", url).args(args);
    if let Some((var, value)) = key {
        cmd.env(var, value);
    }
    cmd
}

#[test]
fn keeps_the_readme_managed_agents_examples_true() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let agent = readme_yaml(
        &readme,
        "Claude Managed Agents run in your Anthropic account",
    );
    let target = readme_yaml(&readme, "To manage another account, give it a target");
    let p = Project::in_dir(temp_dir());
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/researcher.md"), "Research questions.\n").unwrap();
    std::fs::write(p.path("escadre.yaml"), &agent).unwrap();
    let server = serve(FakeAccount::new());
    let run = |key, args: &[&str]| reaching(&p, server.url(), key, args);
    let key = Some(("ANTHROPIC_API_KEY", README_KEY));
    run(None, &["validate"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    let create = "\n  + researcher  claude-managed-agents  create\n\n  1 to create\n";
    // `plan` works without the key, and sends nothing; `apply` needs it.
    run(None, &["plan"])
        .assert()
        .code(0)
        .stdout(create)
        .stderr("  ! researcher: ANTHROPIC_API_KEY isn't set, so plan skips the checks that need its value  escadre.yaml:7:5\n    → set it for a full plan; apply needs it\n");
    run(None, &["apply", "--yes"])
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ researcher: ANTHROPIC_API_KEY isn't set  escadre.yaml:7:5\n    → export it, or add it to .env next to escadre.yaml\n");
    assert!(
        server.calls().is_empty(),
        "nothing was sent without the key"
    );

    // `apply` prints the agent's id and version.
    run(key, &["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "{create}\n  ✓ researcher  claude-managed-agents  created\n      → agent_test0001 (version 1)\n\n  Done. 1 created.\n"
        ));
    let listing = [
        "GET /v1/agents?limit=100",
        "GET /v1/skills?source=custom&limit=100",
    ];
    assert_eq!(server.calls(), [listing[0], listing[1], "POST /v1/agents"]);
    // The agent keeps only the tool's url. Rights it doesn't list ask, but reads are allowed and
    // web search is off.
    let sent: Value = serde_json::from_slice(&server.requests()[2].body).unwrap();
    assert_eq!(
        sent["mcp_servers"],
        json!([{ "name": "docs", "type": "url", "url": "https://mcp.example.com/mcp" }])
    );
    let ask = |name: &str| json!({ "enabled": true, "name": name, "permission_policy": { "type": "always_ask" } });
    assert_eq!(
        sent["tools"],
        json!([
            {
                "configs": [
                    ask("bash"),
                    ask("edit"),
                    ask("web_fetch"),
                    { "enabled": false, "name": "web_search" },
                    ask("write"),
                ],
                "default_config": { "enabled": true, "permission_policy": { "type": "always_allow" } },
                "type": "agent_toolset_20260401",
            },
            {
                "configs": [],
                "default_config": { "enabled": true, "permission_policy": { "type": "always_ask" } },
                "mcp_server_name": "docs",
                "type": "mcp_toolset",
            },
        ])
    );
    run(key, &["plan"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    // Removing the agent archives it.
    run(key, &["destroy", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  - researcher  claude-managed-agents  destroy\n\n  1 to destroy\n\n  ✓ researcher  claude-managed-agents  destroyed\n\n  Done. 1 destroyed.\n");
    assert_eq!(
        server.calls()[3..],
        [
            listing[0],
            listing[1],
            listing[0],
            listing[1],
            "POST /v1/agents/agent_test0001/archive"
        ],
        "agents and skills only, never a session"
    );
    assert_eq!(server.account().agents()[0]["archived"], true);

    // The same `model` line works on Claude Code; a Claude Code alias doesn't work here.
    let code = agent.replace(
        "provider: claude-managed-agents",
        "provider: claude-code\n    workspace: ./ws",
    );
    std::fs::write(p.path("escadre.yaml"), code).unwrap();
    run(None, &["validate"]).assert().code(0).stderr("");
    std::fs::write(
        p.path("escadre.yaml"),
        agent.replace("model: claude-opus-5-5", "model: opus"),
    )
    .unwrap();
    run(None, &["validate"]).assert().code(1).stderr(contains(
        "claude-managed-agents needs a model id like claude-opus-5-5, not \"opus\"",
    ));

    // Another account: its target, and `on: prod` on the agent.
    let on_prod = agent.replace(
        "    provider: claude-managed-agents\n",
        "    provider: claude-managed-agents\n    on: prod\n",
    );
    std::fs::write(p.path("escadre.yaml"), format!("{target}\n{on_prod}")).unwrap();
    let prod = serve_workspaces(vec![(
        README_PROD_KEY,
        Arc::new(FakeAccount::named("prod")),
    )]);
    let run = |key, args: &[&str]| reaching(&p, prod.url(), key, args);
    let create = "\n  + researcher  claude-managed-agents  create  on prod\n\n  1 to create\n";
    run(None, &["plan"])
        .assert()
        .code(0)
        .stdout(create)
        .stderr("  ! researcher: PROD_ANTHROPIC_API_KEY isn't set, so plan skips the checks that need its value  escadre.yaml:3:5\n    → set it for a full plan; apply needs it\n");
    assert!(prod.calls().is_empty(), "nothing was sent without the key");
    run(Some(("PROD_ANTHROPIC_API_KEY", README_PROD_KEY)), &["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "{create}\n  ✓ researcher  claude-managed-agents  created  on prod\n      → agent_prod0001 (version 1)\n\n  Done. 1 created.\n"
        ));
    assert_eq!(prod.calls(), [listing[0], listing[1], "POST /v1/agents"]);

    assert!(
        readme.contains("| Claude Managed Agents | `@escadre/claude-managed-agents` | Available |")
    );
    assert!(readme.contains(
        "Agents that run in a provider account use a target with an `api_key` instead of `hosts`."
    ));
    assert!(
        !readme.contains('\u{2014}'),
        "the README never uses em dashes"
    );
}

/// The reviewer the README's Switching Providers examples describe (its Getting Started showed
/// it before the starter took its place).
const SWITCHED_REVIEWER: &str = "tools:\n  github:\n    command: npx\n    args: [\"-y\", \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_PERSONAL_ACCESS_TOKEN}\n\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ./agents/reviewer\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    tools: [github]\n    rights:\n      allow: [files.read, github.get_pull_request]\n      ask: [github.add_issue_comment]\n      deny: [shell]\n";

/// The output block after `$ <command>` in the section starting at `marker`.
fn readme_block(readme: &str, marker: &str, command: &str) -> String {
    let after = &readme[readme.find(marker).expect("README has the marker")..];
    let open = format!("```\n$ {command}\n");
    let start = after.find(&open).expect("an output block") + open.len();
    after[start..start + after[start..].find("```").unwrap()].to_string()
}

#[test]
fn keeps_the_readme_init_import_and_status_examples_true() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    let tools = Tools::new(&["claude"]);
    // init writes exactly the starter Getting Started shows.
    let p = empty_project();
    p.escadre_with(&tools).arg("init").assert().code(0);
    assert_eq!(
        p.read("escadre.yaml"),
        readme_yaml(&readme, "## Getting Started")
    );
    // import shows exactly the preview Bringing Existing Agents shows.
    let p = empty_project();
    let ws = p.home.path().join("agents/reviewer");
    std::fs::create_dir_all(ws.join(".claude")).unwrap();
    // Byte for byte what Escadre writes, so the preview lists no formatting update.
    std::fs::write(
        ws.join("CLAUDE.md"),
        "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nReview pull requests.\n",
    )
    .unwrap();
    std::fs::write(
        ws.join(".claude/settings.json"),
        "{\n  \"permissions\": {\n    \"defaultMode\": \"default\",\n    \"allow\": [\n      \"Read\"\n    ],\n    \"deny\": [\n      \"Bash\"\n    ]\n  }\n}\n",
    )
    .unwrap();
    std::fs::write(
        p.home.path().join(".claude.json"),
        json!({ "projects": { ws.to_string_lossy(): {} } }).to_string(),
    )
    .unwrap();
    let out = p.escadre_with(&tools).arg("import").output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    let preview = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        preview,
        readme_block(&readme, "## Bringing Existing Agents", "npx escadre import")
    );
    // Once imported, destroy deletes the files that were there before.
    p.escadre_with(&tools)
        .args(["import", "--yes"])
        .assert()
        .code(0);
    p.escadre_with(&tools)
        .args(["destroy", "--yes"])
        .assert()
        .code(0);
    assert!(!ws.join("CLAUDE.md").exists());
    assert!(!ws.join(".claude/settings.json").exists());
    tools.assert_only_version();
    // status lines up its words as Checking Your Agents shows.
    let line = |agent: &str, provider: &str, state, target: &str| escadre_core::StatusLine {
        agent: agent.into(),
        provider: provider.into(),
        target: Some(target.into()),
        state,
        resources: Vec::new(),
    };
    assert_eq!(
        escadre_core::render_status(
            &[
                line(
                    "reviewer",
                    "claude-code",
                    escadre_core::AgentStatus::Ok,
                    "ci"
                ),
                line(
                    "support",
                    "hermes",
                    escadre_core::AgentStatus::Drifted,
                    "ops"
                ),
            ],
            false
        ),
        readme_block(&readme, "## Checking Your Agents", "npx escadre status")
    );
    for row in [
        "| `escadre init` | Create a starter `escadre.yaml` for the tools on this machine |",
        "| `escadre import` | Bring existing agents under management |",
        "| `escadre status` | Show every agent and whether it matches `escadre.yaml` |\n| `escadre doctor` | Check your setup and point at fixes |",
    ] {
        assert!(readme.contains(row), "{row}");
    }
    assert!(readme.contains("including the ones that existed before you imported it."));
    for claim in [
        "Tokens that OpenClaw and Hermes keep in their files become variables",
        "Claude Code and Codex files must already read their tokens from variables",
        "so check both folders for tokens before you commit.",
        "2 when `drift` finds changes or `status` finds an agent drifted or missing.",
        "Running `destroy`, or removing the agent from `escadre.yaml` and running `apply`, deletes them",
        "and that change never gives the agent more access.",
    ] {
        assert!(readme.contains(claim), "{claim}");
    }
    assert!(
        !readme.contains('\u{2014}'),
        "the README never uses em dashes"
    );
}

/// The README lists Gemini CLI as experimental under the package name the binary takes, and says
/// what experimental means.
#[test]
fn lists_gemini_cli_as_an_experimental_provider() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    assert!(readme.contains(
        "| Claude Managed Agents | `@escadre/claude-managed-agents` | Available |\n| Gemini CLI | `@escadre/gemini-cli` | Experimental |\n"
    ));
    assert!(readme.contains("\n\nExperimental providers can't enforce every right yet. `plan` fails for each right a provider can't enforce, including the ones you leave out of `rights`, and tells you which levels work there. When something Escadre writes relies on behavior we haven't confirmed, `plan` warns you.\n\n"));
    let p = empty_project();
    std::fs::write(p.path("reviewer.md"), "Review pull requests.\n").unwrap();
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  reviewer:\n    provider: \"@escadre/gemini-cli\"\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      ask: [files.write]\n",
    )
    .unwrap();
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
}

/// The README lists Cursor as experimental under the package name the binary takes, and its note
/// says what `plan` holds a Cursor agent to and what it doesn't check.
#[test]
fn lists_cursor_as_an_experimental_provider() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    assert!(readme.contains(
        "| Gemini CLI | `@escadre/gemini-cli` | Experimental |\n| Cursor | `@escadre/cursor` | Experimental |\n"
    ));
    assert!(readme.contains("\n\nOn Cursor, rights apply to the `agent` command, not the editor, and asking needs `\"approvalMode\": \"allowlist\"` in your Cursor CLI config. Escadre doesn't check the `AGENTS.md`, rules, MCP servers or skills in the folders above the workspace, subagent folders, or the MCP tool allowlist of Cursor's Enterprise dashboard, so review those yourself.\n\n"));
    let p = empty_project();
    std::fs::write(p.path("reviewer.md"), "Review pull requests.\n").unwrap();
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  reviewer:\n    provider: \"@escadre/cursor\"\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      ask: [shell]\n",
    )
    .unwrap();
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    // Asking needs allowlist mode in your Cursor CLI config.
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains(
            "    → set \"approvalMode\": \"allowlist\" in ~/.cursor/cli-config.json, or allow or deny those rights in escadre.yaml\n",
        ));
    std::fs::create_dir_all(p.home.path().join(".cursor")).unwrap();
    std::fs::write(
        p.home.path().join(".cursor/cli-config.json"),
        "{\"approvalMode\": \"allowlist\"}\n",
    )
    .unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  + reviewer  cursor  create\n      + ask    shell\n\n  1 to create\n");
}

/// The README lists OpenCode as experimental under the package name the binary takes, and each
/// claim of its note holds: an agent with rules denies `task`, a model variant warns, and looking
/// for OpenCode runs only `opencode --version`.
#[test]
fn lists_opencode_as_an_experimental_provider() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    assert!(readme.contains(
        "| Cursor | `@escadre/cursor` | Experimental |\n| OpenCode | `@escadre/opencode` | Experimental |\n"
    ));
    assert!(readme.contains("so review those yourself.\n\nOn OpenCode, an agent that asks before or denies anything can't hand work to subagents, so they can't get around its rules. Escadre writes `opencode.json` in the format OpenCode 1.x and 2.x both read, and `plan` warns you when a model names a variant (`#high`), which only 2.x supports. OpenCode pastes the variables your tools read into that file as text when it starts, so a value holding a `\"` can break it. When `doctor`, `init` or `import` looks for OpenCode, it runs `opencode --version`, which may update OpenCode's cache.\n\n"));
    let p = empty_project();
    std::fs::write(p.path("reviewer.md"), "Review pull requests.\n").unwrap();
    let config = |model: &str| {
        format!(
            "agents:\n  reviewer:\n    provider: \"@escadre/opencode\"\n    workspace: ./ws\n{model}    role: ./reviewer.md\n    rights:\n      deny: [shell]\n"
        )
    };
    std::fs::write(p.path("escadre.yaml"), config("")).unwrap();
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    // An agent that denies anything can't hand work to subagents.
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  + reviewer  opencode  create\n      + deny   shell\n\n  1 to create\n\n  ✓ reviewer  opencode  created\n\n  Done. 1 created.\n");
    assert!(p.read("ws/opencode.json").contains("\"task\": \"deny\""));
    // A model variant works on 2.x only, and `plan` says so.
    std::fs::write(
        p.path("escadre.yaml"),
        config("    model: anthropic/claude-sonnet-4-20250514#high\n"),
    )
    .unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stderr("  ! reviewer: opencode support for model variants (#…) is experimental  escadre.yaml:5:5\n    → it works on opencode 2.x; on 1.x, remove the #… from model\n")
        .stdout("\n  ~ reviewer  opencode  update\n      ~ opencode.json\n\n  1 to update\n");
    // Looking for OpenCode runs `opencode --version` and nothing else.
    let tools = Tools::new(&["opencode"]);
    p.escadre_with(&tools).arg("doctor").assert().code(0);
    let runs: Vec<String> = tools.runs().into_iter().map(|run| run.args).collect();
    assert_eq!(runs, ["--version"]);
    tools.assert_only_version();
}

/// The README lists Pi as experimental under the package name the binary takes, and each claim of
/// its note holds: the first `plan` says to trust the workspace, a variable in a header or `env`
/// is taken only whole or, in a header, after `Bearer`, a value starting with `!` is refused, and
/// `plan` names what Pi loads from your own settings without changing it, and fails on the
/// settings that would undo the agent's rules.
#[test]
fn lists_pi_as_an_experimental_provider() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    assert!(readme.contains(
        "| OpenCode | `@escadre/opencode` | Experimental |\n| Pi | `@escadre/pi` | Experimental |\n"
    ));
    assert!(readme.contains("which may update OpenCode's cache.\n\nOn Pi, the `.pi` settings, tools and skills Escadre writes load only after you trust the workspace, so run `pi` there once after the first `apply` and trust it. In a tool's `env` and `headers`, `plan` accepts a variable only as the whole value (`${NAME}`), or after `Bearer` in a header, and refuses any other `$` there and any value starting with `!`, which Pi runs as a command. `plan` also checks what Pi loads from outside the workspace, such as your `~/.pi/agent` settings, MCP servers, extensions and instructions, and the instructions in the folders above it. It tells you about them but never changes them, and it fails when your settings never trust projects, turn off Pi's MCP support, or define their own server for a tool the agent restricts.\n\n"));
    let p = empty_project();
    std::fs::write(p.path("reviewer.md"), "Review pull requests.\n").unwrap();
    let config = |docs: &str| {
        format!(
            "tools:\n  docs:\n{}agents:\n  reviewer:\n    provider: \"@escadre/pi\"\n    workspace: ~/ws\n    role: ./reviewer.md\n    tools: [docs]\n    rights:\n      allow: [files.read, files.write, shell, docs.*]\n",
            docs
        )
    };
    let headers = |lines: &str| {
        config(&format!(
            "    url: https://mcp.example.com/mcp\n    headers:\n{lines}"
        ))
    };
    let bearer = "  ! reviewer: pi support for a variable after Bearer in a header (tools.docs.headers.Authorization) is experimental  escadre.yaml:5:7\n    → check that the server accepts reviewer's calls after apply\n";
    // A whole variable, or one after `Bearer` in a header, is accepted.
    std::fs::write(
        p.path("escadre.yaml"),
        headers("      Authorization: Bearer ${DOCS_TOKEN}\n      X-Team: ${DOCS_TEAM}\n"),
    )
    .unwrap();
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stderr(bearer)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    // Pi's own settings and the trust the first apply needs, which `plan` names and leaves alone.
    let agent = p.home.path().join(".pi/agent");
    std::fs::create_dir_all(&agent).unwrap();
    std::fs::write(agent.join("AGENTS.md"), "Be terse.\n").unwrap();
    let home = p.home_snapshot();
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stderr(format!("{bearer}  ! reviewer: pi loads reviewer's .pi settings, tools and skills only after you trust ~/ws, and pi -p skips them until then\n    → after apply, run pi in ~/ws once and trust the project\n  ! reviewer: ~/.pi/agent/AGENTS.md adds instructions to every agent on this machine\n    → empty it, or move its content into a role file\n"))
        .stdout("\n  + reviewer  pi  create\n      + allow  files.read\n      + allow  files.write\n      + allow  shell\n      + allow  docs.*\n\n  1 to create\n");
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    // Any other `$`, `Bearer` outside a header, and a value starting with `!`, is refused.
    let header = |value: &str| headers(&format!("      X-Team: \"{value}\"\n"));
    for (config, message, fix) in [
        (
            config("    command: npx\n    env:\n      TOKEN: \"Bearer ${DOCS_TOKEN}\"\n"),
            "pi reads a variable in tools.docs.env.TOKEN only as the whole value",
            "make the whole value ${DOCS_TOKEN}",
        ),
        (
            header("Token ${DOCS_TOKEN}"),
            "pi reads a variable in tools.docs.headers.X-Team only as the whole value",
            "make the whole value ${DOCS_TOKEN}",
        ),
        (
            header("Token $DOCS_TOKEN"),
            "pi may expand $DOCS_TOKEN in tools.docs.headers.X-Team, and Escadre can't confirm how it reads a $ outside ${NAME}",
            "make the whole value ${DOCS_TOKEN} if it's a variable, or remove the $",
        ),
        (
            header("!cat ~/.docs-token"),
            "pi would run tools.docs.headers.X-Team as a command, since it starts with !",
            "remove the leading !",
        ),
    ] {
        std::fs::write(p.path("escadre.yaml"), config).unwrap();
        p.escadre()
            .arg("validate")
            .assert()
            .code(1)
            .stdout("")
            .stderr(contains(format!(
                "  ✕ reviewer: {message}  escadre.yaml:5:7\n    → {fix}\n"
            )));
    }
    // Your settings that would undo the agent's rules stop `plan`, and stay as they are.
    std::fs::write(
        p.path("escadre.yaml"),
        headers("      X-Team: ${DOCS_TEAM}\n"),
    )
    .unwrap();
    for (file, content, row) in [
        (
            "settings.json",
            "{\"defaultProjectTrust\": \"never\"}\n",
            "  ✕ reviewer: ~/.pi/agent/settings.json never trusts projects (defaultProjectTrust \"never\"), so pi never loads reviewer's .pi settings, tools and skills\n    → set defaultProjectTrust to \"ask\" and trust ~/ws when pi asks\n",
        ),
        (
            "settings.json",
            "{\"extensions\": [\"-builtin:mcp\"]}\n",
            "  ✕ reviewer: ~/.pi/agent/settings.json turns off pi's MCP support (-builtin:mcp), so reviewer's tools won't load\n    → remove -builtin:mcp there, or remove tools from reviewer\n",
        ),
        (
            "mcp.json",
            "{\"mcpServers\": {\"docs\": {\"command\": \"npx\"}}}\n",
            "  ✕ reviewer: ~/.pi/agent/mcp.json also defines docs, and Escadre can't tell how pi combines it with reviewer's, so its rules on docs may not hold\n    → remove or rename docs in ~/.pi/agent/mcp.json\n",
        ),
    ] {
        let mut config = std::fs::read_to_string(p.path("escadre.yaml")).unwrap();
        if file == "mcp.json" {
            // The agent restricts `docs.search`.
            config = config.replace("docs.*]\n", "docs.*]\n      deny: [docs.search]\n");
            std::fs::write(p.path("escadre.yaml"), &config).unwrap();
        }
        std::fs::write(agent.join(file), content).unwrap();
        let home = p.home_snapshot();
        p.escadre()
            .arg("plan")
            .assert()
            .code(1)
            .stdout("")
            .stderr(contains(row));
        assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
        std::fs::remove_file(agent.join(file)).unwrap();
    }
}

/// The README lists Kimi Code as experimental under the package name the binary takes, and each
/// claim of its note holds: `apply` prints the `kimi --agent-file` command, the values go into a
/// private `.kimi-code/mcp.json` that `.kimi-code/.gitignore` lists and `plan` names, a variable
/// works only in `env` and `headers` and a `$` there must start one, an allowed tool name with
/// other characters warns, and a long denied tool name under an allowed server is refused.
#[test]
fn lists_kimi_as_an_experimental_provider() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    assert!(readme.contains(
        "| Pi | `@escadre/pi` | Experimental |\n| Kimi Code | `@escadre/kimi` | Experimental |\n"
    ));
    assert!(readme.contains(KIMI_NOTE), "{KIMI_NOTE}");
    let p = empty_project();
    std::fs::write(p.path("reviewer.md"), "Review pull requests.\n").unwrap();
    let config = |tool: &str, rights: &str| {
        format!(
            "tools:\n  docs:\n{tool}agents:\n  reviewer:\n    provider: \"@escadre/kimi\"\n    workspace: ~/ws\n    role: ./reviewer.md\n    tools: [docs]\n    rights:\n{rights}"
        )
    };
    let http = |value: &str| {
        format!(
            "    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: \"{value}\"\n"
        )
    };
    let started = "  ! reviewer: kimi support for agents started with kimi --agent-file is experimental  escadre.yaml:7:3\n    → start reviewer in ~/ws with kimi --agent-file .kimi-code/agents/reviewer.md; plain kimi doesn't load its rights\n";
    // The values go into `mcp.json`, mode 600 and git-ignored, and `plan` says the agent can read
    // them; `apply` prints the command to start the agent with.
    std::fs::write(
        p.path("escadre.yaml"),
        config(&http("Bearer ${DOCS_TOKEN}"), "      allow: [docs.*]\n"),
    )
    .unwrap();
    let plaintext = "  ! reviewer: .kimi-code/mcp.json in reviewer's workspace stores secrets in plaintext: DOCS_TOKEN, and reviewer can read it with its own file tools\n    → keep the workspace private (Escadre writes the file with mode 600 and lists it in .kimi-code/.gitignore)\n";
    let untrusted = "  ! reviewer: kimi support for workspaces it hasn't been asked to trust is experimental\n    → after apply, start reviewer as kimi --agent-file shows, trust the folder if it asks, and check its tools\n";
    let out = p
        .escadre()
        .env("DOCS_TOKEN", "docs-example-456")
        .args(["apply", "--yes"])
        .output()
        .unwrap();
    assert_eq!(
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap()
        ),
        (
            Some(0),
            "\n  + reviewer  kimi  create\n      + allow  docs.*\n\n  1 to create\n\n  ✓ reviewer  kimi  created\n      → start it in its workspace with kimi --agent-file .kimi-code/agents/reviewer.md\n\n  Done. 1 created.\n".to_string(),
            format!("{started}{plaintext}{untrusted}")
        )
    );
    let ws = p.home.path().join("ws/.kimi-code");
    let mcp = ws.join("mcp.json");
    assert!(
        std::fs::read_to_string(&mcp)
            .unwrap()
            .contains("\"Bearer docs-example-456\"")
    );
    assert_eq!(
        std::fs::metadata(&mcp).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(
        std::fs::read_to_string(ws.join(".gitignore"))
            .unwrap()
            .lines()
            .any(|line| line == "mcp.json")
    );
    // A variable works only in `env` and `headers`, and a `$` there must start one.
    let stdio = |line: &str| format!("    command: npx\n{line}");
    for (tool, message, fix) in [
        (
            stdio("    args: [\"--token\", \"${DOCS_TOKEN}\"]\n"),
            "kimi would put ${DOCS_TOKEN} on the command line of tools.docs (args[1])  escadre.yaml:4:23",
            "pass it through env instead, e.g. DOCS_TOKEN: ${DOCS_TOKEN}",
        ),
        (
            "    url: https://mcp.example.com/${DOCS_TOKEN}\n".to_string(),
            "kimi would put ${DOCS_TOKEN} in the URL of tools.docs  escadre.yaml:3:5",
            "move it to a header",
        ),
        (
            http("Bearer $DOCS_TOKEN"),
            "kimi may expand $DOCS_TOKEN in tools.docs.headers.Authorization, and Escadre can't confirm how it reads a $ outside ${NAME}  escadre.yaml:5:7",
            "write ${DOCS_TOKEN} if it's a variable, so Escadre writes its value in, or remove the $",
        ),
        (
            stdio("    env:\n      DOCS_TOKEN: \"$DOCS_TOKEN\"\n"),
            "kimi may expand $DOCS_TOKEN in tools.docs.env.DOCS_TOKEN, and Escadre can't confirm how it reads a $ outside ${NAME}  escadre.yaml:5:7",
            "write ${DOCS_TOKEN} if it's a variable, so Escadre writes its value in, or remove the $",
        ),
    ] {
        std::fs::write(
            p.path("escadre.yaml"),
            config(&tool, "      allow: [docs.*]\n"),
        )
        .unwrap();
        p.escadre()
            .arg("validate")
            .assert()
            .code(1)
            .stdout("")
            .stderr(contains(format!("  ✕ reviewer: {message}\n    → {fix}\n")));
    }
    // An allowed tool is named as escadre.yaml writes it, and one with other characters warns.
    std::fs::write(
        p.path("escadre.yaml"),
        config(
            &http("Bearer ${DOCS_TOKEN}"),
            "      allow: [docs.get_page]\n",
        ),
    )
    .unwrap();
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n")
        .stderr(format!("{started}  ! reviewer: kimi support for allowing MCP tools whose names hold characters other than letters and digits is experimental (docs.get_page)  escadre.yaml:13:7\n    → check after apply that kimi offers the tool\n"));
    let out = p
        .escadre()
        .env("DOCS_TOKEN", "docs-example-456")
        .args(["apply", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let agent_file = std::fs::read_to_string(ws.join("agents/reviewer.md")).unwrap();
    assert!(
        agent_file.contains("\"mcp__docs__get_page\""),
        "{agent_file}"
    );
    // A denied tool whose full name runs past 64 characters under an allowed server is refused.
    let long = "a".repeat(56);
    std::fs::write(
        p.path("escadre.yaml"),
        config(
            &http("Bearer ${DOCS_TOKEN}"),
            &format!("      allow: [docs.*]\n      deny: [docs.{long}]\n"),
        ),
    )
    .unwrap();
    p.escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains(format!("  ✕ reviewer: kimi shortens MCP tool names longer than 64 characters, so it can't deny docs.{long} while docs.* is allowed  escadre.yaml:14:7\n    → deny docs.* and allow the tools reviewer needs one by one\n")));
}

/// The README lists Grok Build as experimental under the package name the binary takes, and each
/// claim of its note holds: the first `plan` says to trust the workspace, a `$` that doesn't start
/// a `${NAME}` is refused, `web.search` must be allowed, your own settings and `GROK_CONFIG` stop
/// `plan` when they could run an asked right without asking, and managed settings warn, a macOS
/// managed preferences profile with `Escadre can't read them`.
#[test]
fn lists_grok_build_as_an_experimental_provider() {
    let readme = std::fs::read_to_string(repo().join("README.md")).unwrap();
    assert!(readme.contains(
        "| Kimi Code | `@escadre/kimi` | Experimental |\n| Grok Build | `@escadre/grok-build` | Experimental |\n\nExperimental providers"
    ));
    assert!(readme.contains(GROK_BUILD_NOTE), "{GROK_BUILD_NOTE}");
    let p = empty_project();
    std::fs::write(p.path("reviewer.md"), "Review pull requests.\n").unwrap();
    let config = |authorization: &str, allow: &str| {
        format!(
            "tools:\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: \"{authorization}\"\nagents:\n  reviewer:\n    provider: \"@escadre/grok-build\"\n    workspace: ~/ws\n    role: ./reviewer.md\n    tools: [docs]\n    rights:\n      allow: [{allow}]\n"
        )
    };
    let plan = "\n  + reviewer  grok-build  create\n      + allow  files.read\n      + allow  web.search\n\n  1 to create\n";
    let trust = "  ! reviewer: grok-build loads reviewer's AGENTS.md, skills and MCP servers only once you trust ~/ws\n    → trust the folder when grok asks, or start it with grok --trust\n";
    // The first `plan` says to trust the workspace.
    std::fs::write(
        p.path("escadre.yaml"),
        config("Bearer ${DOCS_TOKEN}", "files.read, web.search"),
    )
    .unwrap();
    let home = p.home_snapshot();
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stderr(trust)
        .stdout(plan);
    // A `$` that doesn't start a `${NAME}` is refused, since Grok Build expands `$NAME` too.
    std::fs::write(
        p.path("escadre.yaml"),
        config("Bearer $DOCS_TOKEN", "files.read, web.search"),
    )
    .unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer: grok-build would expand $DOCS_TOKEN in tools.docs.headers.Authorization  escadre.yaml:5:7\n    → write ${DOCS_TOKEN} if it's a variable, or remove the $\n");
    // Web searches run without asking, so `web.search` must be allowed.
    std::fs::write(
        p.path("escadre.yaml"),
        config("Bearer ${DOCS_TOKEN}", "files.read"),
    )
    .unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer: escadre.yaml doesn't list web.search for reviewer, and grok-build would run it without asking  escadre.yaml:12:5\n    → add web.search to allow, or move reviewer to a provider that can turn it off\n");
    // Your own settings, and `GROK_CONFIG`, stop `plan` when they could run what the agent asks
    // before without asking.
    std::fs::write(
        p.path("escadre.yaml"),
        config("Bearer ${DOCS_TOKEN}", "files.read, web.search"),
    )
    .unwrap();
    let grok = p.home.path().join(".grok");
    std::fs::create_dir_all(&grok).unwrap();
    std::fs::write(
        grok.join("config.toml"),
        "permission_mode = \"acceptEdits\"\n",
    )
    .unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains("  ✕ reviewer: ~/.grok/config.toml starts grok-build in acceptEdits mode, where edits run without asking, so reviewer may change files without asking\n    → remove permission_mode from ~/.grok/config.toml, or allow those rights in escadre.yaml\n"));
    std::fs::remove_file(grok.join("config.toml")).unwrap();
    p.escadre()
        .env("GROK_CONFIG", "/elsewhere/config.toml")
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr(contains("  ✕ reviewer: GROK_CONFIG is set on this host, and it can change grok-build's settings in ways Escadre can't check\n    → unset it where you run grok\n"));
    // Managed settings warn, and a macOS managed preferences profile is one Escadre can't read.
    let preferences = p.system_path("Library/Managed Preferences");
    std::fs::create_dir_all(&preferences).unwrap();
    std::fs::write(preferences.join("ai.x.grok.plist"), "bplist00").unwrap();
    let etc = p.system_path("etc/grok");
    std::fs::create_dir_all(&etc).unwrap();
    std::fs::write(etc.join("requirements.toml"), "").unwrap();
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout(plan)
        .stderr(format!("{trust}  ! reviewer: /etc/grok/requirements.toml holds managed settings that can override what Escadre writes\n    → review them with whoever manages this machine\n  ! reviewer: /Library/Managed Preferences/ai.x.grok.plist holds managed settings that can override what Escadre writes, and Escadre can't read them\n    → review them with whoever manages this machine\n"));
    std::fs::remove_dir_all(&grok).unwrap();
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
}

/// The README's Grok Build note, after the Kimi Code one.
const GROK_BUILD_NOTE: &str = "since Kimi Code may shorten that name.\n\nOn Grok Build, the `AGENTS.md`, skills and MCP servers Escadre writes load only once you trust the workspace, so trust it when `grok` asks, or start it with `grok --trust`. Grok Build expands `$NAME` as well as `${NAME}` in your tools' values, so `plan` refuses a `$` that doesn't start a `${NAME}`. It runs web searches without asking, so list `web.search` in `allow`. `plan` also fails when your own Grok Build settings, or `GROK_CONFIG`, could let the agent act without asking where `escadre.yaml` says it should ask, and it warns you about managed settings that can override what Escadre writes, including a macOS managed preferences profile, which Escadre can't read.\n\n";

/// The README's Kimi Code note, after the Pi one.
const KIMI_NOTE: &str = "or define their own server for a tool the agent restricts.\n\nOn Kimi Code, start each agent in its workspace with the `kimi --agent-file` command `apply` prints: plain `kimi` doesn't load the agent's rights. Escadre writes your tools' values into `.kimi-code/mcp.json` with mode 600 and lists that file in `.kimi-code/.gitignore`, and `plan` reminds you that the agent can read it. Variables work only in a tool's `env` and `headers`, and `plan` refuses a `$` there that doesn't start a `${NAME}`. Allowed MCP tools are matched by their names exactly as `escadre.yaml` writes them, so if Kimi Code renames a tool whose name holds characters other than letters and digits, it stays off, and `plan` warns you about those names. `plan` also refuses to deny a single tool whose full name runs past 64 characters while you allow its server as a whole, since Kimi Code may shorten that name.\n\n";
