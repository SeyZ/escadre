//! `provider: gemini-cli` end to end (M8 spec §0, §4, §13): §4.3's example through `validate`,
//! `plan`, `apply`, `drift` and `destroy`, on this machine and through the fake `ssh`, writing
//! nothing outside its workspace and never running `gemini`; then imported back with `--path`.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use assert_cmd::Command;
use common::{
    EXAMPLE_INSTRUCTIONS, EXAMPLE_ROLE, EXAMPLE_SKILL, Fleet, Place, Project, Snapshot, Tools,
    empty_project, example_config, example_project, example_sources, files, files_under,
    import_path, on_one_host, written_elsewhere,
};

/// §4.3's `.gemini/settings.json`.
const SETTINGS: &str = r#"{
  "general": {
    "defaultApprovalMode": "default"
  },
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
      "excludeTools": [
        "merge_pull_request"
      ]
    }
  }
}
"#;

/// What `validate` prints for §4.3's example: allowing `files.read` is experimental, the
/// unlisted rights get `default` mode, unverified, and shell commands get around the `ask`.
const CHECKED: &str = "  ! reviewer: Escadre's gemini-cli support for allowing files.read, which relies on Gemini CLI's built-in policy, is experimental  escadre.yaml:20:7
    → check that reviewer reads files without asking after apply, or remove files.read from allow
  ! reviewer: gemini-cli may not ask before shell, web.fetch, web.search, github.* when escadre.yaml doesn't list them  escadre.yaml:19:5
    → list them where gemini-cli can enforce them, or check its behavior after apply
  ! reviewer: reviewer can get around its files.write rules through shell commands, which run without asking  escadre.yaml:19:5
    → move reviewer to a provider that can deny shell or ask before it
";
const VALID: &str = "\n  ✓ escadre.yaml is valid (1 agent)\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";
const NO_DRIFT: &str = "\n  No drift. Everything matches the last apply.\n";

/// §4.3's example: §2.8's agent keeping `github`, with `files.read` allowed, `files.write` asked
/// and `github.merge_pull_request` denied.
fn config() -> String {
    example_config(
        "gemini-cli",
        None,
        &["github"],
        &[
            ("allow", "files.read"),
            ("ask", "files.write"),
            ("deny", "github.merge_pull_request"),
        ],
    )
}

/// What `inspect` adds while state has no record of the agent (§4.8): `host` is empty here, or
/// ` on <host>`.
fn untrusted(host: &str) -> String {
    format!(
        "  ! reviewer{host}: Escadre's gemini-cli support for workspace settings in folders it hasn't trusted is experimental\n    → after apply, run gemini in ~/agents/reviewer, trust the folder if it asks, and check /settings\n"
    )
}

/// §4.2's files in `W`, with §4.3's bytes.
fn written() -> BTreeMap<String, String> {
    files(&[
        (".agents/skills/code-review/SKILL.md", EXAMPLE_SKILL),
        (".gemini/settings.json", SETTINGS),
        ("GEMINI.md", EXAMPLE_INSTRUCTIONS),
    ])
}

