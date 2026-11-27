//! Owners and audiences in `plan`, `apply` and state, end to end (M9 spec §6.1, §6.3, §7.8),
//! with a local state and `ops` behind the fake `ssh`.

mod common;

use common::{Fleet, files_under};
use serde_json::{Value, json};

const OPS: &str = "targets:\n  ops:\n    hosts: [ops-1.internal]\n\n";

/// §6.1's config.
const CONFIG: &str = r#"channels:
  support:
    type: slack
    token: ${SLACK_BOT_TOKEN}
    app_token: ${SLACK_APP_TOKEN}

agents:
  support:
    provider: openclaw
    owner: "@acme/support"
    on: ops
    workspace: ~/agents/support
    model: anthropic/claude-opus-4-6
    role: ./roles/support.md
    listens: [support]
  reviewer:
    provider: claude-code
    owner: "@alice"
    audience: private
    on: ops
    workspace: ~/agents/reviewer
    role: ./roles/reviewer.md
    rights:
      allow: [files.read]
      deny: [shell]
  triager:
    provider: codex
    owner: bob@acme.com
    workspace: ./agents/triager
    role: ./roles/triager.md
"#;

/// §6.1's first plan.
const PLAN: &str = "
  + support   openclaw     create  on ops  owned by @acme/support
      + listens  support
  + reviewer  claude-code  create  on ops  owned by @alice  (private)
      + allow  files.read
      + deny   shell
  ~ triager   codex        update  owned by bob@acme.com
      + owner  bob@acme.com
  - legacy    codex        destroy  owned by @carol

  2 to create, 1 to update, 1 to destroy
";

/// What `plan` warns about with §6.1's config and no Slack token set.
const WARNINGS: &str = "  ! support: SLACK_BOT_TOKEN isn't set, so plan skips the checks that need its value  escadre.yaml:8:5
    → export it or add it to .env for a full plan; apply needs it
  ! support: SLACK_APP_TOKEN isn't set, so plan skips the checks that need its value  escadre.yaml:9:5
    → export it or add it to .env for a full plan; apply needs it
  ! triager: codex runs shell commands without asking, inside its sandbox  escadre.yaml:30:3
    → add shell to allow or deny to make this explicit
  ! support on ops-1.internal: ~/.openclaw/openclaw.json stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN  escadre.yaml:12:3
    → keep it readable only by you (Escadre writes it with mode 600)
";

const OPENCLAW_JSON: &str = "{\n  \"gateway\": {\n    \"port\": 18789\n  },\n  \"agents\": {\n    \"ownership\": \"explicit\",\n    \"entries\": {}\n  }\n}\n";
const MANAGED: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
const CODEX_TOML: &str = "# Managed by Escadre. Edit escadre.yaml instead.\n\napproval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\n";

/// A fleet with `config` after `OPS`, the three roles, and OpenClaw set up on `ops-1.internal`.
fn fleet(config: &str) -> Fleet {
    let f = Fleet::new(&format!("{OPS}{config}"));
    std::fs::create_dir_all(f.project.path("roles")).unwrap();
    for (role, text) in [
        ("support", "Answer support questions.\n"),
        ("reviewer", "Review pull requests.\n"),
        ("triager", "Triage issues.\n"),
    ] {
        std::fs::write(f.project.path(&format!("roles/{role}.md")), text).unwrap();
    }
    let openclaw = f.home("ops-1.internal").join(".openclaw/openclaw.json");
    std::fs::create_dir_all(openclaw.parent().unwrap()).unwrap();
    std::fs::write(openclaw, OPENCLAW_JSON).unwrap();
    f
}

