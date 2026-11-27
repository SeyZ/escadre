//! `provider: kimi` end to end (M8 spec §0, §8, §13): §8.3's example through `validate`, `plan`,
//! `apply`, `drift` and `destroy`, on this machine and through the fake `ssh`, writing nothing
//! outside its workspace and never running `kimi`; its tool values only in `.kimi-code/mcp.json`,
//! never in what Escadre prints or keeps; then imported back with `--path`.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use assert_cmd::Command;
use common::{
    EXAMPLE_ROLE, EXAMPLE_SKILL, Fleet, Place, Project, Snapshot, Tools, empty_project,
    example_config, example_project, example_sources, files, files_under, import_path, on_one_host,
    write_files, written_elsewhere_with_values,
};

/// §8.3's `W/.kimi-code/agents/reviewer.md`.
const AGENT_FILE: &str = r#"---
name: reviewer
description: "Managed by Escadre. Edit escadre.yaml instead."
tools: ["Read", "Grep", "Glob", "ReadMediaFile", "Write", "Edit", "mcp__github__*", "mcp__docs__*"]
disallowedTools: ["Bash", "FetchURL", "WebSearch", "mcp__github__merge*pull*request"]
subagents: []
---

You review pull requests.
"#;

/// §8.3's `W/.kimi-code/mcp.json` with `github` and `docs` as the two tools' values: §8.3's
/// values are what `apply` writes, `${GITHUB_TOKEN}` and `${DOCS_TOKEN}` the placeholder render
/// state hashes.
fn mcp(github: &str, docs: &str) -> String {
    format!(
        r#"{{
  "mcpServers": {{
    "github": {{
      "command": "npx",
      "args": [
        "-y",
        "@modelcontextprotocol/server-github"
      ],
      "env": {{
        "GITHUB_PERSONAL_ACCESS_TOKEN": "{github}"
      }}
    }},
    "docs": {{
      "url": "https://mcp.example.com/mcp",
      "headers": {{
        "Authorization": "Bearer {docs}"
      }}
    }}
  }}
}}
"#
    )
}

/// §8.2's `W/.kimi-code/.gitignore`.
const GITIGNORE: &str = "# Managed by Escadre. Edit escadre.yaml instead.\nmcp.json\n";

/// §8.3's values.
const VALUES: &[(&str, &str)] = &[
    ("GITHUB_TOKEN", "ghp_example123"),
    ("DOCS_TOKEN", "docs-example-456"),
];

/// What `validate` prints for §8.3's example: `kimi/experimental` twice, for the agent file you
/// start it with and for its project skills.
const CHECKED: &str = "  ! reviewer: Escadre's kimi support for agents started with kimi --agent-file is experimental  escadre.yaml:13:3
    → start reviewer in ~/agents/reviewer with kimi --agent-file .kimi-code/agents/reviewer.md; plain kimi doesn't load its rights
  ! reviewer: Escadre's kimi support for project skills in .kimi-code/skills is experimental  escadre.yaml:17:5
    → check that kimi lists reviewer's skills after apply
";
const VALID: &str = "\n  ✓ escadre.yaml is valid (1 agent)\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";
const NO_DRIFT: &str = "\n  No drift. Everything matches the last apply.\n";
/// `kimi`'s apply note (§8.7).
const START: &str =
    "start it in its workspace with kimi --agent-file .kimi-code/agents/reviewer.md";

/// §8.3's example: §2.8's agent keeping both tools, with `files.write`, `github.*` and `docs.*`
/// allowed and `github.merge_pull_request` denied.
fn config() -> String {
    example_config(
        "kimi",
        None,
        &["github", "docs"],
        &[
            ("allow", "files.write, github.*, docs.*"),
            ("deny", "github.merge_pull_request"),
        ],
    )
}

/// The first plan of §8.3's example, `on` after its line as in `Place`.
fn plan(on: &str) -> String {
    format!(
        "\n  + reviewer  kimi  create{on}\n      + allow  files.write\n      + allow  github.*\n      + allow  docs.*\n      + deny   github.merge_pull_request\n\n  1 to create\n"
    )
}

/// What `inspect` says of every agent whose tools Escadre writes values for (§8.8), here
/// §8.3's two. `host` is empty here, or ` on <host>`.
fn plaintext(host: &str) -> String {
    stored_in_plaintext(host, "GITHUB_TOKEN, DOCS_TOKEN")
}

/// `kimi/plaintext-secrets` for the variables `names`.
fn stored_in_plaintext(host: &str, names: &str) -> String {
    format!(
        "  ! reviewer{host}: .kimi-code/mcp.json in reviewer's workspace stores secrets in plaintext: {names}, and reviewer can read it with its own file tools\n    → keep the workspace private (Escadre writes the file with mode 600 and lists it in .kimi-code/.gitignore)\n"
    )
}

/// What `inspect` adds while state has no record of the agent (§8.8).
fn untrusted(host: &str) -> String {
    format!(
        "  ! reviewer{host}: Escadre's kimi support for workspaces it hasn't been asked to trust is experimental\n    → after apply, start reviewer as kimi --agent-file shows, trust the folder if it asks, and check its tools\n"
    )
}

