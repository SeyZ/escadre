//! `provider: opencode` end to end (M8 spec §0, §6, §13): §6.3's example through `validate`,
//! `plan`, `apply`, `drift` and `destroy`, on this machine and through the fake `ssh`, writing
//! nothing outside its workspace and never running `opencode`; then imported back with `--path`.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use assert_cmd::Command;
use common::{
    EXAMPLE_INSTRUCTIONS, EXAMPLE_ROLE, EXAMPLE_SKILL, Fleet, Place, Project, Snapshot, Tools,
    empty_project, example_config, example_project, example_sources, files, files_under,
    import_path, on_one_host, write_files, written_elsewhere,
};

/// §6.3's `opencode.json`.
const OPENCODE_JSON: &str = r#"{
  "$schema": "https://opencode.ai/config.json",
  "default_agent": "reviewer",
  "agent": {
    "reviewer": {
      "description": "Managed by Escadre. Edit escadre.yaml instead. Subagents are turned off, so they can't get around its rules.",
      "mode": "primary",
      "model": "anthropic/claude-sonnet-4-20250514"
    }
  },
  "permission": {
    "bash": "deny",
    "edit": "ask",
    "webfetch": "deny",
    "websearch": "deny",
    "codesearch": "deny",
    "task": "deny",
    "github_*": "ask",
    "github_get_pull_request": "allow",
    "github_add_issue_comment": "ask",
    "docs_*": "ask"
  },
  "mcp": {
    "github": {
      "type": "local",
      "command": [
        "npx",
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "environment": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "{env:GITHUB_TOKEN}"
      }
    },
    "docs": {
      "type": "remote",
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer {env:DOCS_TOKEN}"
      }
    }
  }
}
"#;

const VALID: &str = "\n  ✓ escadre.yaml is valid (1 agent)\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";
const NO_DRIFT: &str = "\n  No drift. Everything matches the last apply.\n";
const MODEL: &str = "anthropic/claude-sonnet-4-20250514";

/// §6.3's example: §2.8's agent keeping both tools, with its model, `files.read` and
/// `github.get_pull_request` allowed, `files.write` and `github.add_issue_comment` asked, and
/// `shell` and both web rights denied.
fn config() -> String {
    example_config(
        "opencode",
        Some(MODEL),
        &["github", "docs"],
        &[
            ("allow", "files.read, github.get_pull_request"),
            ("ask", "files.write, github.add_issue_comment"),
            ("deny", "shell, web.fetch, web.search"),
        ],
    )
}

/// §6.2's files in `W`, with §6.3's bytes.
fn written() -> BTreeMap<String, String> {
    files(&[
        (".opencode/skills/code-review/SKILL.md", EXAMPLE_SKILL),
        ("AGENTS.md", EXAMPLE_INSTRUCTIONS),
        ("opencode.json", OPENCODE_JSON),
    ])
}

/// §13's run of §6.3's example: no diagnostic anywhere, exactly its files, `No changes` and no
/// drift after `apply`, an edit reported and undone, and a `destroy` that leaves `W` empty. The
/// home changes only under `W`.
fn applies_and_destroys(place: &Place) {
    let Place {
        escadre,
        home,
        on,
        label,
        ..
    } = place;
    let w = place.workspace();
    let before = Snapshot::of(home);
    escadre(&["validate"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(VALID);
    let plan = format!(
        "\n  + reviewer  opencode  create{on}\n      + allow  files.read\n      + allow  github.get_pull_request\n      + ask    files.write\n      + ask    github.add_issue_comment\n      + deny   shell\n      + deny   web.fetch\n      + deny   web.search\n\n  1 to create\n"
    );
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(plan.clone());
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "{plan}\n  ✓ reviewer  opencode  created{on}\n\n  Done. 1 created.\n"
        ));
    assert_eq!(files_under(&w), written());
    let applied = Snapshot::of(home);
    before.assert_changed_only_under(&applied, &[&w]);
    // No `opencode` row waits for the first apply, and none fires on this home.
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_CHANGES);
    escadre(&["drift"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_DRIFT);
    // You let the agent run every shell command without asking.
    let json = w.join("opencode.json");
    std::fs::write(
        &json,
        OPENCODE_JSON.replace("\"bash\": \"deny\"", "\"bash\": \"allow\""),
    )
    .unwrap();
    escadre(&["drift"])
        .assert()
        .code(2)
        .stderr("")
        .stdout(format!(
            "\n  ~ reviewer  {label}opencode.json  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n"
        ));
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "\n  ~ reviewer  opencode  update{on}\n      ~ {label}opencode.json  (changed outside Escadre)\n\n  1 to update\n\n  ✓ reviewer  opencode  updated{on}\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&json).unwrap(), OPENCODE_JSON);
    escadre(&["destroy", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "\n  - reviewer  opencode  destroy{on}\n\n  1 to destroy\n\n  ✓ reviewer  opencode  destroyed{on}\n\n  Done. 1 destroyed.\n"
        ));
    // Every file is gone, and `.opencode/` with them (§2.2).
    assert_eq!(std::fs::read_dir(&w).unwrap().count(), 0);
    let destroyed = Snapshot::of(home);
    applied.assert_changed_only_under(&destroyed, &[&w]);
    assert_eq!(before.changed(&destroyed), Vec::<PathBuf>::new());
}