/// §13's run of §4.3's example: exactly its diagnostics and files, `No changes` and no drift
/// after `apply`, an edit reported and undone, and a `destroy` that leaves `W` empty, with
/// `status` saying pending, ok, then drifted on the way. The home changes only under `W`.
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
    let status =
        |state: &str| format!("\n  reviewer  gemini-cli  {state}{on}\n\n  1 agent: 1 {state}\n");
    let first = format!("{CHECKED}{}", untrusted(host));
    escadre(&["status"])
        .assert()
        .code(0)
        .stderr(first.clone())
        .stdout(status("pending"));
    let plan = format!(
        "\n  + reviewer  gemini-cli  create{on}\n      + allow  files.read\n      + ask    files.write\n      + deny   github.merge_pull_request\n\n  1 to create\n"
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
            "{plan}\n  ✓ reviewer  gemini-cli  created{on}\n\n  Done. 1 created.\n"
        ));
    assert_eq!(files_under(&w), written());
    let applied = Snapshot::of(home);
    before.assert_changed_only_under(&applied, &[&w]);
    escadre(&["status"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(status("ok"));
    // The folder's trust only concerns the first apply.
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
    // You let Gemini CLI approve edits without asking.
    let settings = w.join(".gemini/settings.json");
    std::fs::write(&settings, SETTINGS.replace("\"default\"", "\"auto_edit\"")).unwrap();
    escadre(&["drift"])
        .assert()
        .code(2)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  ~ reviewer  {label}.gemini/settings.json  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n"
        ));
    escadre(&["status"])
        .assert()
        .code(2)
        .stderr(CHECKED)
        .stdout(status("drifted"));
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  ~ reviewer  gemini-cli  update{on}\n      ~ {label}.gemini/settings.json  (changed outside Escadre)\n\n  1 to update\n\n  ✓ reviewer  gemini-cli  updated{on}\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), SETTINGS);
    escadre(&["destroy", "--yes"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  - reviewer  gemini-cli  destroy{on}\n\n  1 to destroy\n\n  ✓ reviewer  gemini-cli  destroyed{on}\n\n  Done. 1 destroyed.\n"
        ));
    // Every file is gone, and `.gemini/` and `.agents/` with them (§2.2).
    assert_eq!(std::fs::read_dir(&w).unwrap().count(), 0);
    let destroyed = Snapshot::of(home);
    applied.assert_changed_only_under(&destroyed, &[&w]);
    assert_eq!(before.changed(&destroyed), Vec::<PathBuf>::new());
}

#[test]
fn applies_section_4_3_s_example_and_destroys_it() {
    let p = example_project(&config());
    let tools = Tools::new(&["gemini"]);
    let escadre = |args: &[&str]| {
        let mut cmd = p.escadre_with(&tools);
        cmd.args(args);
        cmd
    };
    applies_and_destroys(&Place::here(&escadre, p.home.path()));
    assert_eq!(tools.runs(), [], "Escadre never runs gemini");
}

/// The fake ssh runs `sh` on this machine, so inspect's `parent-instructions` walk checks
/// `GEMINI.md` in the temp workspace's real ancestors up to `/`, by name. It never reads the real
/// `HOME` (DECISIONS 96).
#[test]
fn applies_section_4_3_s_example_on_a_host_and_destroys_it() {
    let f = Fleet::new(&on_one_host(&config()));
    example_sources(f.project.dir.path());
    let tools = Tools::new(&[]);
    tools.install(&f.root.path().join("ci-1.internal/bin"), "gemini");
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
    assert_eq!(tools.runs(), [], "Escadre never runs gemini");
}

/// The preview of importing the workspace §4.3's example wrote: the role, skill and tool come
/// back, `default` mode as an `ask`, `excludeTools` as a deny. Allowing `files.read` writes
/// nothing, so it can't come back.
const PREVIEW: &str = "\n  + reviewer  gemini-cli  ~/agents/reviewer\n      + ask    files.write\n      + deny   github.merge_pull_request\n      + roles/reviewer.md\n      + skills/code-review/\n      + tools.github\n\n  1 to import\n";
const HINT: &str = "  Run escadre import --yes to bring it under management.\n";
const IMPORTED: &str = "\n  ✓ reviewer  gemini-cli  imported\n\n  Done. 1 imported.\n";
/// The `escadre.yaml` import writes for it.
const IMPORTED_CONFIG: &str = "version: 1\n\ntools:\n  github:\n    command: npx\n    args: [-y, \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n\nagents:\n  reviewer:\n    provider: gemini-cli\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    tools: [github]\n    rights:\n      ask: [files.write]\n      deny: [github.merge_pull_request]\n";
/// What `check` says of the imported agent.
const IMPORTED_CHECKED: &str = "  ! reviewer: gemini-cli may not ask before shell, web.fetch, web.search, github.* when escadre.yaml doesn't list them  escadre.yaml:17:5
    → list them where gemini-cli can enforce them, or check its behavior after apply
  ! reviewer: reviewer can get around its files.write rules through shell commands, which run without asking  escadre.yaml:17:5
    → move reviewer to a provider that can deny shell or ask before it
