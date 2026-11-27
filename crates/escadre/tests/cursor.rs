//! `provider: cursor` end to end (M8 spec §0, §5, §13): §5.3's example through `validate`,
//! `plan`, `apply`, `drift` and `destroy`, on this machine and through the fake `ssh`, writing
//! nothing outside its workspace and never running `agent`; then imported back with `--path`.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use assert_cmd::Command;
use common::{
    EXAMPLE_INSTRUCTIONS, EXAMPLE_ROLE, EXAMPLE_SKILL, Fleet, Place, Project, Snapshot, Tools,
    empty_project, example_config, example_project, example_sources, files, files_under,
    on_one_host, write_files, written_elsewhere_with,
};

/// §5.3's `.cursor/cli.json`.
const CLI: &str = r#"{
  "permissions": {
    "allow": [
      "WebFetch(*)",
      "Mcp(github:get_pull_request)"
    ],
    "deny": [
      "Mcp(github:merge_pull_request)"
    ]
  }
}
"#;

/// §5.3's `.cursor/mcp.json`.
const MCP: &str = r#"{
  "mcpServers": {
    "github": {
      "type": "stdio",
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${env:GITHUB_TOKEN}"
      }
    },
    "docs": {
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${env:DOCS_TOKEN}"
      }
    }
  }
}
"#;

/// Your Cursor CLI config, under `HOME`, in the allowlist mode §5.3's example needs (§5.8).
const CLI_CONFIG: &str = ".cursor/cli-config.json";
const ALLOWLIST: &str = "{\n  \"approvalMode\": \"allowlist\"\n}\n";

/// What `validate` prints for §5.3's example: unlisted `files.write` and `web.search` are written
/// as no rule, and whether allowlist mode asks before them isn't documented.
const CHECKED: &str = "  ! reviewer: cursor may not ask before files.write, web.search when escadre.yaml doesn't list them  escadre.yaml:19:5
    → list them where cursor can enforce them, or check its behavior after apply
";
const VALID: &str = "\n  ✓ escadre.yaml is valid (1 agent)\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";
const NO_DRIFT: &str = "\n  No drift. Everything matches the last apply.\n";

/// §5.3's example: §2.8's agent keeping both tools, with `web.fetch` and
/// `github.get_pull_request` allowed, `github.add_issue_comment` asked and
/// `github.merge_pull_request` denied.
fn config() -> String {
    example_config(
        "cursor",
        None,
        &["github", "docs"],
        &[
            ("allow", "web.fetch, github.get_pull_request"),
            ("ask", "github.add_issue_comment"),
            ("deny", "github.merge_pull_request"),
        ],
    )
}

/// What `inspect` adds on every run (§5.8): `.cursor/mcp.json` is written, and `github`'s
/// rights and `docs.*` aren't all allowed. `host` is empty here, or ` on <host>`.
fn editor(host: &str) -> String {
    format!(
        "  ! reviewer{host}: Cursor's editor loads reviewer's MCP servers but not its rules, so they apply only to the agent command\n    → use reviewer with agent, not in the editor\n"
    )
}

/// `cursor/approval-mode` while no file of `L` sets allowlist mode: every right written as no
/// rule, in §5.8's order (built-ins, the asked MCP right, then the unlisted servers).
fn not_allowlist(host: &str) -> String {
    format!(
        "  ✕ reviewer{host}: cursor asks before shell, files.write, web.search, github.add_issue_comment, github.*, docs.* only in allowlist mode, and ~/.cursor/cli-config.json doesn't set approvalMode to \"allowlist\"\n    → set \"approvalMode\": \"allowlist\" in ~/.cursor/cli-config.json, or allow or deny those rights in escadre.yaml\n"
    )
}

/// §5.2's files in `W`, with §5.3's bytes.
fn written() -> BTreeMap<String, String> {
    files(&[
        (".cursor/cli.json", CLI),
        (".cursor/mcp.json", MCP),
        (".cursor/skills/code-review/SKILL.md", EXAMPLE_SKILL),
        ("AGENTS.md", EXAMPLE_INSTRUCTIONS),
    ])
}