#[test]
fn applies_section_6_3_s_example_and_destroys_it() {
    let p = example_project(&config());
    let tools = Tools::new(&["opencode"]);
    let escadre = |args: &[&str]| {
        let mut cmd = p.escadre_with(&tools);
        cmd.args(args);
        cmd
    };
    applies_and_destroys(&Place::here(&escadre, p.home.path()));
    assert_eq!(tools.runs(), [], "Escadre never runs opencode");
}

#[test]
fn applies_section_6_3_s_example_on_a_host_and_destroys_it() {
    let f = Fleet::new(&on_one_host(&config()));
    example_sources(f.project.dir.path());
    let tools = Tools::new(&[]);
    tools.install(&f.root.path().join("ci-1.internal/bin"), "opencode");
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
    assert_eq!(tools.runs(), [], "Escadre never runs opencode");
}

/// The preview of importing the workspace §6.3's example wrote: the role, skill and both tools
/// come back, with every right that writes a rule (the model too, in `escadre.yaml`). Allowing
/// `files.read` writes nothing, and `github_*` and `docs_*` at `ask` are what an unlisted server
/// gets, so they come back unlisted, which renders the same file.
const PREVIEW: &str = "\n  + reviewer  opencode  ~/agents/reviewer\n      + allow  github.get_pull_request\n      + ask    files.write\n      + ask    github.add_issue_comment\n      + deny   shell\n      + deny   web.fetch\n      + deny   web.search\n      + roles/reviewer.md\n      + skills/code-review/\n      + tools.github\n      + tools.docs\n\n  1 to import\n";
const HINT: &str = "  Run escadre import --yes to bring it under management.\n";
const IMPORTED: &str = "\n  ✓ reviewer  opencode  imported\n\n  Done. 1 imported.\n";
/// The `escadre.yaml` import writes for it.
const IMPORTED_CONFIG: &str = "version: 1\n\ntools:\n  github:\n    command: npx\n    args: [-y, \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n  docs:\n    url: \"https://mcp.example.com/mcp\"\n    headers:\n      Authorization: \"Bearer ${DOCS_TOKEN}\"\n\nagents:\n  reviewer:\n    provider: opencode\n    workspace: ~/agents/reviewer\n    model: anthropic/claude-sonnet-4-20250514\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    tools: [github, docs]\n    rights:\n      allow: [github.get_pull_request]\n      ask: [files.write, github.add_issue_comment]\n      deny: [shell, web.fetch, web.search]\n";
/// What `list` warns of the kept literal args (DECISIONS 74): once in the preview, and again
/// after `Done.` with `--yes` (M7 §7.8).
const LITERAL: &str = "  ! reviewer: tools.github.args stays as text in escadre.yaml\n    → make it a variable if it's a secret\n";
const REWRITE: &str = "(Escadre will rewrite its formatting on the next apply)";

