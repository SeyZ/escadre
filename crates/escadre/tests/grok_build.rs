//! `provider: grok-build` end to end (M8 spec §0, §9, §13): §9.3's example through `validate`,
//! `plan`, `apply`, `drift` and `destroy`, on this machine and through the fake `ssh`, writing
//! nothing outside its workspace and never running `grok`; then imported back with `--path`.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use assert_cmd::Command;
use common::{
    EXAMPLE_INSTRUCTIONS, EXAMPLE_ROLE, EXAMPLE_SKILL, Fleet, Place, Project, Snapshot, Tools,
    empty_project, example_config, example_project, example_sources, files, files_under,
    import_path, on_one_host, write_files, written_elsewhere,
};

/// §9.3's `.grok/config.toml`.
const CONFIG: &str = r#"# Managed by Escadre. Edit escadre.yaml instead.

[permission]
allow = ["MCPTool(github__get_pull_request)"]
ask = ["MCPTool(github__add_issue_comment)"]
deny = ["MCPTool(github__merge_pull_request)"]

[mcp_servers.github]
command = "npx"
args = ["-y", "@modelcontextprotocol/server-github"]
env = { GITHUB_PERSONAL_ACCESS_TOKEN = "${GITHUB_TOKEN}" }

[mcp_servers.docs]
url = "https://mcp.example.com/mcp"
headers = { Authorization = "Bearer ${DOCS_TOKEN}" }
"#;

const VALID: &str = "\n  ✓ escadre.yaml is valid (1 agent)\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";
const NO_DRIFT: &str = "\n  No drift. Everything matches the last apply.\n";

/// §9.3's example: §2.8's agent keeping both tools, with `files.read`, `web.search` and
/// `github.get_pull_request` allowed, `github.add_issue_comment` asked and
/// `github.merge_pull_request` denied.
fn config() -> String {
    example_config(
        "grok-build",
        None,
        &["github", "docs"],
        &[
            ("allow", "files.read, web.search, github.get_pull_request"),
            ("ask", "github.add_issue_comment"),
            ("deny", "github.merge_pull_request"),
        ],
    )
}

/// What `inspect` adds while state has no record of the agent (§9.3, §9.8): Grok Build loads
/// what Escadre writes only once you trust `W`. `host` is empty here, or ` on <host>`.
fn needs_trust(host: &str) -> String {
    format!(
        "  ! reviewer{host}: grok-build loads reviewer's AGENTS.md, skills and MCP servers only once you trust ~/agents/reviewer\n    → trust the folder when grok asks, or start it with grok --trust\n"
    )
}

/// §9.2's files in `W`, with §9.3's bytes.
fn written() -> BTreeMap<String, String> {
    files(&[
        (".grok/config.toml", CONFIG),
        (".grok/skills/code-review/SKILL.md", EXAMPLE_SKILL),
        ("AGENTS.md", EXAMPLE_INSTRUCTIONS),
    ])
}