/// §8.2's files in `W`, with §8.3's bytes and values.
fn written() -> BTreeMap<String, String> {
    files(&[
        (".kimi-code/.gitignore", GITIGNORE),
        (".kimi-code/agents/reviewer.md", AGENT_FILE),
        (
            ".kimi-code/mcp.json",
            &mcp("ghp_example123", "docs-example-456"),
        ),
        (".kimi-code/skills/code-review/SKILL.md", EXAMPLE_SKILL),
    ])
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// §13's run of §8.3's example: exactly its diagnostics, files and apply note, `No changes` and
/// no drift after `apply`, an edit reported and undone, and a `destroy` that leaves `W` empty.
/// The home changes only under `W`.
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
    let first = format!("{CHECKED}{}{}", plaintext(host), untrusted(host));
    let plan = plan(on);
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
            "{plan}\n  ✓ reviewer  kimi  created{on}\n      → {START}\n\n  Done. 1 created.\n"
        ));
    assert_eq!(files_under(&w), written());
    let mcp_json = w.join(".kimi-code/mcp.json");
    assert_eq!(mode(&mcp_json), 0o600);
    let applied = Snapshot::of(home);
    before.assert_changed_only_under(&applied, &[&w]);
    // Trust only concerns the first apply; the values stay in `mcp.json`.
    let again = format!("{CHECKED}{}", plaintext(host));
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(again.clone())
        .stdout(NO_CHANGES);
    escadre(&["drift"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(NO_DRIFT);
    // You let the agent run shell commands.
    let agent_file = w.join(".kimi-code/agents/reviewer.md");
    std::fs::write(
        &agent_file,
        AGENT_FILE
            .replace("\"ReadMediaFile\", ", "\"ReadMediaFile\", \"Bash\", ")
            .replace("[\"Bash\", ", "["),
    )
    .unwrap();
    escadre(&["drift"])
        .assert()
        .code(2)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  ~ reviewer  {label}.kimi-code/agents/reviewer.md  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n"
        ));
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(again)
        .stdout(format!(
            "\n  ~ reviewer  kimi  update{on}\n      ~ {label}.kimi-code/agents/reviewer.md  (changed outside Escadre)\n\n  1 to update\n\n  ✓ reviewer  kimi  updated{on}\n      → {START}\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&agent_file).unwrap(), AGENT_FILE);
    escadre(&["destroy", "--yes"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(format!(
            "\n  - reviewer  kimi  destroy{on}\n\n  1 to destroy\n\n  ✓ reviewer  kimi  destroyed{on}\n\n  Done. 1 destroyed.\n"
        ));
    // Every file is gone, and `.kimi-code/` with them (§2.2).
    assert_eq!(std::fs::read_dir(&w).unwrap().count(), 0);
    let destroyed = Snapshot::of(home);
    applied.assert_changed_only_under(&destroyed, &[&w]);
    assert_eq!(before.changed(&destroyed), Vec::<PathBuf>::new());
}

#[test]
fn applies_section_8_3_s_example_and_destroys_it() {
    let p = example_project(&config());
    let tools = Tools::new(&["kimi"]);
    let escadre = |args: &[&str]| {
        let mut cmd = p.escadre_with(&tools);
        cmd.envs(VALUES.iter().copied()).args(args);
        cmd
    };
    applies_and_destroys(&Place::here(&escadre, p.home.path()));
    assert_eq!(tools.runs(), [], "Escadre never runs kimi");
}

#[test]
fn applies_section_8_3_s_example_on_a_host_and_destroys_it() {
    let f = Fleet::new(&on_one_host(&config()));
    example_sources(f.project.dir.path());
    let tools = Tools::new(&[]);
    tools.install(&f.root.path().join("ci-1.internal/bin"), "kimi");
    let local = f.project.home_snapshot();
    let escadre = |args: &[&str]| {
        let mut cmd = f.escadre();
        cmd.envs(VALUES.iter().copied()).args(args);
        cmd
    };
    applies_and_destroys(&Place::on_one_host(&escadre, &f.home("ci-1.internal")));
    assert_eq!(
        local.changed(&f.project.home_snapshot()),
        Vec::<PathBuf>::new(),
        "nothing on this machine"
    );
    assert_eq!(tools.runs(), [], "Escadre never runs kimi");
}

#[test]
fn hashes_the_placeholder_render_of_mcp_json_in_state() {
    let p = example_project(&config());
    let tools = Tools::new(&["kimi"]);
    p.escadre_with(&tools)
        .envs(VALUES.iter().copied())
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    let w = p.home.path().join("agents/reviewer");
    let state: serde_json::Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    let resource = &state["agents"]["reviewer"]["resources"]
        [format!("file:{}/.kimi-code/mcp.json", w.display())];
    assert_eq!(
        resource["hash"],
        escadre_core::hash_content(&mcp("${GITHUB_TOKEN}", "${DOCS_TOKEN}"))
    );
    assert_eq!(
        resource["vars"],
        serde_json::json!(["GITHUB_TOKEN", "DOCS_TOKEN"])
    );
    assert_eq!(tools.runs(), [], "Escadre never runs kimi");
}

/// M4's canaries, as §13 sets them for `kimi`.
const CANARIES: &[(&str, &str)] = &[
    ("GITHUB_TOKEN", "ghp-canary-71c2e0aa"),
    ("DOCS_TOKEN", "docs-canary-3b9f11"),
];

fn assert_no_canary(what: &str, text: &str) {
    for (_, value) in CANARIES {
        assert!(!text.contains(value), "{what} shows {value}:\n{text}");
    }
}

/// The canaries in `dir/.env`, for the second pass of M4's rule.
fn write_dotenv(dir: &Path) {
    let lines: String = CANARIES.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
    std::fs::write(dir.join(".env"), lines).unwrap();
}

/// The canaries in `cmd`'s environment, or, `through_dotenv`, from `.env` alone: the harness's
/// own `GITHUB_TOKEN` would win over it.
fn with_canaries(cmd: &mut Command, through_dotenv: bool) {
    if through_dotenv {
        cmd.env_remove("GITHUB_TOKEN");
    } else {
        cmd.envs(CANARIES.iter().copied());
    }
}

/// Every file under `dir` that holds a canary, relative to `dir`, but `skip`.
fn holding_canaries(dir: &Path, skip: &[&str]) -> Vec<String> {
    files_under(dir)
        .into_iter()
        .filter(|(path, content)| {
            !skip.contains(&path.as_str()) && CANARIES.iter().any(|(_, v)| content.contains(v))
        })
        .map(|(path, _)| path)
        .collect()
}

/// `escadre <args>` through `escadre`, its output checked for canaries: (exit code, stdout,
/// stderr).
fn checked(escadre: &dyn Fn(&[&str]) -> Command, args: &[&str]) -> (Option<i32>, String, String) {
    let out = escadre(args).output().unwrap();
    let (stdout, stderr) = (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    );
    assert_no_canary(&format!("{args:?} stdout"), &stdout);
    assert_no_canary(&format!("{args:?} stderr"), &stderr);
    (out.status.code(), stdout, stderr)
}

/// M4's canary rule (§13 "Kimi secrets"): `validate`, `plan`, `plan --json`, `apply`, `drift`,
/// `drift --json` and `destroy` never show the values; after `apply` they're only in
/// `W/.kimi-code/mcp.json`, mode 600, never in the project (your own `.env` aside) or its state.
fn never_shows_a_value(project: &Project, home: &Path, escadre: &dyn Fn(&[&str]) -> Command) {
    let w = home.join("agents/reviewer");
    assert_eq!(checked(escadre, &["validate"]).0, Some(0));
    assert_eq!(checked(escadre, &["plan"]).0, Some(0));
    let (code, json, _) = checked(escadre, &["plan", "--json"]);
    assert_eq!(code, Some(0));
    serde_json::from_str::<serde_json::Value>(&json).unwrap();
    assert_eq!(checked(escadre, &["apply", "--yes"]).0, Some(0));
    assert_eq!(
        holding_canaries(home, &[]),
        ["agents/reviewer/.kimi-code/mcp.json"]
    );
    assert_eq!(
        std::fs::read_to_string(w.join(".kimi-code/mcp.json")).unwrap(),
        mcp("ghp-canary-71c2e0aa", "docs-canary-3b9f11")
    );
    assert_eq!(mode(&w.join(".kimi-code/mcp.json")), 0o600);
    assert_eq!(
        holding_canaries(project.dir.path(), &[".env"]),
        Vec::<String>::new()
    );
    assert_no_canary("state.json", &project.read(".escadre/state.json"));
    assert_eq!(checked(escadre, &["drift"]).0, Some(0));
    let (code, json, _) = checked(escadre, &["drift", "--json"]);
    assert_eq!(code, Some(0));
    serde_json::from_str::<serde_json::Value>(&json).unwrap();
    assert_eq!(checked(escadre, &["destroy", "--yes"]).0, Some(0));
    assert_eq!(holding_canaries(home, &[]), Vec::<String>::new());
}

#[test]
fn never_shows_a_secret_value_on_this_machine() {
    for through_dotenv in [false, true] {
        let p = example_project(&config());
        let tools = Tools::new(&["kimi"]);
        if through_dotenv {
            write_dotenv(p.dir.path());
        }
        let escadre = |args: &[&str]| {
            let mut cmd = p.escadre_with(&tools);
            with_canaries(&mut cmd, through_dotenv);
            cmd.args(args);
            cmd
        };
        never_shows_a_value(&p, p.home.path(), &escadre);
        assert_eq!(tools.runs(), [], "Escadre never runs kimi");
    }
}

#[test]
fn never_shows_a_secret_value_on_a_host() {
    for through_dotenv in [false, true] {
        let config = on_one_host(&config()).replace(
            "    hosts: [ci-1.internal]\n",
            "    hosts: [ci-1.internal]\n  echo:\n    hosts: [echo.internal]\n",
        );
        let f = Fleet::new(&config);
        example_sources(f.project.dir.path());
        let tools = Tools::new(&[]);
        for host in ["ci-1.internal", "echo.internal"] {
            tools.install(&f.root.path().join(host).join("bin"), "kimi");
        }
        if through_dotenv {
            write_dotenv(f.project.dir.path());
        }
        let escadre = |args: &[&str]| {
            let mut cmd = f.escadre();
            with_canaries(&mut cmd, through_dotenv);
            cmd.args(args);
            cmd
        };
        never_shows_a_value(&f.project, &f.home("ci-1.internal"), &escadre);
        assert_eq!(
            holding_canaries(f.project.home.path(), &[]),
            Vec::<String>::new()
        );
        // A host that answers a failed write with its content: the error shows the variables,
        // never their values.
        f.configure(&config.replace("on: ci", "on: echo"));
        let (code, _, stderr) = checked(&escadre, &["apply", "--yes"]);
        assert_eq!(code, Some(1));
        assert!(
            stderr.contains("  ✕ reviewer on echo.internal: command failed on echo.internal: {"),
            "{stderr}"
        );
        for masked in [
            "\"GITHUB_PERSONAL_ACCESS_TOKEN\": \"${GITHUB_TOKEN}\"",
            "\"Authorization\": \"Bearer ${DOCS_TOKEN}\"",
        ] {
            assert!(stderr.contains(masked), "{stderr}");
        }
        assert_no_canary("args.log", &f.args_log());
        assert_no_canary("calls", &f.calls().join("\n"));
        assert!(f.args_log().contains("echo.internal"));
        assert_eq!(tools.runs(), [], "Escadre never runs kimi");
    }
}

/// `secret/unresolved` for `name`, first referenced by its tool at `at` (M4 §2.1).
fn unresolved(name: &str, at: &str) -> String {
    format!(
        "  ! reviewer: {name} isn't set, so plan skips the checks that need its value  escadre.yaml:{at}\n    → export it or add it to .env for a full plan; apply needs it\n"
    )
}

/// `secret/missing` for `name`, first referenced by its tool at `at` (M4 §2.1).
fn missing(name: &str, at: &str) -> String {
    format!(
        "  ✕ reviewer: {name} isn't set  escadre.yaml:{at}\n    → export it, or add it to .env next to escadre.yaml\n"
    )
}

/// `secret/unresolved` and `secret/missing` (M4 §2.1): `plan` and `drift` run without §8.3's
/// values, before and after an `apply` with them, and `apply` refuses to run without them,
/// writing nothing. `place`'s `escadre` sets neither value.
fn needs_the_values_only_to_apply(place: &Place) {
    let Place {
        escadre,
        home,
        on,
        host,
        label,
    } = place;
    let w = home.join("agents/reviewer");
    let warnings = format!(
        "{}{}{CHECKED}",
        unresolved("GITHUB_TOKEN", "2:3"),
        unresolved("DOCS_TOKEN", "7:3")
    );
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(format!("{warnings}{}{}", plaintext(host), untrusted(host)))
        .stdout(plan(on));
    let errors = format!(
        "{}{}",
        missing("GITHUB_TOKEN", "2:3"),
        missing("DOCS_TOKEN", "7:3")
    );
    escadre(&["apply", "--yes"])
        .assert()
        .code(1)
        .stderr(format!(
            "{errors}{CHECKED}{}{}",
            plaintext(host),
            untrusted(host)
        ))
        .stdout("");
    assert!(!w.exists(), "nothing written");
    // Applied with them, the agent plans and checks drift without them.
    escadre(&["apply", "--yes"])
        .envs(VALUES.iter().copied())
        .assert()
        .code(0);
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(format!("{warnings}{}", plaintext(host)))
        .stdout(NO_CHANGES);
    // `drift` compares what it can and says what it couldn't (M4 §6.7).
    escadre(&["drift"])
        .assert()
        .code(0)
        .stderr(CHECKED)
        .stdout(format!("\n  ? reviewer  {label}.kimi-code/mcp.json  not checked, GITHUB_TOKEN, DOCS_TOKEN aren't set\n\n  No drift in what Escadre could check. 1 resource wasn't checked.\n"));
    let before = files_under(&w);
    escadre(&["apply", "--yes"])
        .assert()
        .code(1)
        .stderr(format!("{errors}{CHECKED}{}", plaintext(host)))
        .stdout("");
    assert_eq!(files_under(&w), before, "nothing written");
}

#[test]
fn plans_without_the_values_but_applies_only_with_them() {
    let p = example_project(&config());
    let tools = Tools::new(&["kimi"]);
    let without = |args: &[&str]| {
        let mut cmd = p.escadre_with(&tools);
        cmd.env_remove("GITHUB_TOKEN").args(args);
        cmd
    };
    needs_the_values_only_to_apply(&Place::here(&without, p.home.path()));
    assert_eq!(tools.runs(), [], "Escadre never runs kimi");
}

#[test]
fn plans_without_the_values_but_applies_only_with_them_on_a_host() {
    let f = Fleet::new(&on_one_host(&config()));
    example_sources(f.project.dir.path());
    let tools = Tools::new(&[]);
    tools.install(&f.root.path().join("ci-1.internal/bin"), "kimi");
    let without = |args: &[&str]| {
        let mut cmd = f.escadre();
        cmd.env_remove("GITHUB_TOKEN").args(args);
        cmd
    };
    needs_the_values_only_to_apply(&Place::on_one_host(&without, &f.home("ci-1.internal")));
    assert_no_canary("args.log", &f.args_log());
    assert_eq!(tools.runs(), [], "Escadre never runs kimi");
}

/// The preview of importing the workspace §8.3's example wrote: the role, skill and both tools
/// come back, with every built-in the agent file lists, in §8.4's order.
const PREVIEW: &str = "\n  + reviewer  kimi  ~/agents/reviewer\n      + allow  files.read\n      + allow  files.write\n      + allow  github.*\n      + allow  docs.*\n      + deny   shell\n      + deny   web.fetch\n      + deny   web.search\n      + deny   github.merge_pull_request\n      + roles/reviewer.md\n      + skills/code-review/\n      + tools.github\n      + tools.docs\n";
/// The values import moved to variables, and where each one is now.
const VARIABLES: &str = "\n  Variables to set before escadre apply:\n    GITHUB_PERSONAL_ACCESS_TOKEN  ~/agents/reviewer/.kimi-code/mcp.json (mcpServers.github.env.GITHUB_PERSONAL_ACCESS_TOKEN)\n    DOCS_TOKEN                    ~/agents/reviewer/.kimi-code/mcp.json (mcpServers.docs.headers.Authorization)\n";
const SUMMARY: &str = "\n  1 to import\n";
const HINT: &str = "  Run escadre import --yes to bring it under management.\n";
const IMPORTED: &str = "\n  ✓ reviewer  kimi  imported\n\n  Done. 1 imported. Set the variables above before you run escadre apply.\n";
/// The `escadre.yaml` import writes for it.
const IMPORTED_CONFIG: &str = "version: 1\n\ntools:\n  github:\n    command: npx\n    args: [-y, \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_PERSONAL_ACCESS_TOKEN}\n  docs:\n    url: \"https://mcp.example.com/mcp\"\n    headers:\n      Authorization: \"Bearer ${DOCS_TOKEN}\"\n\nagents:\n  reviewer:\n    provider: kimi\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    tools: [github, docs]\n    rights:\n      allow: [files.read, files.write, \"github.*\", \"docs.*\"]\n      deny: [shell, web.fetch, web.search, github.merge_pull_request]\n";
/// What `check` says of the imported agent: the same two warnings, at its lines.
const IMPORTED_CHECKED: &str = "  ! reviewer: Escadre's kimi support for agents started with kimi --agent-file is experimental  escadre.yaml:15:3
    → start reviewer in ~/agents/reviewer with kimi --agent-file .kimi-code/agents/reviewer.md; plain kimi doesn't load its rights
  ! reviewer: Escadre's kimi support for project skills in .kimi-code/skills is experimental  escadre.yaml:19:5
    → check that kimi lists reviewer's skills after apply
";
/// `import/literal-value` for the `-y` the github server passes (M7 §7.4, R24).
const LITERAL: &str = "  ! reviewer: tools.github.args stays as text in escadre.yaml\n    → make it a variable if it's a secret\n";
const REWRITE: &str = "(Escadre will rewrite its formatting on the next apply)";
/// The variables import moved the values to, in `mcp.json`'s order.
const IMPORTED_NAMES: &str = "GITHUB_PERSONAL_ACCESS_TOKEN, DOCS_TOKEN";
/// The values under the names import gave them.
const IMPORTED_VALUES: &[(&str, &str)] = &[
    ("GITHUB_PERSONAL_ACCESS_TOKEN", "ghp_example123"),
    ("DOCS_TOKEN", "docs-example-456"),
];

/// `escadre import --provider kimi --path ~/agents/reviewer <args>`.
fn import(p: &Project, tools: &Tools, args: &[&str]) -> Command {
    import_path(p, tools, "kimi", args)
}

/// §8.3's example applied in `~/agents/reviewer`, then left without `escadre.yaml`, with the
/// fake `kimi` on `PATH`.
fn applied_elsewhere() -> (Project, Tools) {
    let tools = Tools::new(&["kimi"]);
    let p = written_elsewhere_with_values(&config(), &tools, VALUES);
    (p, tools)
}

/// `escadre <args>` in `p`, with the fake `kimi` on `PATH` and the imported values set.
fn escadre(p: &Project, tools: &Tools, args: &[&str]) -> Command {
    let mut cmd = p.escadre_with(tools);
    cmd.envs(IMPORTED_VALUES.iter().copied()).args(args);
    cmd
}

#[test]
fn imports_the_workspace_it_wrote_and_plans_no_changes() {
    let (p, tools) = applied_elsewhere();
    let w = p.home.path().join("agents/reviewer");
    let before = files_under(&w);
    let inspected = format!(
        "{LITERAL}{}{}",
        stored_in_plaintext("", IMPORTED_NAMES),
        untrusted("")
    );
    import(&p, &tools, &[])
        .assert()
        .code(0)
        .stderr(inspected.clone())
        .stdout(format!("{PREVIEW}{VARIABLES}{SUMMARY}{HINT}"));
    assert_eq!(
        files_under(p.dir.path()),
        files(&[]),
        "the preview writes nothing"
    );
    // With `--yes`, the listing's warning shows again after the import (as in `pi.rs`).
    import(&p, &tools, &["--yes"])
        .assert()
        .code(0)
        .stderr(format!("{inspected}{LITERAL}"))
        .stdout(format!("{PREVIEW}{VARIABLES}{SUMMARY}{IMPORTED}"));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    assert_eq!(p.read("roles/reviewer.md"), EXAMPLE_ROLE);
    assert_eq!(p.read("skills/code-review/SKILL.md"), EXAMPLE_SKILL);
    assert_eq!(files_under(&w), before, "not a byte of the agent changed");
    let checked = format!(
        "{IMPORTED_CHECKED}{}",
        stored_in_plaintext("", IMPORTED_NAMES)
    );
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr(checked)
        .stdout(NO_CHANGES);
    escadre(&p, &tools, &["drift"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_DRIFT);
    // `doctor` is the one command here that runs `detect`, and it checks the moved values as the
    // variables `apply` needs (§3.5).
    escadre(&p, &tools, &["doctor"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!("\n  ✓ escadre.yaml is valid (1 agent)\n{IMPORTED_CHECKED}  ✓ .escadre/state.json is readable (1 agent) and not in use\n  ✓ variables are set: GITHUB_PERSONAL_ACCESS_TOKEN, DOCS_TOKEN\n  ✓ kimi 2.5.2 on this machine\n{}\n  All checks passed, 3 warnings.\n", stored_in_plaintext("", IMPORTED_NAMES)));
    let runs: Vec<String> = tools.runs().into_iter().map(|run| run.args).collect();
    assert_eq!(runs, ["--version"], "doctor ran kimi once");
    tools.assert_only_version();
}

#[test]
fn refuses_a_hand_made_workspace_without_a_tools_list_and_changes_nothing() {
    let p = empty_project();
    let tools = Tools::new(&["kimi"]);
    // Kimi's own agent file format, with no tools list, so the agent gets Kimi's default tools.
    write_files(
        &p.home.path().join("agents/reviewer"),
        &[(
            ".kimi-code/agents/reviewer.md",
            "---\nname: reviewer\ndescription: Reviews pull requests.\n---\n\nYou review pull requests.\n",
        )],
    );
    let home = p.home_snapshot();
    // Its own description and the lists Escadre always writes are rows too; the preview shows
    // the first, and `--json` all four.
    let refused = "\n  ✕ reviewer  kimi  ~/agents/reviewer\n      .kimi-code/agents/reviewer.md has a description Escadre doesn't write\n        → set description: \"Managed by Escadre. Edit escadre.yaml instead.\", then rerun escadre import\n      and 3 more: run escadre import reviewer to see them\n\n  1 can't be imported\n";
    for args in [&[][..], &["--yes"][..]] {
        import(&p, &tools, args)
            .assert()
            .code(0)
            .stderr("")
            .stdout(refused);
    }
    let label = ".kimi-code/agents/reviewer.md";
    let out = import(&p, &tools, &["--json"]).output().unwrap();
    assert_eq!(
        blocked_reasons(&out),
        serde_json::json!([
            { "label": label, "message": "has a description Escadre doesn't write", "fix": "set description: \"Managed by Escadre. Edit escadre.yaml instead.\", then rerun escadre import" },
            { "label": label, "message": "has no tools list, so kimi gives it its default tools, and Escadre always writes one", "fix": "leave this agent out of Escadre for now" },
            { "label": label, "message": "has no subagents list, and Escadre always writes subagents: []", "fix": "set subagents: [], then rerun escadre import" },
            { "label": label, "message": "has no disallowedTools list, and Escadre always writes one", "fix": "add disallowedTools: [], then rerun escadre import" }
        ])
    );
    assert_eq!(std::fs::read_dir(p.dir.path()).unwrap().count(), 0);
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    assert_eq!(tools.runs(), [], "Escadre never runs kimi");
}

#[test]
fn imports_a_reformatted_workspace_with_its_formatting_update_and_apply_rewrites_it() {
    let (p, tools) = applied_elsewhere();
    let mcp_json = p.home.path().join("agents/reviewer/.kimi-code/mcp.json");
    // The same servers and values, compact, keys reordered, with the transport Kimi infers and no
    // final newline. Servers keep their order, which is the imported tools' order.
    std::fs::write(
        &mcp_json,
        r#"{"mcpServers":{"github":{"env":{"GITHUB_PERSONAL_ACCESS_TOKEN":"ghp_example123"},"transport":"stdio","args":["-y","@modelcontextprotocol/server-github"],"command":"npx"},"docs":{"headers":{"Authorization":"Bearer docs-example-456"},"url":"https://mcp.example.com/mcp"}}}"#,
    )
    .unwrap();
    let preview = format!("{PREVIEW}      ~ .kimi-code/mcp.json  {REWRITE}\n");
    let inspected = format!(
        "{LITERAL}{}{}",
        stored_in_plaintext("", IMPORTED_NAMES),
        untrusted("")
    );
    import(&p, &tools, &[])
        .assert()
        .code(0)
        .stderr(inspected.clone())
        .stdout(format!("{preview}{VARIABLES}{SUMMARY}{HINT}"));
    // With `--yes`, the listing's warning shows again after the import (as in `pi.rs`).
    import(&p, &tools, &["--yes"])
        .assert()
        .code(0)
        .stderr(format!("{inspected}{LITERAL}"))
        .stdout(format!(
            "{preview}{VARIABLES}{SUMMARY}\n  ✓ reviewer  kimi  imported\n\n  ~ reviewer  .kimi-code/mcp.json  {REWRITE}\n\n  Done. 1 imported. Set the variables above before you run escadre apply.\n"
        ));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    let checked = format!(
        "{IMPORTED_CHECKED}{}",
        stored_in_plaintext("", IMPORTED_NAMES)
    );
    let update = "\n  ~ reviewer  kimi  update\n      ~ .kimi-code/mcp.json\n\n  1 to update\n";
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr(checked.clone())
        .stdout(update);
    escadre(&p, &tools, &["drift"])
        .assert()
        .code(0)
        .stderr(IMPORTED_CHECKED)
        .stdout(NO_DRIFT);
    escadre(&p, &tools, &["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(checked.clone())
        .stdout(format!(
            "{update}\n  ✓ reviewer  kimi  updated\n      → {START}\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(
        std::fs::read_to_string(&mcp_json).unwrap(),
        mcp("ghp_example123", "docs-example-456")
    );
    assert_eq!(mode(&mcp_json), 0o600);
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr(checked)
        .stdout(NO_CHANGES);
    assert_eq!(tools.runs(), [], "Escadre never runs kimi");
}

#[test]
fn imports_the_values_as_variables_and_never_shows_them() {
    let tools = Tools::new(&["kimi"]);
    let p = written_elsewhere_with_values(&config(), &tools, CANARIES);
    let importing = |args: &[&str]| import(&p, &tools, args);
    // The values are in `vars`, and the document says only where they were.
    let (code, json, _) = checked(&importing, &["--json"]);
    assert_eq!(code, Some(0));
    let document: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        document["variables"],
        serde_json::json!([
            { "name": "GITHUB_PERSONAL_ACCESS_TOKEN", "from": "~/agents/reviewer/.kimi-code/mcp.json (mcpServers.github.env.GITHUB_PERSONAL_ACCESS_TOKEN)" },
            { "name": "DOCS_TOKEN", "from": "~/agents/reviewer/.kimi-code/mcp.json (mcpServers.docs.headers.Authorization)" }
        ])
    );
    assert_eq!(checked(&importing, &[]).0, Some(0));
    assert_eq!(checked(&importing, &["--yes"]).0, Some(0));
    assert_eq!(
        holding_canaries(p.dir.path(), &[]),
        Vec::<String>::new(),
        "escadre.yaml, the role, the skill and state hold no value"
    );
    assert_eq!(
        holding_canaries(p.home.path(), &[]),
        ["agents/reviewer/.kimi-code/mcp.json"]
    );
    // Set under their new names, the values are what `mcp.json` holds.
    let renamed = [
        ("GITHUB_PERSONAL_ACCESS_TOKEN", "ghp-canary-71c2e0aa"),
        ("DOCS_TOKEN", "docs-canary-3b9f11"),
    ];
    let set = |args: &[&str]| {
        let mut cmd = p.escadre_with(&tools);
        cmd.envs(renamed).args(args);
        cmd
    };
    let (code, stdout, _) = checked(&set, &["plan"]);
    assert_eq!((code, stdout.as_str()), (Some(0), NO_CHANGES));
    assert_eq!(tools.runs(), [], "Escadre never runs kimi");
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

/// The applied workspace's `mcp.json`, as `apply` wrote it with §8.3's values.
fn written_mcp() -> String {
    mcp("ghp_example123", "docs-example-456")
}

/// M8 spec §8.9, DECISIONS 115: an agent file or `mcp.json` that Escadre wouldn't write as it is
/// gives its one row, in the preview, in `--json` and with `--yes`, and nothing is imported.
#[test]
fn refuses_an_agent_file_or_mcp_json_it_wouldn_t_write_and_changes_nothing() {
    let written = written_mcp();
    for (file, original, from, to, message, fix) in [
        (
            ".kimi-code/agents/reviewer.md",
            AGENT_FILE,
            "\"ReadMediaFile\", ",
            "\"ReadMediaFile\", \"Bash\", ",
            "lists Bash in both tools and disallowedTools, so kimi turns it off",
            "remove it from tools, then rerun escadre import",
        ),
        (
            ".kimi-code/mcp.json",
            written.as_str(),
            "\"url\": \"https://mcp.example.com/mcp\",",
            "\"command\": \"npx\",\n      \"url\": \"https://mcp.example.com/mcp\",",
            "server docs sets both command and url",
            "keep the one the server uses, then rerun escadre import",
        ),
        (
            ".kimi-code/mcp.json",
            written.as_str(),
            "\"ghp_example123\"",
            "\"x ghp_abcdefghijklmnopqrstuvwxyz0123456789\"",
            "server github keeps text that looks like a secret in env GITHUB_PERSONAL_ACCESS_TOKEN, and Escadre can't make it a variable (it isn't shown)",
            "leave this agent out of Escadre for now",
        ),
    ] {
        let (p, tools) = applied_elsewhere();
        let w = p.home.path().join("agents/reviewer");
        assert!(original.contains(from), "{from}");
        write_files(&w, &[(file, &original.replace(from, to))]);
        let before = files_under(&w);
        let home = p.home_snapshot();
        let refused = format!(
            "\n  ✕ reviewer  kimi  ~/agents/reviewer\n      {file} {message}\n        → {fix}\n\n  1 can't be imported\n"
        );
        for args in [&[][..], &["--yes"][..]] {
            let out = import(&p, &tools, args).output().unwrap();
            assert_eq!(
                (
                    out.status.code(),
                    String::from_utf8(out.stdout).unwrap(),
                    String::from_utf8(out.stderr).unwrap()
                ),
                (Some(0), refused.clone(), String::new()),
                "{args:?}"
            );
        }
        let out = import(&p, &tools, &["--json"]).output().unwrap();
        assert_eq!(
            blocked_reasons(&out),
            serde_json::json!([{ "label": file, "message": message, "fix": fix }])
        );
        assert!(!p.path("escadre.yaml").exists(), "nothing was imported");
        assert_eq!(files_under(&w), before, "not a byte of the agent changed");
        assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
        assert_eq!(tools.runs(), [], "Escadre never runs kimi");
    }
}

/// DECISIONS 80, 82, 97, 114, 115: a rule, a front matter key, a subagent, the agent's name, an
/// env key, a header name, a server name, a transport and a server key holding a token are named
/// by their place only, in the preview, in `--json` and after `--yes`; a hidden name never names
/// the agent; and none of them reaches `escadre.yaml`.
#[test]
fn hides_a_name_key_or_rule_that_looks_like_a_secret() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let hidden = "(it looks like it holds a secret, so it isn't shown)";
    let written = written_mcp();
    let agent = ".kimi-code/agents/reviewer.md";
    let mcp_json = ".kimi-code/mcp.json";
    for (file, original, from, to, name, row) in [
        (
            agent,
            AGENT_FILE,
            "\"mcp__docs__*\"]",
            format!("\"mcp__docs__*\", \"mcp__github__x_{token}\"]"),
            "reviewer",
            format!("{agent} has a rule that looks like it holds a secret, so it isn't shown"),
        ),
        (
            agent,
            AGENT_FILE,
            "\"mcp__github__merge*pull*request\"]",
            format!("\"mcp__github__merge*pull*request\", \"mcp__github__x_{token}\"]"),
            "reviewer",
            format!("{agent} has a rule that looks like it holds a secret, so it isn't shown"),
        ),
        (
            agent,
            AGENT_FILE,
            "subagents: []\n",
            format!("subagents: []\nx_{token}: 1\n"),
            "reviewer",
            format!("{agent} holds settings Escadre doesn't manage {hidden}"),
        ),
        (
            agent,
            AGENT_FILE,
            "subagents: []",
            format!("subagents: [x_{token}]"),
            "reviewer",
            format!("{agent} lets the agent spawn subagents, and Escadre writes none {hidden}"),
        ),
        (
            agent,
            AGENT_FILE,
            "name: reviewer",
            format!("name: x_{token}"),
            "agent-1",
            format!("{agent} has a name that looks like it holds a secret, so it isn't shown"),
        ),
        (
            mcp_json,
            written.as_str(),
            "\"GITHUB_PERSONAL_ACCESS_TOKEN\"",
            format!("\"X_{token}\": \"v\",\n        \"GITHUB_PERSONAL_ACCESS_TOKEN\""),
            "reviewer",
            format!(
                "{mcp_json} server github has an env key that looks like it holds a secret, so it isn't shown"
            ),
        ),
        (
            mcp_json,
            written.as_str(),
            "\"Authorization\"",
            format!("\"X-{token}\""),
            "reviewer",
            format!(
                "{mcp_json} server docs has a header name that looks like it holds a secret, so it isn't shown"
            ),
        ),
        (
            mcp_json,
            written.as_str(),
            "\"docs\": {",
            format!("\"x-{token}\": {{\"command\": \"x\"}},\n    \"docs\": {{"),
            "reviewer",
            format!("{mcp_json} has a server name Escadre can't use {hidden}"),
        ),
        (
            mcp_json,
            written.as_str(),
            "\"url\": \"https://mcp.example.com/mcp\",",
            format!(
                "\"transport\": \"x_{token}\",\n      \"url\": \"https://mcp.example.com/mcp\","
            ),
            "reviewer",
            format!("{mcp_json} server docs uses a transport Escadre doesn't write {hidden}"),
        ),
        (
            mcp_json,
            written.as_str(),
            "\"command\": \"npx\",",
            format!("\"command\": \"npx\",\n      \"x_{token}\": 1,"),
            "reviewer",
            format!("{mcp_json} server github uses settings Escadre doesn't manage {hidden}"),
        ),
    ] {
        let (p, tools) = applied_elsewhere();
        let w = p.home.path().join("agents/reviewer");
        assert!(original.contains(from), "{from}");
        write_files(&w, &[(file, &original.replace(from, &to))]);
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
                assert_eq!(candidates[0]["agent"], name, "{document}");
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
                    stdout.starts_with(&format!("\n  ✕ {name}  kimi  ~/agents/reviewer\n")),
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
        assert_eq!(tools.runs(), [], "Escadre never runs kimi");
    }
}

/// R26: a second agent file beside the one Escadre manages in a workspace is a new agent under
/// its own name, never the managed one, so M1's check that two agents don't share a workspace
/// refuses it, and the managed agent, `escadre.yaml` and state stay as they are.
#[test]
fn reads_a_second_agent_file_beside_a_managed_one_as_another_agent() {
    // The configuration import gives back, so the second agent's tools match it.
    let p = example_project(IMPORTED_CONFIG);
    let tools = Tools::new(&["kimi"]);
    let out = p
        .escadre_with(&tools)
        .envs(IMPORTED_VALUES.iter().copied())
        .args(["apply", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let w = p.home.path().join("agents/reviewer");
    write_files(
        &w,
        &[(
            ".kimi-code/agents/helper.md",
            &AGENT_FILE.replace("name: reviewer", "name: helper"),
        )],
    );
    let project = files_under(p.dir.path());
    let before = files_under(&w);
    let home = p.home_snapshot();
    let importing = |args: &[&str]| {
        let mut cmd = import(&p, &tools, args);
        cmd.envs(IMPORTED_VALUES.iter().copied());
        cmd
    };
    let mut outputs = Vec::new();
    for args in [&[][..], &["--yes"][..]] {
        let out = importing(args).output().unwrap();
        outputs.push((
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        ));
    }
    let refused = "\n  ✕ helper    kimi  ~/agents/reviewer\n      reviewer and helper both write .kimi-code/mcp.json\n        → give each agent its own workspace\n  = reviewer  kimi  ~/agents/reviewer  (already managed)\n\n  1 already managed, 1 can't be imported\n";
    for output in &outputs {
        assert_eq!(output, &(Some(0), refused.to_string(), String::new()));
    }
    let out = importing(&["--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        out.stderr.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document["candidates"],
        serde_json::json!([
            {
                "agent": "helper", "provider": "kimi", "native": "~/agents/reviewer",
                "action": "blocked", "applied": false,
                "reasons": [{ "label": "", "message": "reviewer and helper both write .kimi-code/mcp.json", "fix": "give each agent its own workspace" }]
            },
            {
                "agent": "reviewer", "provider": "kimi", "native": "~/agents/reviewer",
                "action": "managed", "applied": false
            }
        ])
    );
    assert_eq!(files_under(p.dir.path()), project, "escadre.yaml and state");
    assert_eq!(
        files_under(&w),
        before,
        "not a byte of either agent changed"
    );
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    assert_eq!(tools.runs(), [], "Escadre never runs kimi");
}
