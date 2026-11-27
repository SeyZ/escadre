//! `provider: pi` end to end (M8 spec §0, §7, §13): §7.3's example through `validate`, `plan`,
//! `apply`, `drift` and `destroy`, on this machine and through the fake `ssh`, writing nothing
//! outside its workspace and never running `pi`; then imported back with `--path`.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use assert_cmd::Command;
use common::{
    EXAMPLE_INSTRUCTIONS, EXAMPLE_ROLE, EXAMPLE_SKILL, Fleet, Place, Project, Snapshot, Tools,
    empty_project, example_config, example_project, example_sources, files, files_under,
    import_path, on_one_host, write_files, written_elsewhere,
};

/// §7.3's `.pi/settings.json`.
const SETTINGS: &str = r#"{
  "defaultProvider": "anthropic",
  "defaultModel": "claude-opus-4-6",
  "defaultTools": [
    "+bash",
    "+read",
    "+edit",
    "+write"
  ]
}
"#;

/// §7.3's `.pi/mcp.json`.
const MCP: &str = r#"{
  "mcpServers": {
    "github": {
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {
        "GITHUB_PERSONAL_ACCESS_TOKEN": "${GITHUB_TOKEN}"
      },
      "toolExposure": {
        "merge_pull_request": "hidden"
      }
    },
    "docs": {
      "url": "https://mcp.example.com/mcp",
      "headers": {
        "Authorization": "Bearer ${DOCS_TOKEN}"
      }
    }
  }
}
"#;

/// What `validate` prints for §7.3's example: `pi/experimental` twice, for the model selection
/// and for the variable after `Bearer` in `docs`'s header.
const CHECKED: &str = "  ! reviewer: Escadre's pi support for model selection through defaultProvider and defaultModel is experimental  escadre.yaml:15:5
    → check the model pi shows after apply
  ! reviewer: Escadre's pi support for a variable after Bearer in a header (tools.docs.headers.Authorization) is experimental  escadre.yaml:10:7
    → check that the server accepts reviewer's calls after apply
";
const VALID: &str = "\n  ✓ escadre.yaml is valid (1 agent)\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";
const NO_DRIFT: &str = "\n  No drift. Everything matches the last apply.\n";
const MODEL: &str = "anthropic/claude-opus-4-6";

/// §7.3's example: §2.8's agent keeping both tools, with its model, `files.read`, `files.write`,
/// `shell`, `github.*` and `docs.*` allowed, and `github.merge_pull_request` denied.
fn config() -> String {
    example_config(
        "pi",
        Some(MODEL),
        &["github", "docs"],
        &[
            ("allow", "files.read, files.write, shell, github.*, docs.*"),
            ("deny", "github.merge_pull_request"),
        ],
    )
}

/// What `inspect` adds while state has no record of the agent (§7.8): Escadre writes under `.pi`,
/// which Pi loads only once you trust `W`. `host` is empty here, or ` on <host>`.
fn needs_trust(host: &str) -> String {
    format!(
        "  ! reviewer{host}: pi loads reviewer's .pi settings, tools and skills only after you trust ~/agents/reviewer, and pi -p skips them until then\n    → after apply, run pi in ~/agents/reviewer once and trust the project\n"
    )
}

/// §7.2's files in `W`, with §7.3's bytes.
fn written() -> BTreeMap<String, String> {
    files(&[
        (".pi/mcp.json", MCP),
        (".pi/settings.json", SETTINGS),
        (".pi/skills/code-review/SKILL.md", EXAMPLE_SKILL),
        ("AGENTS.md", EXAMPLE_INSTRUCTIONS),
    ])
}