";
const REWRITE: &str = "(Escadre will rewrite its formatting on the next apply)";
/// What `import` says of the args it keeps as text (M7 §7.4, DECISIONS 74).
const LITERAL: &str = "  ! reviewer: tools.github.args stays as text in escadre.yaml\n    → make it a variable if it's a secret\n";

/// What the preview says: [`LITERAL`], then what `inspect` says of an agent nothing has applied.
fn listed() -> String {
    format!("{LITERAL}{}", untrusted(""))
}

/// What `import --yes` says: the preview's words, then [`LITERAL`] again after `Done.` (M7 §7.8).
fn imported() -> String {
    format!("{}{LITERAL}", listed())
}

/// `escadre import --provider gemini-cli --path ~/agents/reviewer <args>`.
fn import(p: &Project, tools: &Tools, args: &[&str]) -> Command {
    import_path(p, tools, "gemini-cli", args)
}

#[test]
fn imports_the_workspace_it_wrote_and_plans_no_changes() {
    let tools = Tools::new(&["gemini"]);
    let p = written_elsewhere(&config(), &tools);
    let w = p.home.path().join("agents/reviewer");
    let before = files_under(&w);
    import(&p, &tools, &[])
        .assert()
        .code(0)
        .stderr(listed())
        .stdout(format!("{PREVIEW}{HINT}"));
    assert_eq!(
        files_under(p.dir.path()),
        files(&[]),
        "the preview writes nothing"
    );
    import(&p, &tools, &["--yes"])
        .assert()
        .code(0)
        .stderr(imported())
        .stdout(format!("{PREVIEW}{IMPORTED}"));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    assert_eq!(p.read("roles/reviewer.md"), EXAMPLE_ROLE);
    assert_eq!(p.read("skills/code-review/SKILL.md"), EXAMPLE_SKILL);
    assert_eq!(files_under(&w), before, "not a byte of the agent changed");
    p.escadre_with(&tools)
        .arg("plan")
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_CHANGES);
    p.escadre_with(&tools)
        .arg("drift")
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_DRIFT);
    tools.assert_only_version();
}

#[test]
fn refuses_a_hand_made_workspace_without_gemini_md_and_changes_nothing() {
    let p = empty_project();
    let tools = Tools::new(&["gemini"]);
    let settings = p.home.path().join("agents/reviewer/.gemini/settings.json");
    std::fs::create_dir_all(settings.parent().unwrap()).unwrap();
    std::fs::write(
        &settings,
        "{\"general\": {\"defaultApprovalMode\": \"default\"}}\n",
    )
    .unwrap();
    let home = p.home_snapshot();
    let refused = "\n  ✕ reviewer  gemini-cli  ~/agents/reviewer\n      GEMINI.md is missing, and Escadre writes the role there\n        → create it with the agent's instructions\n\n  1 can't be imported\n";
    for args in [&[][..], &["--yes"][..]] {
        import(&p, &tools, args)
            .assert()
            .code(0)
            .stderr("")
            .stdout(refused);
    }
    assert_eq!(std::fs::read_dir(p.dir.path()).unwrap().count(), 0);
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    tools.assert_only_version();
}