/// §13's run of §5.3's example: `plan` stops without allowlist mode and passes with it, then
/// exactly its diagnostics and files, `No changes` and no drift after `apply`, an edit reported
/// and undone, and a `destroy` that leaves `W` empty, with `status` saying pending, ok, then
/// drifted on the way. The home changes only under `W`.
fn applies_and_destroys(place: &Place) {
    let Place {
        escadre,
        home,
        on,
        host,
        label,
    } = place;
    let w = place.workspace();
    escadre(&["validate"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(VALID);
    // Without allowlist mode, what Escadre writes as no rule may run without asking, so `plan`
    // stops before anything is written.
    let untouched = Snapshot::of(home);
    escadre(&["plan"])
        .assert()
        .code(1)
        .stderr(format!("{CHECKED}{}{}", not_allowlist(host), editor(host)))
        .stdout("");
    assert_eq!(
        untouched.changed(&Snapshot::of(home)),
        Vec::<PathBuf>::new()
    );
    // You set it in your own CLI config, which Escadre never writes (§1, §2.6).
    write_files(home, &[(CLI_CONFIG, ALLOWLIST)]);
    let before = Snapshot::of(home);
    let checked = format!("{CHECKED}{}", editor(host));
    let status =
        |state: &str| format!("\n  reviewer  cursor  {state}{on}\n\n  1 agent: 1 {state}\n");
    escadre(&["status"])
        .assert()
        .code(0)
        .stderr(checked.clone())
        .stdout(status("pending"));
    let plan = format!(
        "\n  + reviewer  cursor  create{on}\n      + allow  web.fetch\n      + allow  github.get_pull_request\n      + ask    github.add_issue_comment\n      + deny   github.merge_pull_request\n\n  1 to create\n"
    );
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(checked.clone())
        .stdout(plan.clone());
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(checked.clone())
        .stdout(format!(
            "{plan}\n  ✓ reviewer  cursor  created{on}\n\n  Done. 1 created.\n"
        ));
    assert_eq!(files_under(&w), written());
    let applied = Snapshot::of(home);
    before.assert_changed_only_under(&applied, &[&w]);
    escadre(&["status"])
        .assert()
        .code(0)
        .stderr(checked.clone())
        .stdout(status("ok"));
    // No `cursor` row waits for the first apply: the editor's warning stays.
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(checked.clone())
        .stdout(NO_CHANGES);
    escadre(&["drift"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(NO_DRIFT);
    // You let the agent run every shell command without asking.
    let cli = w.join(".cursor/cli.json");
    std::fs::write(
        &cli,
        CLI.replace("\"WebFetch(*)\"", "\"Shell(*)\",\n      \"WebFetch(*)\""),
    )
    .unwrap();
    escadre(&["drift"])
        .assert()
        .code(2)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  ~ reviewer  {label}.cursor/cli.json  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n"
        ));
    escadre(&["status"])
        .assert()
        .code(2)
        .stderr(checked.clone())
        .stdout(status("drifted"));
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(checked)
        .stdout(format!(
            "\n  ~ reviewer  cursor  update{on}\n      ~ {label}.cursor/cli.json  (changed outside Escadre)\n\n  1 to update\n\n  ✓ reviewer  cursor  updated{on}\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&cli).unwrap(), CLI);
    escadre(&["destroy", "--yes"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  - reviewer  cursor  destroy{on}\n\n  1 to destroy\n\n  ✓ reviewer  cursor  destroyed{on}\n\n  Done. 1 destroyed.\n"
        ));
    // Every file is gone, and `.cursor/` with them (§2.2).
    assert_eq!(std::fs::read_dir(&w).unwrap().count(), 0);
    let destroyed = Snapshot::of(home);
    applied.assert_changed_only_under(&destroyed, &[&w]);
    assert_eq!(before.changed(&destroyed), Vec::<PathBuf>::new());
}

#[test]
fn applies_section_5_3_s_example_and_destroys_it() {
    let p = example_project(&config());
    let tools = Tools::new(&["agent"]);
    let escadre = |args: &[&str]| {
        let mut cmd = p.escadre_with(&tools);
        cmd.args(args);
        cmd
    };
    applies_and_destroys(&Place::here(&escadre, p.home.path()));
    assert_eq!(tools.runs(), [], "Escadre never runs agent");
}

/// The fake ssh runs `sh` on this machine, so inspect's ancestor walk checks `.cursor/cli.json`,
/// `.cursor/hooks.json` and `.git` in the temp workspace's real ancestors up to `/`, by name.
/// It never reads the real `HOME` (DECISIONS 96).
#[test]
fn applies_section_5_3_s_example_on_a_host_and_destroys_it() {
    let f = Fleet::new(&on_one_host(&config()));
    example_sources(f.project.dir.path());
    let tools = Tools::new(&[]);
    tools.install(&f.root.path().join("ci-1.internal/bin"), "agent");
    let local = f.project.home_snapshot();
    let escadre = |args: &[&str]| {
        let mut cmd = f.escadre();
        cmd.args(args);
        cmd
    };
    applies_and_destroys(&Place::on_one_host(&escadre, &f.home("ci-1.internal")));
    assert_eq!(
        local.changed(&f.project.home_snapshot()),
        Vec::<PathBuf>::new(),
        "nothing on this machine"
    );
    assert_eq!(tools.runs(), [], "Escadre never runs agent");
}

/// The preview of importing the workspace §5.3's example wrote: the role, skill and both tools
/// come back, with the allow and deny rules. An `ask` writes no rule, so it can't come back.
const PREVIEW: &str = "\n  + reviewer  cursor  ~/agents/reviewer\n      + allow  web.fetch\n      + allow  github.get_pull_request\n      + deny   github.merge_pull_request\n      + roles/reviewer.md\n      + skills/code-review/\n      + tools.github\n      + tools.docs\n\n  1 to import\n";
const HINT: &str = "  Run escadre import --yes to bring it under management.\n";
const IMPORTED: &str = "\n  ✓ reviewer  cursor  imported\n\n  Done. 1 imported.\n";
/// The `escadre.yaml` import writes for it.
const IMPORTED_CONFIG: &str = "version: 1\n\ntools:\n  github:\n    command: npx\n    args: [-y, \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n  docs:\n    url: \"https://mcp.example.com/mcp\"\n    headers:\n      Authorization: \"Bearer ${DOCS_TOKEN}\"\n\nagents:\n  reviewer:\n    provider: cursor\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    tools: [github, docs]\n    rights:\n      allow: [web.fetch, github.get_pull_request]\n      deny: [github.merge_pull_request]\n";
/// What `check` and `inspect` say of the imported agent.
const IMPORTED_CHECKED: &str = "  ! reviewer: cursor may not ask before files.write, web.search when escadre.yaml doesn't list them  escadre.yaml:21:5
    → list them where cursor can enforce them, or check its behavior after apply
";
const REWRITE: &str = "(Escadre will rewrite its formatting on the next apply)";
/// What `import` says of the args it keeps as text (M7 §7.4, DECISIONS 74).
const LITERAL: &str = "  ! reviewer: tools.github.args stays as text in escadre.yaml\n    → make it a variable if it's a secret\n";

/// What the preview says: [`LITERAL`], then what `inspect` says of the agent on every run.
fn listed() -> String {
    format!("{LITERAL}{}", editor(""))
}

/// What `import --yes` says: the preview's words, then [`LITERAL`] again after `Done.` (M7 §7.8).
fn imported() -> String {
    format!("{}{LITERAL}", listed())
}

/// Where the fake `agent` is (§5.9, §13): at `~/.local/bin/agent`, Cursor's install location,
/// where `detect` runs `agent --version`, or only elsewhere on `PATH`, where it never runs it.
#[derive(Clone, Copy)]
enum Agent {
    LocalBin,
    Elsewhere,
}

/// §5.3's example applied in `~/agents/reviewer` with your CLI config in allowlist mode, then
/// left without `escadre.yaml`, and the fake `agent` where `at` says.
fn applied_elsewhere(at: Agent) -> (Project, Tools) {
    let tools = Tools::new(&[]);
    let p = written_elsewhere_with(&config(), &tools, &[(CLI_CONFIG, ALLOWLIST)]);
    match at {
        Agent::LocalBin => {
            tools.install_local_bin(p.home.path(), "agent");
        }
        Agent::Elsewhere => tools.add("agent"),
    }
    (p, tools)
}

/// `escadre <args>` in `p`, with the fake `agent` where `at` put it on `PATH`.
fn escadre_at(p: &Project, tools: &Tools, at: Agent, args: &[&str]) -> Command {
    let mut cmd = match at {
        Agent::LocalBin => p.escadre_with_local_bin(tools),
        Agent::Elsewhere => p.escadre_with(tools),
    };
    cmd.args(args);
    cmd
}

/// `escadre import --provider cursor --path ~/agents/reviewer <args>`, as `escadre_at` runs it.
fn import(p: &Project, tools: &Tools, at: Agent, args: &[&str]) -> Command {
    let mut cmd = escadre_at(p, tools, at, &["import", "--provider", "cursor", "--path"]);
    cmd.arg(p.home.path().join("agents/reviewer")).args(args);
    cmd
}

/// The import of the workspace §5.3's example wrote, then `plan`, `drift` and `doctor` on the
/// project it gives. `doctor` is the one command here that runs `detect`, and it finds the
/// header's `DOCS_TOKEN` unset where you run `agent` (§3.5).
fn imports_the_workspace_it_wrote(at: Agent) {
    let (p, tools) = applied_elsewhere(at);
    let w = p.home.path().join("agents/reviewer");
    let before = files_under(&w);
    import(&p, &tools, at, &[])
        .assert()
        .code(0)
        .stderr(listed())
        .stdout(format!("{PREVIEW}{HINT}"));
    assert_eq!(
        files_under(p.dir.path()),
        files(&[]),
        "the preview writes nothing"
    );
    import(&p, &tools, at, &["--yes"])
        .assert()
        .code(0)
        .stderr(imported())
        .stdout(format!("{PREVIEW}{IMPORTED}"));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    assert_eq!(p.read("roles/reviewer.md"), EXAMPLE_ROLE);
    assert_eq!(p.read("skills/code-review/SKILL.md"), EXAMPLE_SKILL);
    assert_eq!(files_under(&w), before, "not a byte of the agent changed");
    let checked = format!("{IMPORTED_CHECKED}{}", editor(""));
    escadre_at(&p, &tools, at, &["plan"])
        .assert()
        .code(0)
        .stderr(checked)
        .stdout(NO_CHANGES);
    escadre_at(&p, &tools, at, &["drift"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_DRIFT);
    let version = match at {
        Agent::LocalBin => " 2026.11.06",
        Agent::Elsewhere => "",
    };
    escadre_at(&p, &tools, at, &["doctor"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "\n  ✓ escadre.yaml is valid (1 agent)\n  ! reviewer: cursor may not ask before files.write, web.search when escadre.yaml doesn't list them  escadre.yaml:21:5\n    → list them where cursor can enforce them, or check its behavior after apply\n  ✓ .escadre/state.json is readable (1 agent) and not in use\n  ! DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs  escadre.yaml:12:7\n    → export it where you run agent\n  ✓ cursor{version} on this machine\n  ! reviewer: Cursor's editor loads reviewer's MCP servers but not its rules, so they apply only to the agent command\n    → use reviewer with agent, not in the editor\n\n  All checks passed, 3 warnings.\n"
        ));
    let runs: Vec<String> = tools.runs().into_iter().map(|run| run.args).collect();
    match at {
        Agent::LocalBin => assert_eq!(runs, ["--version"], "doctor ran agent once"),
        Agent::Elsewhere => assert_eq!(runs, Vec::<String>::new(), "never run from elsewhere"),
    }
    tools.assert_only_version();
}

#[test]
fn imports_the_workspace_it_wrote_and_plans_no_changes() {
    imports_the_workspace_it_wrote(Agent::LocalBin);
}

#[test]
fn imports_the_workspace_it_wrote_without_running_an_agent_found_elsewhere_on_path() {
    imports_the_workspace_it_wrote(Agent::Elsewhere);
}

#[test]
fn refuses_a_hand_made_workspace_without_agents_md_and_changes_nothing() {
    let p = empty_project();
    let tools = Tools::new(&["agent"]);
    write_files(
        &p.home.path().join("agents/reviewer"),
        &[(
            ".cursor/cli.json",
            "{\"permissions\": {\"allow\": [], \"deny\": []}}\n",
        )],
    );
    let home = p.home_snapshot();
    let refused = "\n  ✕ reviewer  cursor  ~/agents/reviewer\n      AGENTS.md is missing, and Escadre writes the role there\n        → create it with the agent's instructions\n\n  1 can't be imported\n";
    for args in [&[][..], &["--yes"][..]] {
        import(&p, &tools, Agent::Elsewhere, args)
            .assert()
            .code(0)
            .stderr("")
            .stdout(refused);
    }
    assert_eq!(std::fs::read_dir(p.dir.path()).unwrap().count(), 0);
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    assert_eq!(tools.runs(), [], "Escadre never runs agent");
}

#[test]
fn imports_a_reformatted_workspace_with_its_formatting_update_and_apply_rewrites_it() {
    let (p, tools) = applied_elsewhere(Agent::LocalBin);
    let mcp = p.home.path().join("agents/reviewer/.cursor/mcp.json");
    // The same servers, compact, keys reordered, stdio's `type` left out, no final newline.
    std::fs::write(
        &mcp,
        r#"{"mcpServers":{"github":{"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${env:GITHUB_TOKEN}"},"args":["-y","@modelcontextprotocol/server-github"],"command":"npx"},"docs":{"headers":{"Authorization":"Bearer ${env:DOCS_TOKEN}"},"url":"https://mcp.example.com/mcp"}}}"#,
    )
    .unwrap();
    let preview = PREVIEW.replace(
        "      + tools.docs\n",
        &format!("      + tools.docs\n      ~ .cursor/mcp.json  {REWRITE}\n"),
    );
    import(&p, &tools, Agent::LocalBin, &[])
        .assert()
        .code(0)
        .stderr(listed())
        .stdout(format!("{preview}{HINT}"));
    import(&p, &tools, Agent::LocalBin, &["--yes"])
        .assert()
        .code(0)
        .stderr(imported())
        .stdout(format!(
            "{preview}\n  ✓ reviewer  cursor  imported\n\n  ~ reviewer  .cursor/mcp.json  {REWRITE}\n\n  Done. 1 imported.\n"
        ));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    let checked = format!("{IMPORTED_CHECKED}{}", editor(""));
    let update = "\n  ~ reviewer  cursor  update\n      ~ .cursor/mcp.json\n\n  1 to update\n";
    escadre_at(&p, &tools, Agent::LocalBin, &["plan"])
        .assert()
        .code(0)
        .stderr(checked.clone())
        .stdout(update);
    escadre_at(&p, &tools, Agent::LocalBin, &["drift"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_DRIFT);
    escadre_at(&p, &tools, Agent::LocalBin, &["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(checked.clone())
        .stdout(format!(
            "{update}\n  ✓ reviewer  cursor  updated\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&mcp).unwrap(), MCP);
    escadre_at(&p, &tools, Agent::LocalBin, &["plan"])
        .assert()
        .code(0)
        .stderr(checked)
        .stdout(NO_CHANGES);
    assert_eq!(tools.runs(), [], "Escadre never runs agent");
}

/// DECISIONS 103: with `github.*` denied, `apply` leaves `github` out of `.cursor/mcp.json` and
/// keeps `Mcp(github:*)` in the deny list. Importing that workspace can't bring the deny back
/// without its tool, and dropping it would widen the agent, so the candidate is refused with that
/// one row, in the preview, in `--json` and with `--yes`, and nothing is imported.
#[test]
fn refuses_a_deny_rule_whose_server_mcp_json_leaves_out() {
    let tools = Tools::new(&[]);
    let config = example_config(
        "cursor",
        None,
        &["github", "docs"],
        &[("allow", "web.fetch"), ("deny", "github.*")],
    );
    let p = written_elsewhere_with(&config, &tools, &[(CLI_CONFIG, ALLOWLIST)]);
    let w = p.home.path().join("agents/reviewer");
    let mcp = std::fs::read_to_string(w.join(".cursor/mcp.json")).unwrap();
    assert!(!mcp.contains("\"github\""), "{mcp}");
    assert!(
        std::fs::read_to_string(w.join(".cursor/cli.json"))
            .unwrap()
            .contains("\"Mcp(github:*)\"")
    );
    let before = files_under(&w);
    let home = p.home_snapshot();
    let refused = "\n  ✕ reviewer  cursor  ~/agents/reviewer\n      .cursor/cli.json denies Mcp(github:*), but .cursor/mcp.json has no server github\n        → leave this agent out of Escadre for now\n\n  1 can't be imported\n";
    for args in [&[][..], &["--yes"][..]] {
        import(&p, &tools, Agent::Elsewhere, args)
            .assert()
            .code(0)
            .stderr("")
            .stdout(refused);
    }
    let out = import(&p, &tools, Agent::Elsewhere, &["--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let candidates = document["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1, "{document}");
    assert_eq!(candidates[0]["action"], "blocked", "{document}");
    assert_eq!(
        candidates[0]["reasons"],
        serde_json::json!([{
            "label": ".cursor/cli.json",
            "message": "denies Mcp(github:*), but .cursor/mcp.json has no server github",
            "fix": "leave this agent out of Escadre for now"
        }]),
        "{document}"
    );
    assert!(!p.path("escadre.yaml").exists(), "nothing was imported");
    assert_eq!(files_under(&w), before, "not a byte of the agent changed");
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    assert_eq!(tools.runs(), [], "Escadre never runs agent");
}

/// DECISIONS 99, 100: an env key, header name, server name or server key holding a token after a
/// dot, and a rule holding one, are named by their place only, in the preview, in `--json` and
/// after `--yes`, and never reach `escadre.yaml`.
#[test]
fn hides_a_dotted_name_or_rule_that_looks_like_a_secret() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let hidden = "(it looks like it holds a secret, so it isn't shown)";
    let github = r#""github": {"type": "stdio", "command": "npx"}"#;
    for (servers, deny, row, fix) in [
        (
            format!(r#""github": {{"command": "npx", "env": {{"X.{token}": "debug"}}}}"#),
            String::new(),
            format!(".cursor/mcp.json server github keeps a secret in the file: env {hidden}"),
            "rename that env key, then rerun escadre import",
        ),
        (
            format!(
                r#""docs": {{"url": "https://mcp.example.com/mcp", "headers": {{"X.{token}": "reviewers"}}}}"#
            ),
            String::new(),
            format!(".cursor/mcp.json server docs keeps a secret in the file: header {hidden}"),
            "rename that header, then rerun escadre import",
        ),
        (
            format!(r#""x.{token}": {{"command": "npx"}}"#),
            String::new(),
            format!(".cursor/mcp.json has a server name Escadre can't use {hidden}"),
            "rename it with lowercase letters, digits and dashes (not shell, files or web)",
        ),
        (
            format!(r#""github": {{"command": "npx", "x.{token}": 1}}"#),
            String::new(),
            format!(".cursor/mcp.json holds settings Escadre doesn't manage {hidden}"),
            "remove them, then rerun escadre import",
        ),
        (
            github.to_string(),
            format!(r#""Shell(x.{token})""#),
            ".cursor/cli.json has a rule that looks like it holds a secret, so it isn't shown"
                .to_string(),
            "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now",
        ),
    ] {
        let tools = Tools::new(&[]);
        let p = written_elsewhere_with(&config(), &tools, &[(CLI_CONFIG, ALLOWLIST)]);
        let w = p.home.path().join("agents/reviewer");
        write_files(
            &w,
            &[
                (
                    ".cursor/mcp.json",
                    &format!(r#"{{"mcpServers": {{{servers}}}}}"#),
                ),
                (
                    ".cursor/cli.json",
                    &format!(r#"{{"permissions": {{"allow": [], "deny": [{deny}]}}}}"#),
                ),
            ],
        );
        let mut all = String::new();
        for args in [&[][..], &["--json"], &["--yes"]] {
            let out = import(&p, &tools, Agent::Elsewhere, args).output().unwrap();
            let (stdout, stderr) = (
                String::from_utf8(out.stdout).unwrap(),
                String::from_utf8(out.stderr).unwrap(),
            );
            assert_eq!(
                (out.status.code(), stderr.as_str()),
                (Some(0), ""),
                "{args:?}"
            );
            if args == ["--json"] {
                // `--json` gives the label, the message and the fix apart.
                let (label, message) = row.split_once(' ').unwrap();
                let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
                assert_eq!(
                    document["candidates"][0]["reasons"],
                    serde_json::json!([{"label": label, "message": message, "fix": fix}]),
                    "{document}"
                );
            } else {
                assert_eq!(
                    stdout,
                    format!(
                        "\n  ✕ reviewer  cursor  ~/agents/reviewer\n      {row}\n        → {fix}\n\n  1 can't be imported\n"
                    ),
                    "{args:?}"
                );
            }
            all += &stdout;
        }
        assert!(!p.path("escadre.yaml").exists(), "nothing was imported");
        for part in [token.to_string(), token.to_uppercase()] {
            assert!(!all.contains(&part), "{all}");
        }
        assert_eq!(tools.runs(), [], "Escadre never runs agent");
    }
}