/// `path` as Codex escapes it in a trust table's resource id.
fn percent_encoded(path: &str) -> String {
    path.bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"._~/-".contains(&b) {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect()
}

/// §6.1's state, written by hand: `triager` on `codex` without an owner, its files as Codex
/// has them, and `legacy` on `codex` owned by `@carol`.
fn with_state(f: &Fleet) {
    let dir = std::fs::canonicalize(f.project.dir.path()).unwrap();
    let workspace = dir.join("agents/triager").display().to_string();
    let home = f.project.home.path().display().to_string();
    let agents_md = format!("{MANAGED}Triage issues.\n");
    let trust = format!("[projects.\"{workspace}\"]\ntrust_level = \"trusted\"\n");
    std::fs::create_dir_all(dir.join("agents/triager/.codex")).unwrap();
    std::fs::write(dir.join("agents/triager/AGENTS.md"), &agents_md).unwrap();
    std::fs::write(dir.join("agents/triager/.codex/config.toml"), CODEX_TOML).unwrap();
    std::fs::create_dir_all(f.project.home.path().join(".codex")).unwrap();
    std::fs::write(f.project.home.path().join(".codex/config.toml"), &trust).unwrap();
    let hash = escadre_core::hash_content;
    let rights = json!({ "allow": [], "ask": [], "deny": [] });
    let state = json!({
        "version": 1,
        "agents": {
            "triager": {
                "provider": "codex",
                "workspace": workspace,
                "rights": rights,
                "resources": {
                    format!("file:{workspace}/AGENTS.md"): {
                        "label": "AGENTS.md",
                        "hash": hash(&agents_md)
                    },
                    format!("file:{workspace}/.codex/config.toml"): {
                        "label": ".codex/config.toml",
                        "hash": hash(CODEX_TOML)
                    },
                    format!("file:{home}/.codex/config.toml#projects:{}", percent_encoded(&workspace)): {
                        "label": "~/.codex/config.toml (trust)",
                        "hash": hash(&trust)
                    }
                }
            },
            "legacy": {
                "provider": "codex",
                "workspace": dir.join("agents/legacy").display().to_string(),
                "owner": "@carol",
                "rights": rights,
                "resources": {
                    format!("file:{}/agents/legacy/AGENTS.md", dir.display()): {
                        "label": "AGENTS.md",
                        "folder": dir.join("agents/legacy").display().to_string(),
                        "hash": hash(&format!("{MANAGED}Retire old issues.\n"))
                    }
                }
            }
        }
    });
    std::fs::create_dir_all(dir.join(".escadre")).unwrap();
    std::fs::write(
        dir.join(".escadre/state.json"),
        serde_json::to_string_pretty(&state).unwrap() + "\n",
    )
    .unwrap();
}

/// `reviewer` on `claude-code` on `ops`, owned by `owner`, with `audience` when set.
fn reviewer(owner: &str, audience: Option<&str>) -> String {
    let audience = audience
        .map(|a| format!("    audience: {a}\n"))
        .unwrap_or_default();
    format!(
        "agents:\n  reviewer:\n    provider: claude-code\n    owner: \"{owner}\"\n{audience}    on: ops\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    rights:\n      allow: [files.read]\n      deny: [shell]\n"
    )
}

/// §6.1's second plan.
const GRADUATION: &str = "
  ~ reviewer  claude-code  update  on ops  owned by @bob
      ~ owner  @bob  (was @alice)
      ~ audience  shared  (was private)

  1 to update
";

/// `reviewer` applied as `@alice`'s private agent, then given to `@bob` and the team.
fn graduated() -> Fleet {
    let f = fleet(&reviewer("@alice", Some("private")));
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure(&format!("{OPS}{}", reviewer("@bob", None)));
    f
}

/// The keys of `record`, in order.
fn keys(record: &Value) -> Vec<&str> {
    record
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect()
}

#[test]
fn shows_who_owns_each_agent_and_which_are_private() {
    let f = fleet(CONFIG);
    with_state(&f);
    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stderr(WARNINGS)
        .stdout(PLAN);
}

#[test]
fn prints_the_triager_change_of_the_json_plan() {
    let f = fleet(CONFIG);
    with_state(&f);
    let out = f.escadre().args(["plan", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        serde_json::to_string_pretty(&document["changes"][2]).unwrap(),
        r#"{
  "agent": "triager",
  "provider": "codex",
  "owner": "bob@acme.com",
  "audience": "shared",
  "action": "update",
  "afterCreate": false,
  "ownership": [
    {
      "sign": "+",
      "key": "owner",
      "value": "bob@acme.com"
    }
  ],
  "rights": [],
  "resources": []
}"#
    );
    let change = |i: usize| keys(&document["changes"][i]).join(" ");
    assert_eq!(
        change(0),
        "agent provider target owner audience action afterCreate rights listens resources"
    );
    assert_eq!(
        change(1),
        "agent provider target owner audience action afterCreate rights resources"
    );
    assert_eq!(
        document["changes"][1]["audience"], "private",
        "{document:#}"
    );
    assert_eq!(
        document["changes"][3],
        json!({
            "agent": "legacy",
            "provider": "codex",
            "owner": "@carol",
            "audience": "shared",
            "action": "destroy",
            "afterCreate": false,
            "rights": [],
            "resources": [{
                "id": format!("file:{}/agents/legacy/AGENTS.md", std::fs::canonicalize(f.project.dir.path()).unwrap().display()),
                "label": "AGENTS.md",
                "action": "delete"
            }]
        })
    );
}

#[test]
fn shows_a_private_agent_graduating_to_the_team_and_changing_hands() {
    let f = graduated();
    let host = f.home("ops-1.internal");
    let before = files_under(&host);
    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stderr("")
        .stdout(GRADUATION);

    let out = f.escadre().args(["plan", "--json"]).output().unwrap();
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        serde_json::to_string(&document["changes"][0]["ownership"][1]).unwrap(),
        r#"{"sign":"~","key":"audience","value":"shared","was":"private"}"#
    );

    // Apply prints its usual lines, writes nothing on the host, and records the new owner.
    f.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(format!(
            "{GRADUATION}\n  ✓ reviewer  claude-code  updated  on ops\n\n  Done. 1 updated.\n"
        ));
    assert_eq!(files_under(&host), before);
    let state: Value = serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    let record = &state["agents"]["reviewer"];
    assert_eq!(
        keys(record),
        [
            "provider",
            "target",
            "owner",
            "rights",
            "inputs",
            "resources"
        ]
    );
    assert_eq!(record["owner"], "@bob");
    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
}