#[test]
fn imports_a_reformatted_workspace_with_its_formatting_update_and_apply_rewrites_it() {
    let tools = Tools::new(&["gemini"]);
    let p = written_elsewhere(&config(), &tools);
    let settings = p.home.path().join("agents/reviewer/.gemini/settings.json");
    // The same settings, compact, keys reordered, no final newline.
    std::fs::write(
        &settings,
        r#"{"mcpServers":{"github":{"excludeTools":["merge_pull_request"],"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"${GITHUB_TOKEN}"},"args":["-y","@modelcontextprotocol/server-github"],"command":"npx"}},"general":{"defaultApprovalMode":"default"}}"#,
    )
    .unwrap();
    let preview = PREVIEW.replace(
        "      + tools.github\n",
        &format!("      + tools.github\n      ~ .gemini/settings.json  {REWRITE}\n"),
    );
    import(&p, &tools, &[])
        .assert()
        .code(0)
        .stderr(listed())
        .stdout(format!("{preview}{HINT}"));
    import(&p, &tools, &["--yes"])
        .assert()
        .code(0)
        .stderr(imported())
        .stdout(format!(
            "{preview}\n  ✓ reviewer  gemini-cli  imported\n\n  ~ reviewer  .gemini/settings.json  {REWRITE}\n\n  Done. 1 imported.\n"
        ));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    let update =
        "\n  ~ reviewer  gemini-cli  update\n      ~ .gemini/settings.json\n\n  1 to update\n";
    p.escadre_with(&tools)
        .arg("plan")
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(update);
    p.escadre_with(&tools)
        .arg("drift")
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_DRIFT);
    p.escadre_with(&tools)
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(format!(
            "{update}\n  ✓ reviewer  gemini-cli  updated\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&settings).unwrap(), SETTINGS);
    p.escadre_with(&tools)
        .arg("plan")
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_CHANGES);
    tools.assert_only_version();
}

/// `import/needs-path` for `gemini-cli`, as stderr prints it (M8 spec §3.5).
const NEEDS_PATH: &str = "  ! gemini-cli keeps no list of its workspaces, so import can't find them on its own\n    → run escadre import --provider gemini-cli --path <workspace>\n";
const NOTHING: &str = "\n  No agents to import on this machine.\n";

/// Gemini CLI keeps no list of its workspaces, so `import` without `--path` says how to point it
/// at one, whether it found `gemini` installed or you named the provider, and never with a path.
#[test]
fn says_import_needs_a_path_to_find_gemini_cli_workspaces() {
    let p = empty_project();
    let tools = Tools::new(&["gemini"]);
    for args in [&["import"][..], &["import", "--yes"]] {
        p.escadre_with(&tools)
            .args(args)
            .assert()
            .code(0)
            .stderr(NEEDS_PATH)
            .stdout(NOTHING);
    }
    let out = p
        .escadre_with(&tools)
        .args(["import", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document["diagnostics"],
        serde_json::json!([{
            "severity": "warning",
            "code": "import/needs-path",
            "message": "gemini-cli keeps no list of its workspaces, so import can't find them on its own",
            "fix": "run escadre import --provider gemini-cli --path <workspace>"
        }])
    );
    assert_eq!(tools.runs().len(), 3, "one --version a run");
    // Without `gemini` installed, nothing is said; naming the provider says it without detecting.
    let none = Tools::new(&[]);
    p.escadre_with(&none)
        .arg("import")
        .assert()
        .code(0)
        .stderr("")
        .stdout(NOTHING);
    p.escadre_with(&none)
        .args(["import", "--provider", "gemini-cli"])
        .assert()
        .code(0)
        .stderr(NEEDS_PATH)
        .stdout(NOTHING);
    std::fs::create_dir_all(p.home.path().join("agents/reviewer")).unwrap();
    import(&p, &tools, &[])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NOTHING);
    assert_eq!(tools.runs().len(), 3, "--provider runs no detect");
    assert_eq!(std::fs::read_dir(p.dir.path()).unwrap().count(), 0);
    tools.assert_only_version();
}