/// §13's run of §7.3's example: exactly its diagnostics and files, `No changes` and no drift
/// after `apply`, an edit reported and undone, and a `destroy` that leaves `W` empty. The home
/// changes only under `W`.
fn applies_and_destroys(place: &Place) {
    let Place {
        escadre,
        home,
        on,
        host,
        label,
    } = place;
    let w = place.workspace();
    let before = Snapshot::of(home);
    escadre(&["validate"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(VALID);
    let first = format!("{CHECKED}{}", needs_trust(host));
    let plan = format!(
        "\n  + reviewer  pi  create{on}\n      + allow  files.read\n      + allow  files.write\n      + allow  shell\n      + allow  github.*\n      + allow  docs.*\n      + deny   github.merge_pull_request\n\n  1 to create\n"
    );
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(first.clone())
        .stdout(plan.clone());
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(first)
        .stdout(format!(
            "{plan}\n  ✓ reviewer  pi  created{on}\n\n  Done. 1 created.\n"
        ));
    assert_eq!(files_under(&w), written());
    let applied = Snapshot::of(home);
    before.assert_changed_only_under(&applied, &[&w]);
    // Trusting `W` only concerns the first apply.
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(NO_CHANGES);
    escadre(&["drift"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(NO_DRIFT);
    // You let the agent merge pull requests.
    let mcp = w.join(".pi/mcp.json");
    std::fs::write(
        &mcp,
        MCP.replace(
            "\"merge_pull_request\": \"hidden\"",
            "\"merge_pull_request\": \"codemode\"",
        ),
    )
    .unwrap();
    escadre(&["drift"])
        .assert()
        .code(2)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  ~ reviewer  {label}.pi/mcp.json  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n"
        ));
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  ~ reviewer  pi  update{on}\n      ~ {label}.pi/mcp.json  (changed outside Escadre)\n\n  1 to update\n\n  ✓ reviewer  pi  updated{on}\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&mcp).unwrap(), MCP);
    escadre(&["destroy", "--yes"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  - reviewer  pi  destroy{on}\n\n  1 to destroy\n\n  ✓ reviewer  pi  destroyed{on}\n\n  Done. 1 destroyed.\n"
        ));
    // Every file is gone, and `.pi/` with them (§2.2).
    assert_eq!(std::fs::read_dir(&w).unwrap().count(), 0);
    let destroyed = Snapshot::of(home);
    applied.assert_changed_only_under(&destroyed, &[&w]);
    assert_eq!(before.changed(&destroyed), Vec::<PathBuf>::new());
}

#[test]
fn applies_section_7_3_s_example_and_destroys_it() {
    let p = example_project(&config());
    let tools = Tools::new(&["pi"]);
    let escadre = |args: &[&str]| {
        let mut cmd = p.escadre_with(&tools);
        cmd.args(args);
        cmd
    };
    applies_and_destroys(&Place::here(&escadre, p.home.path()));
    assert_eq!(tools.runs(), [], "Escadre never runs pi");
}

#[test]
fn applies_section_7_3_s_example_on_a_host_and_destroys_it() {
    let f = Fleet::new(&on_one_host(&config()));
    example_sources(f.project.dir.path());
    let tools = Tools::new(&[]);
    tools.install(&f.root.path().join("ci-1.internal/bin"), "pi");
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
    assert_eq!(tools.runs(), [], "Escadre never runs pi");
}

/// The preview of importing the workspace §7.3's example wrote: the role, skill and both tools
/// come back, with every right, the built-ins in `defaultTools` order.
const PREVIEW: &str = "\n  + reviewer  pi  ~/agents/reviewer\n      + allow  shell\n      + allow  files.read\n      + allow  files.write\n      + allow  github.*\n      + allow  docs.*\n      + deny   github.merge_pull_request\n      + roles/reviewer.md\n      + skills/code-review/\n      + tools.github\n      + tools.docs\n\n  1 to import\n";
const HINT: &str = "  Run escadre import --yes to bring it under management.\n";
const IMPORTED: &str = "\n  ✓ reviewer  pi  imported\n\n  Done. 1 imported.\n";
/// The `escadre.yaml` import writes for it.
const IMPORTED_CONFIG: &str = "version: 1\n\ntools:\n  github:\n    command: npx\n    args: [-y, \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n  docs:\n    url: \"https://mcp.example.com/mcp\"\n    headers:\n      Authorization: \"Bearer ${DOCS_TOKEN}\"\n\nagents:\n  reviewer:\n    provider: pi\n    workspace: ~/agents/reviewer\n    model: anthropic/claude-opus-4-6\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    tools: [github, docs]\n    rights:\n      allow: [shell, files.read, files.write, \"github.*\", \"docs.*\"]\n      deny: [github.merge_pull_request]\n";
/// What `check` says of the imported agent: the same two warnings, at its lines.
const IMPORTED_CHECKED: &str = "  ! reviewer: Escadre's pi support for model selection through defaultProvider and defaultModel is experimental  escadre.yaml:18:5
    → check the model pi shows after apply
  ! reviewer: Escadre's pi support for a variable after Bearer in a header (tools.docs.headers.Authorization) is experimental  escadre.yaml:12:7
    → check that the server accepts reviewer's calls after apply