/// §13's run of §9.3's example: exactly its diagnostics and files, `No changes` and no drift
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
    // §9.3: no diagnostic from `validate`.
    escadre(&["validate"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(VALID);
    let plan = format!(
        "\n  + reviewer  grok-build  create{on}\n      + allow  files.read\n      + allow  web.search\n      + allow  github.get_pull_request\n      + ask    github.add_issue_comment\n      + deny   github.merge_pull_request\n\n  1 to create\n"
    );
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(needs_trust(host))
        .stdout(plan.clone());
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(needs_trust(host))
        .stdout(format!(
            "{plan}\n  ✓ reviewer  grok-build  created{on}\n\n  Done. 1 created.\n"
        ));
    assert_eq!(files_under(&w), written());
    let applied = Snapshot::of(home);
    before.assert_changed_only_under(&applied, &[&w]);
    // Trusting `W` only concerns the first apply.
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
    // You let the agent merge pull requests without asking.
    let config_toml = w.join(".grok/config.toml");
    std::fs::write(
        &config_toml,
        CONFIG
            .replace(
                "allow = [\"MCPTool(github__get_pull_request)\"]",
                "allow = [\"MCPTool(github__get_pull_request)\", \"MCPTool(github__merge_pull_request)\"]",
            )
            .replace("deny = [\"MCPTool(github__merge_pull_request)\"]\n", ""),
    )
    .unwrap();
    escadre(&["drift"])
        .assert()
        .code(2)
        .stderr("")
        .stdout(format!(
            "\n  ~ reviewer  {label}.grok/config.toml  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n"
        ));
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "\n  ~ reviewer  grok-build  update{on}\n      ~ {label}.grok/config.toml  (changed outside Escadre)\n\n  1 to update\n\n  ✓ reviewer  grok-build  updated{on}\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&config_toml).unwrap(), CONFIG);
    escadre(&["destroy", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "\n  - reviewer  grok-build  destroy{on}\n\n  1 to destroy\n\n  ✓ reviewer  grok-build  destroyed{on}\n\n  Done. 1 destroyed.\n"
        ));
    // Every file is gone, and `.grok/` with them (§2.2).
    assert_eq!(std::fs::read_dir(&w).unwrap().count(), 0);
    let destroyed = Snapshot::of(home);
    applied.assert_changed_only_under(&destroyed, &[&w]);
    assert_eq!(before.changed(&destroyed), Vec::<PathBuf>::new());
}

#[test]
fn applies_section_9_3_s_example_and_destroys_it() {
    let p = example_project(&config());
    let tools = Tools::new(&["grok"]);
    let escadre = |args: &[&str]| {
        let mut cmd = p.escadre_with(&tools);
        cmd.args(args);
        cmd
    };
    applies_and_destroys(&Place::here(&escadre, p.home.path()));
    assert_eq!(tools.runs(), [], "Escadre never runs grok");
}

#[test]
fn applies_section_9_3_s_example_on_a_host_and_destroys_it() {
    let f = Fleet::new(&on_one_host(&config()));
    example_sources(f.project.dir.path());
    let tools = Tools::new(&[]);
    tools.install(&f.root.path().join("ci-1.internal/bin"), "grok");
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
    assert_eq!(tools.runs(), [], "Escadre never runs grok");
}

/// The preview of importing the workspace §9.3's example wrote: the role, skill and both tools
/// come back, with every right, `files.read` and `web.search` allowed as §9.9 maps them.
const PREVIEW: &str = "\n  + reviewer  grok-build  ~/agents/reviewer\n      + allow  files.read\n      + allow  web.search\n      + allow  github.get_pull_request\n      + ask    github.add_issue_comment\n      + deny   github.merge_pull_request\n      + roles/reviewer.md\n      + skills/code-review/\n      + tools.github\n      + tools.docs\n\n  1 to import\n";
const HINT: &str = "  Run escadre import --yes to bring it under management.\n";
const IMPORTED: &str = "\n  ✓ reviewer  grok-build  imported\n\n  Done. 1 imported.\n";
/// The `escadre.yaml` import writes for it.
const IMPORTED_CONFIG: &str = "version: 1\n\ntools:\n  github:\n    command: npx\n    args: [-y, \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n  docs:\n    url: \"https://mcp.example.com/mcp\"\n    headers:\n      Authorization: \"Bearer ${DOCS_TOKEN}\"\n\nagents:\n  reviewer:\n    provider: grok-build\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    tools: [github, docs]\n    rights:\n      allow: [files.read, web.search, github.get_pull_request]\n      ask: [github.add_issue_comment]\n      deny: [github.merge_pull_request]\n";
/// `import/literal-value` for the `-y` the github server passes (M7 §7.4, R24).
const LITERAL: &str = "  ! reviewer: tools.github.args stays as text in escadre.yaml\n    → make it a variable if it's a secret\n";
const REWRITE: &str = "(Escadre will rewrite its formatting on the next apply)";

/// `escadre import --provider grok-build --path ~/agents/reviewer <args>`.
fn import(p: &Project, tools: &Tools, args: &[&str]) -> Command {
    import_path(p, tools, "grok-build", args)
}

/// §9.3's example applied in `~/agents/reviewer`, then left without `escadre.yaml`, with the
/// fake `grok` on `PATH`.
fn applied_elsewhere() -> (Project, Tools) {
    let tools = Tools::new(&["grok"]);
    let p = written_elsewhere(&config(), &tools);
    (p, tools)
}

/// `escadre <args>` in `p`, with the fake `grok` on `PATH`.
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
        .stderr("")
        .stdout(NO_CHANGES);
    escadre(&p, &tools, &["drift"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_DRIFT);
    // `doctor` is the one command here that runs `detect`, and it finds the header's
    // `DOCS_TOKEN` unset where you run `grok` (§3.5).
    escadre(&p, &tools, &["doctor"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n  ✓ .escadre/state.json is readable (1 agent) and not in use\n  ! DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs  escadre.yaml:12:7\n    → export it where you run grok\n  ✓ grok-build 1.0.77 on this machine\n  ✓ 1 agent checked where it runs, nothing to report\n\n  All checks passed, 1 warning.\n");
    let runs: Vec<String> = tools.runs().into_iter().map(|run| run.args).collect();
    assert_eq!(runs, ["--version"], "doctor ran grok once");
    tools.assert_only_version();
}

#[test]
fn refuses_a_hand_made_workspace_without_agents_md_and_changes_nothing() {
    let p = empty_project();
    let tools = Tools::new(&["grok"]);
    // Shell commands and edits allowed in Grok Build's own form, so only the missing `AGENTS.md`
    // blocks.
    write_files(
        &p.home.path().join("agents/reviewer"),
        &[(
            ".grok/config.toml",
            "[permission]\nallow = [\"Bash\", \"Edit\"]\n",
        )],
    );
    let home = p.home_snapshot();
    let refused = "\n  ✕ reviewer  grok-build  ~/agents/reviewer\n      AGENTS.md is missing, and Escadre writes the role there\n        → create it with the agent's instructions\n\n  1 can't be imported\n";
    for args in [&[][..], &["--yes"][..]] {
        import(&p, &tools, args)
            .assert()
            .code(0)
            .stderr("")
            .stdout(refused);
    }
    assert_eq!(std::fs::read_dir(p.dir.path()).unwrap().count(), 0);
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    assert_eq!(tools.runs(), [], "Escadre never runs grok");
}

/// §9.3's `.grok/config.toml` as you might write it by hand: no header, tables and keys in
/// another order, other quoting, indentation and comments, `env` as a sub-table and `headers` as
/// a dotted key, and no trailing newline. Rules and servers keep their order, which is the
/// imported rights' and tools' order.
const CONFIG_VARIANT: &str = r#"# reviewer's servers
[mcp_servers.github]
  args = [
    '-y',
    "@modelcontextprotocol/server-github",
  ]
  command = 'npx'   # from npm

  [mcp_servers.github.env]
  GITHUB_PERSONAL_ACCESS_TOKEN = "${GITHUB_TOKEN}"

[permission]
deny = [ "MCPTool(github__merge_pull_request)" ]
ask=["MCPTool(github__add_issue_comment)"]
allow = ["MCPTool(github__get_pull_request)",]

[mcp_servers.docs]
headers.Authorization = "Bearer ${DOCS_TOKEN}"
url = "https://mcp.example.com/mcp""#;

#[test]
fn imports_a_reformatted_workspace_with_its_formatting_update_and_apply_rewrites_it() {
    let (p, tools) = applied_elsewhere();
    let config_toml = p.home.path().join("agents/reviewer/.grok/config.toml");
    std::fs::write(&config_toml, CONFIG_VARIANT).unwrap();
    let preview = PREVIEW.replace(
        "      + tools.docs\n",
        &format!("      + tools.docs\n      ~ .grok/config.toml  {REWRITE}\n"),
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
            "{preview}\n  ✓ reviewer  grok-build  imported\n\n  ~ reviewer  .grok/config.toml  {REWRITE}\n\n  Done. 1 imported.\n"
        ));
    assert_eq!(p.read("escadre.yaml"), IMPORTED_CONFIG);
    let update = "\n  ~ reviewer  grok-build  update\n      ~ .grok/config.toml\n\n  1 to update\n";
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
            "{update}\n  ✓ reviewer  grok-build  updated\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(std::fs::read_to_string(&config_toml).unwrap(), CONFIG);
    escadre(&p, &tools, &["plan"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_CHANGES);
    assert_eq!(tools.runs(), [], "Escadre never runs grok");
}

/// The whole `import --json` document for one candidate blocked by `reasons`: exit 0, no stderr
/// and no diagnostic.
fn assert_blocked(out: &std::process::Output, reasons: serde_json::Value) {
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document,
        serde_json::json!({
            "version": 1,
            "command": "import",
            "ok": true,
            "diagnostics": [],
            "candidates": [{
                "agent": "reviewer",
                "provider": "grok-build",
                "native": "~/agents/reviewer",
                "action": "blocked",
                "applied": false,
                "reasons": reasons
            }]
        })
    );
}

/// `config` with `from` replaced by `to`, written over the applied workspace's
/// `.grok/config.toml`; then the preview and `--yes` print exactly `row` and `fix` as the
/// candidate's one reason, `--json` gives exactly that reason, and nothing changes: no
/// `escadre.yaml`, the workspace and the home as they were, and `grok` never run. Returns
/// everything the runs printed.
fn refuses(from: &str, to: &str, message: &str, fix: &str) -> String {
    let (p, tools) = applied_elsewhere();
    let w = p.home.path().join("agents/reviewer");
    assert!(CONFIG.contains(from), "{from}");
    write_files(&w, &[(".grok/config.toml", &CONFIG.replace(from, to))]);
    let before = files_under(&w);
    let home = p.home_snapshot();
    let refused = format!(
        "\n  ✕ reviewer  grok-build  ~/agents/reviewer\n      .grok/config.toml {message}\n        → {fix}\n\n  1 can't be imported\n"
    );
    let mut all = String::new();
    for args in [&[][..], &["--yes"][..]] {
        let out = import(&p, &tools, args).output().unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        assert_eq!(
            (out.status.code(), stdout.as_str(), stderr.as_str()),
            (Some(0), refused.as_str(), ""),
            "{args:?}"
        );
        all += &stdout;
    }
    let out = import(&p, &tools, &["--json"]).output().unwrap();
    all += &String::from_utf8_lossy(&out.stdout);
    assert_blocked(
        &out,
        serde_json::json!([{ "label": ".grok/config.toml", "message": message, "fix": fix }]),
    );
    assert!(!p.path("escadre.yaml").exists(), "nothing was imported");
    assert_eq!(files_under(&w), before, "not a byte of the agent changed");
    assert_eq!(home.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
    assert_eq!(tools.runs(), [], "Escadre never runs grok");
    all
}

/// M8 spec §9.9, DECISIONS 103, 120 (b), R27: a `.grok/config.toml` that Escadre wouldn't write as it is
/// gives its one row, in the preview, in `--json` and with `--yes`, and nothing is imported.
#[test]
fn refuses_a_config_it_wouldn_t_write_and_changes_nothing() {
    let remove = "remove it, then rerun escadre import";
    for (from, to, message, fix) in [
        (
            "deny = [\"MCPTool(github__merge_pull_request)\"]",
            "deny = [\"MCPTool(github__merge_pull_request)\", \"Bash(rm -rf *)\"]",
            "denies Bash(rm -rf *), which Escadre can't write on grok-build",
            "leave this agent out of Escadre for now",
        ),
        (
            "allow = [\"MCPTool(github__get_pull_request)\"]",
            "allow = [\"Bash(git *)\", \"MCPTool(github__get_pull_request)\"]",
            "has a rule Escadre can't express: Bash(git *)",
            remove,
        ),
        (
            "allow = [\"MCPTool(github__get_pull_request)\"]",
            "allow = [\"MCPTool(github__get_pull_request)\", \"MCPTool(jira__get_issue)\"]",
            "allows MCPTool(jira__get_issue), but has no server jira",
            remove,
        ),
        (
            "url = \"https://mcp.example.com/mcp\"",
            "url = \"${DOCS_URL:-https://mcp.example.com/mcp}\"",
            "server docs uses a default Escadre can't express: ${DOCS_URL:-…}",
            "drop the :- part",
        ),
        (
            "deny = [\"MCPTool(github__merge_pull_request)\"]",
            "deny = [\"MCPTool(github__merge_pull_request)\", \"MCPTool(docs__*)\"]",
            "denies MCPTool(docs__*) but leaves server docs on, and Escadre turns it off",
            "add enabled = false to [mcp_servers.docs], then rerun escadre import",
        ),
        (
            "\"${GITHUB_TOKEN}\"",
            "\"not-a-real-token\"",
            "mcp_servers.github keeps a secret in the file: env GITHUB_PERSONAL_ACCESS_TOKEN",
            "replace it with \"${GITHUB_PERSONAL_ACCESS_TOKEN}\", then export that variable where you run grok",
        ),
    ] {
        refuses(from, to, message, fix);
    }
}

/// DECISIONS 80, 82, 94, 107, 120: a rule, a server name, an env key, a header name, a setting,
/// a server's setting, a command and a url holding a token are named by their place only, in the
/// preview, in `--json` and after `--yes`, and none of them reaches `escadre.yaml`.
#[test]
fn hides_a_name_key_or_rule_that_looks_like_a_secret() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let hidden = "(it looks like it holds a secret, so it isn't shown)";
    let rule = "has a rule that looks like it holds a secret, so it isn't shown";
    let rule_fix = "if it holds a secret, remove it from the tool's settings and add it to escadre.yaml as a variable; otherwise leave this agent out of Escadre for now";
    let unmanaged = format!("holds settings Escadre doesn't manage {hidden}");
    let remove = "remove them, then rerun escadre import";
    for (from, to, message, fix) in [
        (
            "allow = [\"MCPTool(github__get_pull_request)\"]".to_string(),
            format!("allow = [\"MCPTool(github__get_pull_request)\", \"MCPTool(github__x_{token})\"]"),
            rule.to_string(),
            rule_fix.to_string(),
        ),
        (
            "ask = [\"MCPTool(github__add_issue_comment)\"]".to_string(),
            format!("ask = [\"MCPTool(github__add_issue_comment)\", \"MCPTool(github__x_{token})\"]"),
            rule.to_string(),
            rule_fix.to_string(),
        ),
        (
            "deny = [\"MCPTool(github__merge_pull_request)\"]".to_string(),
            format!("deny = [\"MCPTool(github__merge_pull_request)\", \"MCPTool(github__x_{token})\"]"),
            rule.to_string(),
            rule_fix.to_string(),
        ),
        (
            "[mcp_servers.docs]".to_string(),
            format!("[mcp_servers.x-{token}]\ncommand = \"x\"\n\n[mcp_servers.docs]"),
            format!("has a server name Escadre can't use {hidden}"),
            "rename it with lowercase letters, digits and dashes (not shell, files or web)".to_string(),
        ),
        (
            "env = { GITHUB_PERSONAL_ACCESS_TOKEN".to_string(),
            format!("env = {{ X_{token} = \"v\", GITHUB_PERSONAL_ACCESS_TOKEN"),
            "mcp_servers.github has an env key that looks like it holds a secret, so it isn't shown".to_string(),
            "rename it, then rerun escadre import".to_string(),
        ),
        (
            "headers = { Authorization".to_string(),
            format!("headers = {{ X-{token} = \"v\", Authorization"),
            "mcp_servers.docs has a header name that looks like it holds a secret, so it isn't shown".to_string(),
            "rename it, then rerun escadre import".to_string(),
        ),
        (
            "[permission]".to_string(),
            format!("x_{token} = 1\n\n[permission]"),
            unmanaged.clone(),
            remove.to_string(),
        ),
        (
            "command = \"npx\"".to_string(),
            format!("command = \"npx\"\nx_{token} = 1"),
            unmanaged.clone(),
            remove.to_string(),
        ),
        (
            "command = \"npx\"".to_string(),
            format!("command = \"x-{token}\""),
            "mcp_servers.github has a command that looks like it holds a secret, so it isn't shown".to_string(),
            "pass it through an environment variable, then rerun escadre import".to_string(),
        ),
        (
            "url = \"https://mcp.example.com/mcp\"".to_string(),
            format!("url = \"https://mcp.example.com/{token}\""),
            "mcp_servers.docs has a credential in its url".to_string(),
            "replace it with ${DOCS_TOKEN}, then export that variable where you run grok".to_string(),
        ),
    ] {
        let all = refuses(&from, &to, &message, &fix);
        for part in [token.to_string(), token.to_uppercase()] {
            assert!(!all.contains(&part), "{all}");
        }
    }
}

/// DECISIONS 118, 120 (a): a `GROK_HOME` folder that exists while `grok` isn't on `PATH` is named
/// through the variable when its path looks like a secret, in `doctor` and `init`, as text and as
/// JSON, and the path is never shown.
#[test]
fn names_a_grok_home_that_looks_like_a_secret_through_its_variable() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let tools = Tools::new(&[]);
    // `escadre <args>` in `p`, with `GROK_HOME` a folder of `p`'s home whose name holds the token
    // and no `grok` on `PATH`: (exit code, stdout, stderr), none of them holding the token.
    let run = |p: &Project, args: &[&str]| {
        let grok_home = p.home.path().join(format!("x-{token}"));
        std::fs::create_dir_all(&grok_home).unwrap();
        let out = p
            .escadre_with(&tools)
            .env("GROK_HOME", &grok_home)
            .args(args)
            .output()
            .unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        for text in [&stdout, &stderr] {
            for part in [token.to_string(), token.to_uppercase()] {
                assert!(!text.contains(&part), "{args:?}: {text}");
            }
        }
        (out.status.code(), stdout, stderr)
    };
    let row = "  ! the folder GROK_HOME names exists, but grok isn't on PATH\n    → add its directory to PATH\n";
    let not_on_path = serde_json::json!({
        "severity": "warning",
        "code": "grok-build/not-on-path",
        "message": "the folder GROK_HOME names exists, but grok isn't on PATH",
        "fix": "add its directory to PATH"
    });
    let p = example_project(&config());
    assert_eq!(
        run(&p, &["doctor"]),
        (
            Some(1),
            format!(
                "\n  ✓ escadre.yaml is valid (1 agent)\n  ✓ no state yet, nothing applied\n  ! DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs  escadre.yaml:10:7\n    → export it where you run grok\n  ✕ grok-build isn't installed on this machine (reviewer uses it)\n    → install it, or change the provider of reviewer\n{row}\n  1 check failed, 2 warnings.\n"
            ),
            String::new()
        )
    );
    let (code, stdout, stderr) = run(&p, &["doctor", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    let variable = "DOCS_TOKEN isn't set here, and reviewer's tool docs reads it when it runs";
    let missing = "grok-build isn't installed on this machine (reviewer uses it)";
    let install = "install it, or change the provider of reviewer";
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap(),
        serde_json::json!({
            "version": 1,
            "command": "doctor",
            "ok": false,
            "diagnostics": [
                {
                    "severity": "warning",
                    "code": "doctor/runtime-variable",
                    "message": variable,
                    "fix": "export it where you run grok",
                    "path": ["tools", "docs", "headers", "Authorization"],
                    "location": { "file": "escadre.yaml", "line": 10, "col": 7 }
                },
                { "severity": "error", "code": "doctor/not-installed", "message": missing, "fix": install },
                not_on_path
            ],
            "checks": [
                { "check": "config", "status": "ok", "message": "escadre.yaml is valid (1 agent)" },
                { "check": "state", "status": "ok", "message": "no state yet, nothing applied" },
                { "check": "variables", "status": "warning", "message": variable, "fix": "export it where you run grok" },
                { "check": "provider", "status": "failed", "message": missing, "fix": install, "provider": "grok-build" },
                {
                    "check": "provider",
                    "status": "warning",
                    "message": "the folder GROK_HOME names exists, but grok isn't on PATH",
                    "fix": "add its directory to PATH",
                    "provider": "grok-build"
                }
            ]
        })
    );
    let none = "  ! no agent tool ready on this machine, so escadre.yaml uses claude-code\n    → install Claude Code, or change provider in escadre.yaml\n";
    assert_eq!(
        run(&empty_project(), &["init"]),
        (
            Some(0),
            "\n  ✓ assistant  claude-code\n\n  Wrote escadre.yaml and roles/assistant.md. Run escadre plan to see what they set up.\n".to_string(),
            format!("  ! left grok-build out: {}{none}", row.trim_start_matches("  ! "))
        )
    );
    let (code, stdout, stderr) = run(&empty_project(), &["init", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    let detected: Vec<serde_json::Value> = [
        "claude-code",
        "codex",
        "openclaw",
        "hermes",
        "opencode",
        "pi",
        "grok-build",
    ]
    .map(|provider| serde_json::json!({ "provider": provider, "installed": false, "ready": false }))
    .into();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap(),
        serde_json::json!({
            "version": 1,
            "command": "init",
            "ok": true,
            "diagnostics": [
                {
                    "severity": "warning",
                    "code": "grok-build/not-on-path",
                    "message": "left grok-build out: the folder GROK_HOME names exists, but grok isn't on PATH",
                    "fix": "add its directory to PATH"
                },
                {
                    "severity": "warning",
                    "code": "init/none-detected",
                    "message": "no agent tool ready on this machine, so escadre.yaml uses claude-code",
                    "fix": "install Claude Code, or change provider in escadre.yaml"
                }
            ],
            "written": ["escadre.yaml", "roles/assistant.md"],
            "detected": detected
        })
    );
    assert_eq!(tools.runs(), [], "Escadre never runs grok");
}