/// DECISIONS 99, 100: a settings key, env key, header name or server name holding a token after a
/// dot is named by its place only, in the preview, in `--json` and after `--yes`, and never
/// reaches `escadre.yaml`.
#[test]
fn hides_a_dotted_settings_name_that_looks_like_a_secret() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let hidden = "(it looks like it holds a secret, so it isn't shown)";
    for (servers, row, fix) in [
        (
            format!(r#""github": {{"command": "npx", "env": {{"X.{token}": "debug"}}}}"#),
            format!("server github keeps a secret in the file: env {hidden}"),
            "rename that env key, then rerun escadre import",
        ),
        (
            format!(
                r#""docs": {{"httpUrl": "https://mcp.example.com/mcp", "headers": {{"X.{token}": "reviewers"}}}}"#
            ),
            format!("server docs keeps a secret in the file: header {hidden}"),
            "rename that header, then rerun escadre import",
        ),
        (
            format!(r#""x.{token}": {{"command": "npx"}}"#),
            format!("has a server name Escadre can't use {hidden}"),
            "rename it with lowercase letters, digits and dashes (not shell, files or web)",
        ),
        (
            format!(r#""github": {{"command": "npx", "x.{token}": 1}}"#),
            format!("server github uses settings Escadre doesn't manage {hidden}"),
            "remove them, then rerun escadre import",
        ),
    ] {
        let tools = Tools::new(&["gemini"]);
        let p = written_elsewhere(&config(), &tools);
        let settings = p.home.path().join("agents/reviewer/.gemini/settings.json");
        std::fs::write(
            &settings,
            format!(
                r#"{{"general": {{"defaultApprovalMode": "default"}}, "mcpServers": {{{servers}}}}}"#
            ),
        )
        .unwrap();
        let mut all = String::new();
        for args in [&[][..], &["--json"], &["--yes"]] {
            let out = import(&p, &tools, args).output().unwrap();
            let (stdout, stderr) = (
                String::from_utf8(out.stdout).unwrap(),
                String::from_utf8(out.stderr).unwrap(),
            );
            assert_eq!(
                (out.status.code(), stderr.as_str()),
                (Some(0), ""),
                "{args:?}"
            );
            // Each run shows the row as its only reason: `--json` gives the label, the message
            // and the fix apart.
            if args == ["--json"] {
                let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
                assert_eq!(
                    document["candidates"][0]["reasons"],
                    serde_json::json!([{"label": ".gemini/settings.json", "message": row, "fix": fix}]),
                    "{document}"
                );
            } else {
                assert_eq!(
                    stdout,
                    format!(
                        "\n  ✕ reviewer  gemini-cli  ~/agents/reviewer\n      .gemini/settings.json {row}\n        → {fix}\n\n  1 can't be imported\n"
                    ),
                    "{args:?}"
                );
            }
            all += &stdout;
        }
        all += &std::fs::read_to_string(p.path("escadre.yaml")).unwrap_or_default();
        for part in [token.to_string(), token.to_uppercase()] {
            assert!(!all.contains(&part), "{all}");
        }
        assert!(!p.path("escadre.yaml").exists(), "nothing was imported");
        tools.assert_only_version();
    }
}

/// `import --on` says it for the host it lists, where it found `gemini`.
#[test]
fn says_import_needs_a_path_on_the_host_it_imports_from() {
    let f = Fleet::new("targets:\n  ci:\n    hosts: [ci-1.internal]\nagents: {}\n");
    let tools = Tools::new(&[]);
    tools.install(&f.root.path().join("ci-1.internal/bin"), "gemini");
    f.escadre()
        .args(["import", "--on", "ci"])
        .assert()
        .code(0)
        .stdout("\n  No agents to import on ci-1.internal.\n")
        .stderr("  ! ci-1.internal: gemini-cli keeps no list of its workspaces, so import can't find them on its own\n    → run escadre import --provider gemini-cli --path <workspace>\n");
    assert_eq!(tools.runs().len(), 1);
    tools.assert_only_version();
}