";
const REWRITE: &str = "(Escadre will rewrite its formatting on the next apply)";
/// What `list` warns of the kept literal args (DECISIONS 74): once in the preview, and again
/// after `Done.` with `--yes` (M7 §7.8).
const LITERAL: &str = "  ! reviewer: tools.github.args stays as text in escadre.yaml\n    → make it a variable if it's a secret\n";

/// `escadre import --provider pi --path ~/agents/reviewer <args>`.
fn import(p: &Project, tools: &Tools, args: &[&str]) -> Command {
    import_path(p, tools, "pi", args)
}

/// §7.3's example applied in `~/agents/reviewer`, then left without `escadre.yaml`, with the fake
/// `pi` on `PATH`.
fn applied_elsewhere() -> (Project, Tools) {
    let tools = Tools::new(&["pi"]);
    let p = written_elsewhere(&config(), &tools);
    (p, tools)
}

/// `escadre <args>` in `p`, with the fake `pi` on `PATH`.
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
        .stderr(format!("{LITERAL}{}", needs_trust("")))
        .stdout(format!("{PREVIEW}{HINT}"));
    assert_eq!(
        files_under(p.dir.path()),
        files(&[]),
        "the preview writes nothing"
    );
    import(&p, &tools, &["--yes"])
        .assert()
        .code(0)
        .stderr(format!("{LITERAL}{}{LITERAL}", needs_trust("")))
        .stdout(format!("{PREVIEW}{IMPORTED}"));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    assert_eq!(p.read("roles/reviewer.md"), EXAMPLE_ROLE);
    assert_eq!(p.read("skills/code-review/SKILL.md"), EXAMPLE_SKILL);
    assert_eq!(files_under(&w), before, "not a byte of the agent changed");
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_CHANGES);
    escadre(&p, &tools, &["drift"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_DRIFT);
    // `doctor` is the one command here that runs `detect`, and it finds the header's
    // `DOCS_TOKEN` unset where you run `pi` (§3.5).
    escadre(&p, &tools, &["doctor"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n  ! reviewer: Escadre's pi support for model selection through defaultProvider and defaultModel is experimental  escadre.yaml:18:5\n    → check the model pi shows after apply\n  ! reviewer: Escadre's pi support for a variable after Bearer in a header (tools.docs.headers.Authorization) is experimental  escadre.yaml:12:7\n    → check that the server accepts reviewer's calls after apply\n  ✓ .escadre/state.json is readable (1 agent) and not in use\n  ! DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs  escadre.yaml:12:7\n    → export it where you run pi\n  ✓ pi 1.5.1 on this machine\n  ✓ 1 agent checked where it runs, nothing to report\n\n  All checks passed, 3 warnings.\n");
    let runs: Vec<String> = tools.runs().into_iter().map(|run| run.args).collect();
    assert_eq!(runs, ["--version"], "doctor ran pi once");
    tools.assert_only_version();
}

#[test]
fn refuses_a_hand_made_workspace_without_agents_md_and_changes_nothing() {
    let p = empty_project();
    let tools = Tools::new(&["pi"]);
    // Shell commands and edits allowed, so only the missing `AGENTS.md` blocks.
    write_files(
        &p.home.path().join("agents/reviewer"),
        &[(
            ".pi/settings.json",
            "{\"defaultTools\": [\"+bash\", \"+edit\", \"+write\"]}\n",
        )],
    );
    let home = p.home_snapshot();
    let refused = "\n  ✕ reviewer  pi  ~/agents/reviewer\n      AGENTS.md is missing, and Escadre writes the role there\n        → create it with the agent's instructions\n\n  1 can't be imported\n";
    for args in [&[][..], &["--yes"][..]] {
        import(&p, &tools, args)
            .assert()
            .code(0)
            .stderr("")
            .stdout(refused);
    }
    assert_eq!(std::fs::read_dir(p.dir.path()).unwrap().count(), 0);
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    assert_eq!(tools.runs(), [], "Escadre never runs pi");
}

#[test]
fn imports_a_reformatted_workspace_with_its_formatting_update_and_apply_rewrites_it() {
    let (p, tools) = applied_elsewhere();
    let mcp = p.home.path().join("agents/reviewer/.pi/mcp.json");
    // The same servers, compact, keys reordered, no final newline. Servers keep their order,
    // which is the imported tools' order.
    std::fs::write(
        &mcp,
        r#"{"mcpServers":{"github":{"toolExposure":{"merge_pull_request":"hidden"},"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"},"args":["-y","@modelcontextprotocol/server-github"],"command":"npx"},"docs":{"headers":{"Authorization":"Bearer ${DOCS_TOKEN}"},"url":"https://mcp.example.com/mcp"}}}"#,
    )
    .unwrap();
    let preview = PREVIEW.replace(
        "      + tools.docs\n",
        &format!("      + tools.docs\n      ~ .pi/mcp.json  {REWRITE}\n"),
    );
    import(&p, &tools, &[])
        .assert()
        .code(0)
        .stderr(format!("{LITERAL}{}", needs_trust("")))
        .stdout(format!("{preview}{HINT}"));
    import(&p, &tools, &["--yes"])
        .assert()
        .code(0)
        .stderr(format!("{LITERAL}{}{LITERAL}", needs_trust("")))
        .stdout(format!(
            "{preview}\n  ✓ reviewer  pi  imported\n\n  ~ reviewer  .pi/mcp.json  {REWRITE}\n\n  Done. 1 imported.\n"
        ));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    let update = "\n  ~ reviewer  pi  update\n      ~ .pi/mcp.json\n\n  1 to update\n";
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(update);
    escadre(&p, &tools, &["drift"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_DRIFT);
    escadre(&p, &tools, &["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(format!(
            "{update}\n  ✓ reviewer  pi  updated\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&mcp).unwrap(), MCP);
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_CHANGES);
    assert_eq!(tools.runs(), [], "Escadre never runs pi");
}

/// What `import --json` says of a candidate it blocks: exactly one, `blocked`.
fn blocked_reasons(out: &std::process::Output) -> serde_json::Value {
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let candidates = document["candidates"].as_array().unwrap();
    assert_eq!(candidates.len(), 1, "{document}");
    assert_eq!(candidates[0]["action"], "blocked", "{document}");
    candidates[0]["reasons"].clone()
}

/// DECISIONS 111: `+` entries Escadre doesn't write, and a `defaultProvider` holding a `/`, would
/// change what the agent runs if import dropped or split them, so the candidate is refused with
/// that one row, in the preview, in `--json` and with `--yes`, and nothing is imported.
#[test]
fn refuses_tools_it_doesn_t_write_and_a_provider_holding_a_slash() {
    for (from, to, message, fix) in [
        (
            "\"+write\"\n",
            "\"+write\",\n    \"+grep\",\n    \"+find\"\n",
            "turns on tools Escadre doesn't write (+grep, +find)",
            "remove them, then rerun escadre import",
        ),
        (
            "\"defaultProvider\": \"anthropic\"",
            "\"defaultProvider\": \"openrouter/anthropic\"",
            "has a defaultProvider with a / in it, and Escadre splits a model at its first /",
            "leave this agent out of Escadre for now",
        ),
    ] {
        let tools = Tools::new(&["pi"]);
        let p = written_elsewhere(&config(), &tools);
        let w = p.home.path().join("agents/reviewer");
        assert!(SETTINGS.contains(from), "{from}");
        write_files(&w, &[(".pi/settings.json", &SETTINGS.replace(from, to))]);
        let before = files_under(&w);
        let home = p.home_snapshot();
        let refused = format!(
            "\n  ✕ reviewer  pi  ~/agents/reviewer\n      .pi/settings.json {message}\n        → {fix}\n\n  1 can't be imported\n"
        );
        for args in [&[][..], &["--yes"][..]] {
            import(&p, &tools, args)
                .assert()
                .code(0)
                .stderr("")
                .stdout(refused.clone());
        }
        let out = import(&p, &tools, &["--json"]).output().unwrap();
        assert_eq!(
            blocked_reasons(&out),
            serde_json::json!([{ "label": ".pi/settings.json", "message": message, "fix": fix }])
        );
        assert!(!p.path("escadre.yaml").exists(), "nothing was imported");
        assert_eq!(files_under(&w), before, "not a byte of the agent changed");
        assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
        assert_eq!(tools.runs(), [], "Escadre never runs pi");
    }
}

/// DECISIONS 99, 100, 106: a settings key, a tool list entry, an env key, a header name, a server
/// name, a server key and a tool name holding a token after a dot or an underscore are named by
/// their place only, in the preview, in `--json` and after `--yes`, and never reach
/// `escadre.yaml`.
#[test]
fn hides_a_dotted_or_underscored_name_or_entry_that_looks_like_a_secret() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let hidden = "(it looks like it holds a secret, so it isn't shown)";
    for (file, original, from, to, row) in [
        (
            ".pi/settings.json",
            SETTINGS,
            "\"defaultProvider\"",
            format!("\"x.{token}\": 1,\n  \"defaultProvider\""),
            format!(".pi/settings.json holds settings Escadre doesn't manage {hidden}"),
        ),
        (
            ".pi/settings.json",
            SETTINGS,
            "\"+write\"\n",
            format!("\"+write\",\n    \"+x.{token}\"\n"),
            format!(".pi/settings.json turns on tools Escadre doesn't write {hidden}"),
        ),
        (
            ".pi/settings.json",
            SETTINGS,
            "\"+write\"\n",
            format!("\"+write\",\n    \"-x_{token}\"\n"),
            format!(
                ".pi/settings.json turns off a tool, and Escadre can't deny tools on pi {hidden}"
            ),
        ),
        (
            ".pi/mcp.json",
            MCP,
            "\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${GITHUB_TOKEN}\"",
            format!("\"X.{token}\": \"debug\""),
            format!(".pi/mcp.json server github keeps a secret in the file: env {hidden}"),
        ),
        (
            ".pi/mcp.json",
            MCP,
            "\"Authorization\": \"Bearer ${DOCS_TOKEN}\"",
            format!("\"X_{token}\": \"reviewers\""),
            format!(".pi/mcp.json server docs keeps a secret in the file: header {hidden}"),
        ),
        (
            ".pi/mcp.json",
            MCP,
            "\"docs\": {",
            format!("\"x_{token}\": {{\"command\": \"npx\"}},\n    \"docs\": {{"),
            format!(".pi/mcp.json has a server name Escadre can't use {hidden}"),
        ),
        (
            ".pi/mcp.json",
            MCP,
            "\"url\": \"https://mcp.example.com/mcp\",",
            format!("\"url\": \"https://mcp.example.com/mcp\",\n      \"x.{token}\": 1,"),
            format!(".pi/mcp.json server docs uses settings Escadre doesn't manage {hidden}"),
        ),
        (
            ".pi/mcp.json",
            MCP,
            "\"merge_pull_request\": \"hidden\"",
            format!("\"x_{token}\": \"hidden\""),
            ".pi/mcp.json has a rule that looks like it holds a secret, so it isn't shown"
                .to_string(),
        ),
    ] {
        blocks_and_hides(file, original, from, &to, &row, token);
    }
}

/// DECISIONS 121: a token in a command, an argument or a url's path is a row, in the preview,
/// in `--json` and after `--yes`, and never reaches `escadre.yaml`.
#[test]
fn blocks_a_token_in_a_command_an_argument_or_a_url_path() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    for (from, to, row) in [
        (
            "\"command\": \"npx\"",
            format!("\"command\": \"/opt/x-{token}/npx\""),
            ".pi/mcp.json server github keeps a secret in its command",
        ),
        (
            "\"-y\"",
            format!("\"--opt=x.{token}\""),
            ".pi/mcp.json server github keeps a secret in its args: an argument",
        ),
        (
            "\"url\": \"https://mcp.example.com/mcp\"",
            format!("\"url\": \"https://mcp.example.com/{token}/mcp\""),
            ".pi/mcp.json server docs has a credential in its url",
        ),
    ] {
        blocks_and_hides(".pi/mcp.json", MCP, from, &to, row, token);
    }
}

/// Imports `file` holding `original` with `from` replaced by `to`: blocked by `row` (`<label>
/// <message>`) in the preview, in `--json` and after `--yes`, with `token` nowhere in the
/// output, no `escadre.yaml`, and nothing of the agent or the home changed.
fn blocks_and_hides(file: &str, original: &str, from: &str, to: &str, row: &str, token: &str) {
    let tools = Tools::new(&["pi"]);
    let p = written_elsewhere(&config(), &tools);
    let w = p.home.path().join("agents/reviewer");
    assert!(original.contains(from), "{from}");
    write_files(&w, &[(file, &original.replace(from, to))]);
    let before = files_under(&w);
    let home = p.home_snapshot();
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
                stdout.starts_with("\n  ✕ reviewer  pi  ~/agents/reviewer\n"),
                "{stdout}"
            );
            assert!(stdout.contains(&format!("      {row}\n")), "{stdout}");
            assert!(stdout.ends_with("\n  1 can't be imported\n"), "{stdout}");
        }
        all += &stdout;
        all += &stderr;
    }
    assert!(!p.path("escadre.yaml").exists(), "nothing was imported");
    assert_eq!(files_under(&w), before, "not a byte of the agent changed");
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    for part in [token.to_string(), token.to_uppercase()] {
        assert!(!all.contains(&part), "{all}");
    }
    assert_eq!(tools.runs(), [], "Escadre never runs pi");
}