/// `escadre import --provider opencode --path ~/agents/reviewer <args>`.
fn import(p: &Project, tools: &Tools, args: &[&str]) -> Command {
    import_path(p, tools, "opencode", args)
}

/// §6.3's example applied in `~/agents/reviewer`, then left without `escadre.yaml`, with the
/// fake `opencode` on `PATH`.
fn applied_elsewhere() -> (Project, Tools) {
    let tools = Tools::new(&["opencode"]);
    let p = written_elsewhere(&config(), &tools);
    (p, tools)
}

/// `escadre <args>` in `p`, with the fake `opencode` on `PATH`.
fn escadre(p: &Project, tools: &Tools, args: &[&str]) -> Command {
    let mut cmd = p.escadre_with(tools);
    cmd.args(args);
    cmd
}

#[test]
fn imports_the_workspace_it_wrote_and_plans_no_changes() {
    let (p, tools) = applied_elsewhere();
    let w = p.home.path().join("agents/reviewer");
    let before = files_under(&w);
    import(&p, &tools, &[])
        .assert()
        .code(0)
        .stderr(LITERAL)
        .stdout(format!("{PREVIEW}{HINT}"));
    assert_eq!(
        files_under(p.dir.path()),
        files(&[]),
        "the preview writes nothing"
    );
    import(&p, &tools, &["--yes"])
        .assert()
        .code(0)
        .stderr(format!("{LITERAL}{LITERAL}"))
        .stdout(format!("{PREVIEW}{IMPORTED}"));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    assert_eq!(p.read("roles/reviewer.md"), EXAMPLE_ROLE);
    assert_eq!(p.read("skills/code-review/SKILL.md"), EXAMPLE_SKILL);
    assert_eq!(files_under(&w), before, "not a byte of the agent changed");
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_CHANGES);
    escadre(&p, &tools, &["drift"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_DRIFT);
    // `doctor` is the one command here that runs `detect`, and it finds the header's
    // `DOCS_TOKEN` unset where you run `opencode` (§3.5).
    escadre(&p, &tools, &["doctor"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n  ✓ .escadre/state.json is readable (1 agent) and not in use\n  ! DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs  escadre.yaml:12:7\n    → export it where you run opencode\n  ✓ opencode 1.1.53 on this machine\n  ✓ 1 agent checked where it runs, nothing to report\n\n  All checks passed, 1 warning.\n");
    let runs: Vec<String> = tools.runs().into_iter().map(|run| run.args).collect();
    assert_eq!(runs, ["--version"], "doctor ran opencode once");
    tools.assert_only_version();
}

#[test]
fn refuses_a_hand_made_workspace_without_agents_md_and_changes_nothing() {
    let p = empty_project();
    let tools = Tools::new(&["opencode"]);
    // A primary agent described as Escadre describes it, so only the missing `AGENTS.md` blocks.
    write_files(
        &p.home.path().join("agents/reviewer"),
        &[(
            "opencode.json",
            "{\"$schema\": \"https://opencode.ai/config.json\", \"default_agent\": \"reviewer\", \"agent\": {\"reviewer\": {\"description\": \"Managed by Escadre. Edit escadre.yaml instead.\", \"mode\": \"primary\"}}}\n",
        )],
    );
    let home = p.home_snapshot();
    let refused = "\n  ✕ reviewer  opencode  ~/agents/reviewer\n      AGENTS.md is missing, and Escadre writes the role there\n        → create it with the agent's instructions\n\n  1 can't be imported\n";
    for args in [&[][..], &["--yes"][..]] {
        import(&p, &tools, args)
            .assert()
            .code(0)
            .stderr("")
            .stdout(refused);
    }
    assert_eq!(std::fs::read_dir(p.dir.path()).unwrap().count(), 0);
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    assert_eq!(tools.runs(), [], "Escadre never runs opencode");
}

#[test]
fn imports_a_reformatted_workspace_with_its_formatting_update_and_apply_rewrites_it() {
    let (p, tools) = applied_elsewhere();
    let json = p.home.path().join("agents/reviewer/opencode.json");
    // The same settings, compact, keys reordered, no final newline. Servers and rules keep
    // their order, since the rules' order decides which one applies.
    std::fs::write(
        &json,
        r#"{"mcp":{"github":{"environment":{"GITHUB_PERSONAL_ACCESS_TOKEN":"{env:GITHUB_TOKEN}"},"command":["npx","-y","@modelcontextprotocol/server-github"],"type":"local"},"docs":{"headers":{"Authorization":"Bearer {env:DOCS_TOKEN}"},"url":"https://mcp.example.com/mcp","type":"remote"}},"permission":{"bash":"deny","edit":"ask","webfetch":"deny","websearch":"deny","codesearch":"deny","task":"deny","github_*":"ask","github_get_pull_request":"allow","github_add_issue_comment":"ask","docs_*":"ask"},"agent":{"reviewer":{"model":"anthropic/claude-sonnet-4-20250514","mode":"primary","description":"Managed by Escadre. Edit escadre.yaml instead. Subagents are turned off, so they can't get around its rules."}},"default_agent":"reviewer","$schema":"https://opencode.ai/config.json"}"#,
    )
    .unwrap();
    let preview = PREVIEW.replace(
        "      + tools.docs\n",
        &format!("      + tools.docs\n      ~ opencode.json  {REWRITE}\n"),
    );
    import(&p, &tools, &[])
        .assert()
        .code(0)
        .stderr(LITERAL)
        .stdout(format!("{preview}{HINT}"));
    import(&p, &tools, &["--yes"])
        .assert()
        .code(0)
        .stderr(format!("{LITERAL}{LITERAL}"))
        .stdout(format!(
            "{preview}\n  ✓ reviewer  opencode  imported\n\n  ~ reviewer  opencode.json  {REWRITE}\n\n  Done. 1 imported.\n"
        ));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    let update = "\n  ~ reviewer  opencode  update\n      ~ opencode.json\n\n  1 to update\n";
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(update);
    escadre(&p, &tools, &["drift"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_DRIFT);
    escadre(&p, &tools, &["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "{update}\n  ✓ reviewer  opencode  updated\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&json).unwrap(), OPENCODE_JSON);
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_CHANGES);
    assert_eq!(tools.runs(), [], "Escadre never runs opencode");
}

/// DECISIONS 103: with `github.*` denied and none of its tools allowed or asked, `apply` leaves
/// `github` out of `mcp` and keeps `"github_*": "deny"` (§6.4). Importing that workspace can't
/// bring the deny back without its tool, and dropping it would widen the agent, so the candidate
/// is refused with that one row, in the preview, in `--json` and with `--yes`, and nothing is
/// imported.
#[test]
fn refuses_a_deny_rule_for_a_server_mcp_leaves_out() {
    let tools = Tools::new(&[]);
    let config = example_config(
        "opencode",
        None,
        &["github", "docs"],
        &[("deny", "github.*")],
    );
    let p = written_elsewhere(&config, &tools);
    let w = p.home.path().join("agents/reviewer");
    let json = std::fs::read_to_string(w.join("opencode.json")).unwrap();
    assert!(!json.contains("\"github\": {"), "{json}");
    assert!(json.contains("\"github_*\": \"deny\""), "{json}");
    let before = files_under(&w);
    let home = p.home_snapshot();
    let refused = "\n  ✕ reviewer  opencode  ~/agents/reviewer\n      opencode.json denies github_*, but mcp defines no server github\n        → leave this agent out of Escadre for now\n\n  1 can't be imported\n";
    for args in [&[][..], &["--yes"][..]] {
        import(&p, &tools, args)
            .assert()
            .code(0)
            .stderr("")
            .stdout(refused);
    }
    let out = import(&p, &tools, &["--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let candidates = document["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1, "{document}");
    assert_eq!(candidates[0]["action"], "blocked", "{document}");
    assert_eq!(
        candidates[0]["reasons"],
        serde_json::json!([{
            "label": "opencode.json",
            "message": "denies github_*, but mcp defines no server github",
            "fix": "leave this agent out of Escadre for now"
        }]),
        "{document}"
    );
    assert!(!p.path("escadre.yaml").exists(), "nothing was imported");
    assert_eq!(files_under(&w), before, "not a byte of the agent changed");
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    assert_eq!(tools.runs(), [], "Escadre never runs opencode");
}

/// DECISIONS 99, 100, 106: a top-level key, an env key, a header name, a server name or a server
/// key holding a token after a dot or an underscore, and a rule holding one, are named by their
/// place only, in the preview, in `--json` and after `--yes`, and never reach `escadre.yaml`.
#[test]
fn hides_a_dotted_or_underscored_name_or_rule_that_looks_like_a_secret() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let hidden = "(it looks like it holds a secret, so it isn't shown)";
    for (from, to, row) in [
        (
            "\"default_agent\"",
            format!("\"x.{token}\": 1,\n  \"default_agent\""),
            format!("opencode.json holds settings Escadre doesn't manage {hidden}"),
        ),
        (
            "\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"{env:GITHUB_TOKEN}\"",
            format!("\"X.{token}\": \"debug\""),
            format!("opencode.json server github keeps a secret in the file: environment {hidden}"),
        ),
        (
            "\"Authorization\": \"Bearer {env:DOCS_TOKEN}\"",
            format!("\"X_{token}\": \"reviewers\""),
            format!("opencode.json server docs keeps a secret in the file: header {hidden}"),
        ),
        (
            "\"docs\": {",
            format!(
                "\"x.{token}\": {{\"type\": \"local\", \"command\": [\"npx\"]}},\n    \"docs\": {{"
            ),
            format!("opencode.json has a server name Escadre can't use {hidden}"),
        ),
        (
            "\"type\": \"remote\",",
            format!("\"type\": \"remote\",\n      \"x_{token}\": 1,"),
            format!("opencode.json server docs uses settings Escadre doesn't manage {hidden}"),
        ),
        (
            "\"github_get_pull_request\": \"allow\"",
            format!("\"github_{token}\": \"allow\""),
            "opencode.json has a rule that looks like it holds a secret, so it isn't shown"
                .to_string(),
        ),
        (
            "\"github_add_issue_comment\": \"ask\"",
            format!("\"github_x.{token}\": \"deny\""),
            "opencode.json has a rule that looks like it holds a secret, so it isn't shown"
                .to_string(),
        ),
    ] {
        let tools = Tools::new(&[]);
        let p = written_elsewhere(&config(), &tools);
        let w = p.home.path().join("agents/reviewer");
        assert!(OPENCODE_JSON.contains(from), "{from}");
        write_files(&w, &[("opencode.json", &OPENCODE_JSON.replace(from, &to))]);
        let (label, message) = row.split_once(' ').unwrap();
        let mut all = String::new();
        for args in [&[][..], &["--json"], &["--yes"]] {
            let out = import(&p, &tools, args).output().unwrap();
            assert_eq!(out.status.code(), Some(0), "{args:?}");
            let stdout = String::from_utf8(out.stdout).unwrap();
            let stderr = String::from_utf8(out.stderr).unwrap();
            assert_eq!(stderr, "", "{args:?}: {row}");
            if args == ["--json"] {
                // `--json` gives the label and the message apart.
                let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
                let candidates = document["candidates"].as_array().unwrap();
                assert_eq!(candidates.len(), 1, "{document}");
                assert_eq!(candidates[0]["action"], "blocked", "{document}");
                assert!(
                    candidates[0]["reasons"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .any(|r| r["label"] == label && r["message"] == message),
                    "{document}"
                );
            } else {
                assert!(
                    stdout.starts_with("\n  ✕ reviewer  opencode  ~/agents/reviewer\n"),
                    "{stdout}"
                );
                assert!(stdout.contains(&format!("      {row}\n")), "{stdout}");
                assert!(stdout.ends_with("\n  1 can't be imported\n"), "{stdout}");
            }
            all += &stdout;
            all += &stderr;
        }
        assert!(!p.path("escadre.yaml").exists(), "nothing was imported");
        for part in [token.to_string(), token.to_uppercase()] {
            assert!(!all.contains(&part), "{all}");
        }
        assert_eq!(tools.runs(), [], "Escadre never runs opencode");
    }
}