#[test]
fn records_owner_and_audience_after_target_in_state() {
    let f = fleet(&reviewer("@alice", Some("private")));
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    let text = f.project.read(".escadre/state.json");
    let state: Value = serde_json::from_str(&text).unwrap();
    let record = &state["agents"]["reviewer"];
    assert_eq!(
        keys(record),
        [
            "provider",
            "target",
            "owner",
            "audience",
            "rights",
            "inputs",
            "resources"
        ]
    );
    assert!(
        text.contains("      \"target\": \"ops\",\n      \"owner\": \"@alice\",\n      \"audience\": \"private\",\n      \"rights\": {\n"),
        "{text}"
    );
}

#[test]
fn colors_ownership_with_force_color() {
    let f = fleet(CONFIG);
    with_state(&f);
    let colored = |f: &Fleet| {
        let out = f
            .escadre()
            .env_remove("NO_COLOR")
            .env("FORCE_COLOR", "1")
            .arg("plan")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(0));
        String::from_utf8(out.stdout).unwrap()
    };
    let (g, r, y, d) = (
        "\x1b[32m+\x1b[39m",
        "\x1b[31m-\x1b[39m",
        "\x1b[33m~\x1b[39m",
        |s: &str| format!("\x1b[2m{s}\x1b[22m"),
    );
    assert_eq!(
        colored(&f),
        format!(
            "
  {g} support   {}  create  {}  owned by @acme/support
      {g} listens  support
  {g} reviewer  {}  create  {}  owned by @alice  {}
      {g} allow  files.read
      {g} deny   shell
  {y} triager   {}  update  owned by bob@acme.com
      {g} owner  bob@acme.com
  {r} legacy    {}  destroy  owned by @carol

  2 to create, 1 to update, 1 to destroy
",
            d("openclaw   "),
            d("on ops"),
            d("claude-code"),
            d("on ops"),
            d("(private)"),
            d("codex      "),
            d("codex      "),
        )
    );
    assert_eq!(
        colored(&graduated()),
        format!(
            "
  {y} reviewer  {}  update  {}  owned by @bob
      {y} owner  @bob  {}
      {y} audience  shared  {}

  1 to update
",
            d("claude-code"),
            d("on ops"),
            d("(was @alice)"),
            d("(was private)"),
        )
    );
}

#[test]
fn records_an_adopted_agents_owner_and_audience_from_its_entry() {
    let p = common::project_with(
        "agents:\n  docs-bot:\n    provider: claude-code\n    owner: \"@alice\"\n    audience: private\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    rights:\n      allow: [files.read]\n      deny: [shell]\n",
    );
    // `~/agents/reviewer` as Escadre writes it, in a project Claude Code trusts.
    let workspace = p.home.path().join("agents/reviewer");
    common::write_files(
        &workspace,
        &[
            ("CLAUDE.md", &format!("{MANAGED}Review pull requests.\n")),
            (
                ".claude/settings.json",
                "{\n  \"permissions\": {\n    \"defaultMode\": \"default\",\n    \"allow\": [\n      \"Read\"\n    ],\n    \"deny\": [\n      \"Bash\"\n    ]\n  }\n}\n",
            ),
        ],
    );
    let trusted = json!({ "projects": { workspace.display().to_string(): {} } });
    std::fs::write(p.home.path().join(".claude.json"), trusted.to_string()).unwrap();
    let tools = common::Tools::new(&["claude"]);
    let out = p
        .escadre_with(&tools)
        .args(["import", "--yes"])
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0), "{stdout}");
    assert!(
        stdout.ends_with("\n  ✓ docs-bot  claude-code  adopted\n\n  Done. 1 adopted.\n"),
        "{stdout}"
    );
    let state: Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    let record = &state["agents"]["docs-bot"];
    // The file uses team features, so the record has its inputs too (M9 spec §7.8).
    assert_eq!(
        keys(record),
        [
            "provider",
            "workspace",
            "owner",
            "audience",
            "rights",
            "inputs",
            "resources"
        ]
    );
    assert_eq!(
        (&record["owner"], &record["audience"]),
        (&json!("@alice"), &json!("private"))
    );
    p.escadre_with(&tools)
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
}
