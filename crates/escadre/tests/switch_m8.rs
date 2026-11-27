//! Switching `reviewer` between `codex` and the M8 providers (M8 spec §0, §3.4, §13). `plan`
//! prints M3's two lines, `apply` keeps the file both providers write (`AGENTS.md`, or
//! `.agents/skills/` with `gemini-cli`) and writes the new provider's files before it removes
//! the old ones, the workspace's other files and your own settings stay, and the new provider's
//! first-apply `inspect` rows fire. An agent switched from `claude-code` with no `rights` never
//! gets a right wider than M6's baseline without a diagnostic that says so (§2.3, §13).

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

use common::{
    EXAMPLE_INSTRUCTIONS, EXAMPLE_SKILL, Project, Tools, example_config, example_project, files,
    files_under, write_files,
};
use escadre_codex::Codex;
use escadre_core::{
    Plan, ProviderResolver, ResolvedAgent, State, apply_plan, compute_plan, parse_right, read_state,
};
use escadre_cursor::Cursor;
use escadre_gemini_cli::GeminiCli;
use escadre_grok_build::GrokBuild;
use escadre_opencode::Opencode;
use escadre_pi::Pi;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{
    AgentSpec, Diagnostic, Error, HostInfo, Provider, ProviderContext, Result, Rights, SkillFile,
    SkillSpec,
};
use serde_json::{Value, json};
use tempfile::TempDir;

/// Your Codex config, under `HOME`, where `codex` adds its trust table (M3 §3).
const CODEX_CONFIG: &str = ".codex/config.toml";
/// What you keep in it yourself.
const YOURS: &str = "model = \"o3\"\n";
/// `codex`'s files in `W`, in render order; its trust table lives in `CODEX_CONFIG`.
const CODEX_FILES: [&str; 3] = [
    "AGENTS.md",
    ".codex/config.toml",
    ".agents/skills/code-review/SKILL.md",
];
/// `.codex/config.toml` while `files.write` asks and `web.search` is off (M3 §3).
const CODEX_READ_ONLY: &str = "# Managed by Escadre. Edit escadre.yaml instead.\n\napproval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\n";
/// The same with `files.write` allowed, where the sandbox keeps the network off while
/// `web.fetch` asks.
const CODEX_WRITE: &str = "# Managed by Escadre. Edit escadre.yaml instead.\n\napproval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"workspace-write\"\nweb_search = \"disabled\"\n\n[sandbox_workspace_write]\nnetwork_access = false\n";
/// `codex/shell-unlisted`, on `rights` (§2.8's agent, no model).
const SHELL_UNLISTED: &str =
    "  ! reviewer: codex runs shell commands without asking, inside its sandbox  escadre.yaml:19:5
    → add shell to allow or deny to make this explicit
";
/// Allowlist mode in your Cursor CLI config, which `cursor` needs to ask (§5.4, §5.8).
const ALLOWLIST: (&str, &str) = (
    ".cursor/cli-config.json",
    "{\n  \"approvalMode\": \"allowlist\"\n}\n",
);
const VALID: &str = "\n  ✓ escadre.yaml is valid (1 agent)\n";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";

/// A provider `reviewer` switches to from `codex` and back, with rights valid on both (§13).
struct Pair {
    provider: &'static str,
    rights: &'static [(&'static str, &'static str)],
    /// What `check` says on `codex` for these rights.
    on_codex: &'static str,
    /// What `check` says on `provider` for them.
    checked: &'static str,
    /// `provider`'s first-apply `inspect` rows. They fire on the switch, since state has no
    /// record of `reviewer` on `provider` yet (§2.5, §3.4), and never after.
    first_apply: &'static str,
    /// `codex`'s `.codex/config.toml` for these rights.
    codex_config: &'static str,
    /// Every file `provider` writes in `W`, in render order, the shared one included.
    files: &'static [(&'static str, &'static str)],
    /// Your own settings `provider` needs, in the home before anything runs.
    home: &'static [(&'static str, &'static str)],
}

/// `cursor` can't list `web.search` and `codex` can't ask before shell, so shell is allowed:
/// `Shell(*)` is a derived rule (§5.4), and Cursor asks before what's written as no rule only in
/// allowlist mode, which you set yourself.
const CURSOR: Pair = Pair {
    provider: "cursor",
    rights: &[("allow", "shell")],
    on_codex: "",
    checked: "  ! reviewer: Escadre's cursor support for allowing shell with Shell(*) is experimental  escadre.yaml:20:7
    → check after apply that agent runs it without asking, or remove it from allow
  ! reviewer: cursor may not ask before files.write, web.search when escadre.yaml doesn't list them  escadre.yaml:19:5
    → list them where cursor can enforce them, or check its behavior after apply
",
    first_apply: "",
    codex_config: CODEX_READ_ONLY,
    files: &[
        ("AGENTS.md", EXAMPLE_INSTRUCTIONS),
        (
            ".cursor/cli.json",
            "{\n  \"permissions\": {\n    \"allow\": [\n      \"Shell(*)\"\n    ],\n    \"deny\": []\n  }\n}\n",
        ),
        (".cursor/skills/code-review/SKILL.md", EXAMPLE_SKILL),
    ],
    home: &[ALLOWLIST],
};

/// M3's rights: reads allowed, writes asked, shell denied. Both enforce every level, and with
/// shell denied nothing gets around the ask.
const OPENCODE: Pair = Pair {
    provider: "opencode",
    rights: &[
        ("allow", "files.read"),
        ("ask", "files.write"),
        ("deny", "shell"),
    ],
    on_codex: "",
    checked: "",
    first_apply: "",
    codex_config: "# Managed by Escadre. Edit escadre.yaml instead.\n\napproval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"read-only\"\nweb_search = \"disabled\"\n\n[features]\nshell_tool = false\n",
    files: &[
        ("AGENTS.md", EXAMPLE_INSTRUCTIONS),
        (
            "opencode.json",
            r#"{
  "$schema": "https://opencode.ai/config.json",
  "default_agent": "reviewer",
  "agent": {
    "reviewer": {
      "description": "Managed by Escadre. Edit escadre.yaml instead. Subagents are turned off, so they can't get around its rules.",
      "mode": "primary"
    }
  },
  "permission": {
    "bash": "deny",
    "edit": "ask",
    "webfetch": "ask",
    "websearch": "deny",
    "codesearch": "deny",
    "task": "deny"
  }
}
"#,
        ),
        (".opencode/skills/code-review/SKILL.md", EXAMPLE_SKILL),
    ],
    home: &[],
};

/// `pi`'s starter: `pi` never asks and can't deny a built-in (§7.4), so shell and writes are
/// allowed, which `codex` enforces too.
const PI: Pair = Pair {
    provider: "pi",
    rights: &[("allow", "files.read, files.write, shell")],
    on_codex: "",
    checked: "",
    first_apply: "  ! reviewer: pi loads reviewer's .pi settings, tools and skills only after you trust ~/agents/reviewer, and pi -p skips them until then
    → after apply, run pi in ~/agents/reviewer once and trust the project
",
    codex_config: CODEX_WRITE,
    files: &[
        ("AGENTS.md", EXAMPLE_INSTRUCTIONS),
        (
            ".pi/settings.json",
            "{\n  \"defaultTools\": [\n    \"+bash\",\n    \"+read\",\n    \"+edit\",\n    \"+write\"\n  ]\n}\n",
        ),
        (".pi/skills/code-review/SKILL.md", EXAMPLE_SKILL),
    ],
    home: &[],
};

/// `grok-build`'s starter: `grok-build` can't turn web searches off, so they're allowed, and
/// shell stays unlisted, which `codex` runs inside its sandbox. No rule and no tool, so no
/// `.grok/config.toml` (§9.2).
const GROK_BUILD: Pair = Pair {
    provider: "grok-build",
    rights: &[("allow", "files.read, web.search")],
    on_codex: SHELL_UNLISTED,
    checked: "",
    first_apply: "  ! reviewer: grok-build loads reviewer's AGENTS.md, skills and MCP servers only once you trust ~/agents/reviewer
    → trust the folder when grok asks, or start it with grok --trust
",
    codex_config: "# Managed by Escadre. Edit escadre.yaml instead.\n\napproval_policy = \"on-request\"\napprovals_reviewer = \"user\"\nsandbox_mode = \"read-only\"\nweb_search = \"live\"\n",
    files: &[
        ("AGENTS.md", EXAMPLE_INSTRUCTIONS),
        (".grok/skills/code-review/SKILL.md", EXAMPLE_SKILL),
    ],
    home: &[],
};

/// `gemini-cli` can list neither shell nor the web rights (§4.4), so writes are allowed and the
/// rest is unlisted. It shares `.agents/skills/` with `codex` and writes `GEMINI.md`, not
/// `AGENTS.md`.
const GEMINI_CLI: Pair = Pair {
    provider: "gemini-cli",
    rights: &[("allow", "files.write")],
    on_codex: SHELL_UNLISTED,
    checked: "  ! reviewer: gemini-cli may not ask before shell, web.fetch, web.search when escadre.yaml doesn't list them  escadre.yaml:19:5
    → list them where gemini-cli can enforce them, or check its behavior after apply
",
    first_apply: "  ! reviewer: Escadre's gemini-cli support for workspace settings in folders it hasn't trusted is experimental
    → after apply, run gemini in ~/agents/reviewer, trust the folder if it asks, and check /settings
",
    codex_config: CODEX_WRITE,
    files: &[
        ("GEMINI.md", EXAMPLE_INSTRUCTIONS),
        (
            ".gemini/settings.json",
            "{\n  \"general\": {\n    \"defaultApprovalMode\": \"auto_edit\"\n  }\n}\n",
        ),
        (".agents/skills/code-review/SKILL.md", EXAMPLE_SKILL),
    ],
    home: &[],
};

/// §2.8's `escadre.yaml` with `reviewer` on `provider`, keeping no tool.
fn config(provider: &str, rights: &[(&str, &str)]) -> String {
    example_config(provider, None, &[], rights)
}

/// M3 §5's two lines for a switch from `from` to `to`: rights that don't change print nothing.
fn switching(to: &str, from: &str) -> String {
    let width = to.len().max(from.len());
    format!(
        "\n  + reviewer  {to:width$}  create\n  - reviewer  {from:width$}  destroy (after create)\n\n  1 to create, 1 to destroy\n"
    )
}

/// What `apply --yes` prints after `switching(to, from)`.
fn switched(to: &str, from: &str) -> String {
    switched_with_note(to, from, "")
}

/// `switched`, with `note` (M6's apply note line, or nothing) under the created agent.
fn switched_with_note(to: &str, from: &str, note: &str) -> String {
    let width = to.len().max(from.len());
    format!(
        "{}\n  ✓ reviewer  {to:width$}  created\n{note}  ✓ reviewer  {from:width$}  destroyed\n\n  Done. 1 created, 1 destroyed.\n",
        switching(to, from)
    )
}

/// `W` while `reviewer` is on `codex` with `pair`'s rights, your `notes.md` included.
fn on_codex(pair: &Pair) -> BTreeMap<String, String> {
    files(&[
        ("AGENTS.md", EXAMPLE_INSTRUCTIONS),
        (".codex/config.toml", pair.codex_config),
        (".agents/skills/code-review/SKILL.md", EXAMPLE_SKILL),
        ("notes.md", "mine\n"),
    ])
}

/// `W` while `reviewer` is on `pair.provider`, your `notes.md` included.
fn on_provider(pair: &Pair) -> BTreeMap<String, String> {
    let mut found = files(pair.files);
    found.insert("notes.md".into(), "mine\n".into());
    found
}

/// Your Codex config with `codex`'s trust table for `w` after what you keep there, one blank
/// line above it.
fn trusted(w: &str) -> String {
    format!("{YOURS}\n[projects.\"{w}\"]\ntrust_level = \"trusted\"\n")
}

/// `path` as `codex` writes it in its trust table's id: every byte but ASCII letters, digits and
/// `._~/-` as `%XX`.
fn percent_encode(path: &str) -> String {
    path.bytes()
        .map(|byte| {
            if byte.is_ascii_alphanumeric() || b"._~/-".contains(&byte) {
                char::from(byte).to_string()
            } else {
                format!("%{byte:02X}")
            }
        })
        .collect()
}

/// The id of `codex`'s trust table for `w` in `home`'s Codex config.
fn trust_id(home: &str, w: &str) -> String {
    format!("file:{home}/{CODEX_CONFIG}#projects:{}", percent_encode(w))
}

/// The fake tools of every provider here, none of which a switch ever runs.
fn fake_tools() -> Tools {
    Tools::new(&["codex", "gemini", "agent", "opencode", "pi", "grok"])
}

/// §13's switch through the CLI: `reviewer` applied on `codex`, switched to `pair.provider`,
/// then back. Each `plan` prints the two lines and exactly the diagnostics of the provider it
/// moves to, with that provider's first-apply rows on the switch only. `W` ends up holding
/// exactly the new provider's files, the shared one as it was, and your `notes.md`; the home
/// changes only in `W` and in your Codex config, which holds the trust table exactly while
/// `reviewer` is on `codex`.
fn switches_from_codex_and_back(pair: &Pair) {
    let p = example_project(&config("codex", pair.rights));
    write_files(p.home.path(), &[(CODEX_CONFIG, YOURS)]);
    write_files(p.home.path(), pair.home);
    let tools = fake_tools();
    let escadre = |args: &[&str]| {
        let mut cmd = p.escadre_with(&tools);
        cmd.args(args);
        cmd
    };
    let w = p.home.path().join("agents/reviewer");
    let yours = p.home.path().join(CODEX_CONFIG);
    let read_yours = || std::fs::read_to_string(&yours).unwrap();
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(pair.on_codex);
    std::fs::write(w.join("notes.md"), "mine\n").unwrap();
    assert_eq!(files_under(&w), on_codex(pair));
    assert_eq!(read_yours(), trusted(&w.display().to_string()));

    let before = p.home_snapshot();
    std::fs::write(p.path("escadre.yaml"), config(pair.provider, pair.rights)).unwrap();
    let first = format!("{}{}", pair.checked, pair.first_apply);
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(first.clone())
        .stdout(switching(pair.provider, "codex"));
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(first)
        .stdout(switched(pair.provider, "codex"));
    assert_eq!(files_under(&w), on_provider(pair));
    assert_eq!(read_yours(), YOURS, "the trust table is gone");
    let away = p.home_snapshot();
    before.assert_changed_only_under(&away, &[&w, &yours]);
    // State records `reviewer` on the provider now, so its first-apply rows are done.
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(pair.checked)
        .stdout(NO_CHANGES);

    std::fs::write(p.path("escadre.yaml"), config("codex", pair.rights)).unwrap();
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(pair.on_codex)
        .stdout(switching("codex", pair.provider));
    escadre(&["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(pair.on_codex)
        .stdout(switched("codex", pair.provider));
    assert_eq!(files_under(&w), on_codex(pair));
    assert_eq!(read_yours(), trusted(&w.display().to_string()));
    away.assert_changed_only_under(&p.home_snapshot(), &[&w, &yours]);
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(pair.on_codex)
        .stdout(NO_CHANGES);
    assert_eq!(tools.runs(), [], "a switch never runs a tool");
}

#[test]
fn switches_reviewer_from_codex_to_cursor_and_back_keeping_agents_md() {
    switches_from_codex_and_back(&CURSOR);
}

#[test]
fn switches_reviewer_from_codex_to_opencode_and_back_keeping_agents_md() {
    switches_from_codex_and_back(&OPENCODE);
}

#[test]
fn switches_reviewer_from_codex_to_pi_and_back_keeping_agents_md() {
    switches_from_codex_and_back(&PI);
}

#[test]
fn switches_reviewer_from_codex_to_grok_build_and_back_keeping_agents_md() {
    switches_from_codex_and_back(&GROK_BUILD);
}

#[test]
fn switches_reviewer_from_codex_to_gemini_cli_and_back_keeping_agents_skills() {
    switches_from_codex_and_back(&GEMINI_CLI);
}

/// `serde_json::to_string_pretty(value)` plus a newline: what `--json` prints.
fn document(value: Value) -> String {
    serde_json::to_string_pretty(&value).unwrap() + "\n"
}

/// One `--json` resource in `W`.
fn in_workspace(w: &str, label: &str, action: &str) -> Value {
    json!({ "id": format!("file:{w}/{label}"), "label": label, "action": action })
}

/// `codex`'s trust table for `W`, as a `--json` resource of `home`.
fn trust_table(home: &str, action: &str) -> Value {
    json!({
        "id": trust_id(home, &format!("{home}/agents/reviewer")),
        "label": "~/.codex/config.toml (trust)",
        "action": action
    })
}

/// The switch from `codex` to `opencode` in `--json`, from the project `p` applied on `codex`,
/// with `created` under the `create`.
fn opencode_switch(p: &Project, created: Vec<Value>) -> String {
    let home = p.home.path().display().to_string();
    let w = format!("{home}/agents/reviewer");
    document(json!({
        "version": 1,
        "command": "plan",
        "ok": true,
        "diagnostics": [],
        "changes": [
            {
                "agent": "reviewer", "provider": "opencode", "action": "create",
                "afterCreate": false, "rights": [], "resources": created
            },
            {
                "agent": "reviewer", "provider": "codex", "action": "destroy",
                "afterCreate": true, "rights": [],
                "resources": [
                    in_workspace(&w, ".codex/config.toml", "delete"),
                    in_workspace(&w, ".agents/skills/code-review/SKILL.md", "delete"),
                    trust_table(&home, "delete"),
                ]
            }
        ],
        "summary": { "create": 1, "update": 0, "destroy": 1 }
    }))
}

#[test]
fn lists_agents_md_as_an_update_under_the_create_when_the_role_changes_in_the_same_apply() {
    let p = example_project(&config("codex", OPENCODE.rights));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let w = format!("{}/agents/reviewer", p.home.path().display());
    std::fs::write(p.path("escadre.yaml"), config("opencode", OPENCODE.rights)).unwrap();
    let created = |label| in_workspace(&w, label, "create");
    // The same role: `AGENTS.md` is taken over as it is, so it shows nowhere.
    p.escadre()
        .args(["plan", "--json"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(opencode_switch(
            &p,
            vec![
                created("opencode.json"),
                created(".opencode/skills/code-review/SKILL.md"),
            ],
        ));
    // Another role: `AGENTS.md` is an update under the `create`, and text still prints none.
    let role = "You review pull requests, tests first.\n";
    std::fs::write(p.path("roles/reviewer.md"), role).unwrap();
    p.escadre()
        .args(["plan", "--json"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(opencode_switch(
            &p,
            vec![
                in_workspace(&w, "AGENTS.md", "update"),
                created("opencode.json"),
                created(".opencode/skills/code-review/SKILL.md"),
            ],
        ));
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stderr("")
        .stdout(switching("opencode", "codex"));
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(switched("opencode", "codex"));
    assert_eq!(
        std::fs::read_to_string(format!("{w}/AGENTS.md")).unwrap(),
        format!("<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n{role}")
    );
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_CHANGES);
}

/// The switch from `codex` to `gemini-cli` in `--json`, from the project `p` applied on `codex`,
/// with `created` under the `create`. `AGENTS.md` is `codex`'s alone, so the
/// `destroy (after create)` lists it.
fn gemini_cli_switch(p: &Project, created: Vec<Value>) -> String {
    let home = p.home.path().display().to_string();
    let w = format!("{home}/agents/reviewer");
    document(json!({
        "version": 1,
        "command": "plan",
        "ok": true,
        "diagnostics": [
            {
                "severity": "warning",
                "code": "gemini-cli/unlisted-unverified",
                "message": "gemini-cli may not ask before shell, web.fetch, web.search when escadre.yaml doesn't list them",
                "fix": "list them where gemini-cli can enforce them, or check its behavior after apply",
                "agent": "reviewer",
                "path": ["agents", "reviewer", "rights"],
                "location": { "file": "escadre.yaml", "line": 19, "col": 5 }
            },
            {
                "severity": "warning",
                "code": "gemini-cli/experimental",
                "message": "Escadre's gemini-cli support for workspace settings in folders it hasn't trusted is experimental",
                "fix": "after apply, run gemini in ~/agents/reviewer, trust the folder if it asks, and check /settings",
                "agent": "reviewer",
                "path": ["agents", "reviewer"]
            }
        ],
        "changes": [
            {
                "agent": "reviewer", "provider": "gemini-cli", "action": "create",
                "afterCreate": false, "rights": [], "resources": created
            },
            {
                "agent": "reviewer", "provider": "codex", "action": "destroy",
                "afterCreate": true, "rights": [],
                "resources": [
                    in_workspace(&w, "AGENTS.md", "delete"),
                    in_workspace(&w, ".codex/config.toml", "delete"),
                    trust_table(&home, "delete"),
                ]
            }
        ],
        "summary": { "create": 1, "update": 0, "destroy": 1 }
    }))
}

#[test]
fn lists_the_skill_gemini_cli_takes_over_from_codex_only_when_it_changes() {
    let p = example_project(&config("codex", GEMINI_CLI.rights));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let w = format!("{}/agents/reviewer", p.home.path().display());
    std::fs::write(
        p.path("escadre.yaml"),
        config("gemini-cli", GEMINI_CLI.rights),
    )
    .unwrap();
    let created = |label| in_workspace(&w, label, "create");
    // The same skill: `.agents/skills/` is taken over as it is, so it shows nowhere.
    p.escadre()
        .args(["plan", "--json"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(gemini_cli_switch(
            &p,
            vec![created("GEMINI.md"), created(".gemini/settings.json")],
        ));
    // Another skill text: the shared file is an update under the `create`.
    let skill = EXAMPLE_SKILL.replace("Read the diff", "Read the whole diff");
    std::fs::write(p.path("skills/code-review/SKILL.md"), &skill).unwrap();
    p.escadre()
        .args(["plan", "--json"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(gemini_cli_switch(
            &p,
            vec![
                created("GEMINI.md"),
                created(".gemini/settings.json"),
                in_workspace(&w, ".agents/skills/code-review/SKILL.md", "update"),
            ],
        ));
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(format!("{}{}", GEMINI_CLI.checked, GEMINI_CLI.first_apply))
        .stdout(switched("gemini-cli", "codex"));
    assert_eq!(
        std::fs::read_to_string(format!("{w}/.agents/skills/code-review/SKILL.md")).unwrap(),
        skill
    );
    assert!(!Path::new(&format!("{w}/AGENTS.md")).exists());
}

/// `reviewer`'s home and workspace in the core tests (§2.8).
const HOME: &str = "/home/me";
const W: &str = "/home/me/agents/reviewer";

struct Builtins(Vec<Arc<dyn Provider>>);

impl ProviderResolver for Builtins {
    fn builtins(&self) -> Vec<String> {
        self.0.iter().map(|p| p.name().to_string()).collect()
    }
    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
        Ok(self.0.iter().find(|p| p.name() == name).cloned())
    }
}

/// The built-in provider named `name`.
fn builtin(name: &str) -> Arc<dyn Provider> {
    match name {
        "codex" => Arc::new(Codex),
        "cursor" => Arc::new(Cursor),
        "opencode" => Arc::new(Opencode),
        "pi" => Arc::new(Pi),
        "grok-build" => Arc::new(GrokBuild),
        "gemini-cli" => Arc::new(GeminiCli),
        other => panic!("no provider {other} here"),
    }
}

/// `rights` as `escadre.yaml` lists them: `(level, "a, b")` pairs.
fn rights(levels: &[(&str, &str)]) -> Rights {
    let mut rights = Rights::default();
    for (level, list) in levels {
        let parsed = list.split(", ").map(|r| parse_right(r).unwrap());
        match *level {
            "allow" => rights.allow.extend(parsed),
            "ask" => rights.ask.extend(parsed),
            _ => rights.deny.extend(parsed),
        }
    }
    rights
}

/// §2.8's `reviewer` on `provider` in `W`, with its role and skill, keeping no tool.
fn reviewer(provider: &Arc<dyn Provider>, levels: &[(&str, &str)]) -> ResolvedAgent {
    let spec = AgentSpec {
        name: "reviewer".into(),
        provider: provider.name().into(),
        workspace: Some(W.into()),
        role: "You review pull requests.\n".into(),
        skills: vec![SkillSpec {
            name: "code-review".into(),
            files: vec![SkillFile {
                path: "SKILL.md".into(),
                content: EXAMPLE_SKILL.into(),
            }],
        }],
        rights: rights(levels),
        ..Default::default()
    };
    let host = HostInfo {
        home: HOME.into(),
        env: BTreeMap::new(),
    };
    ResolvedAgent {
        materialized: Vec::new(),
        resources: provider.render(&spec, &host).unwrap(),
        spec,
        provider: provider.clone(),
        target: None,
        owner: None,
        audience: Default::default(),
    }
}

/// `reviewer` switching between `codex` and `pair.provider` on one recording `MemoryFs`, which
/// holds your `notes.md`, your Codex config and the settings `pair` needs.
struct Switch<'a> {
    pair: &'a Pair,
    fs: MemoryFs,
    dir: TempDir,
    providers: Builtins,
}

impl<'a> Switch<'a> {
    fn new(pair: &'a Pair) -> Switch<'a> {
        let fs = MemoryFs::new();
        fs.set(&format!("{W}/notes.md"), "mine\n");
        fs.set(&format!("{HOME}/{CODEX_CONFIG}"), YOURS);
        for (path, content) in pair.home {
            fs.set(&format!("{HOME}/{path}"), content);
        }
        Switch {
            pair,
            fs,
            dir: TempDir::new().unwrap(),
            providers: Builtins(vec![builtin("codex"), builtin(pair.provider)]),
        }
    }

    fn ctx(&self) -> ProviderContext<'_> {
        ProviderContext {
            env_present: Default::default(),
            fs: &self.fs,
            home: HOME.into(),
            env: BTreeMap::new(),
            http: None,
            account: None,
            system_root: "/sys-root".into(),
            state: None,
        }
    }

    /// `reviewer` on `provider` with `pair`'s rights.
    fn reviewer(&self, provider: &str) -> ResolvedAgent {
        reviewer(&builtin(provider), self.pair.rights)
    }

    /// Plans `reviewer` on `provider` against `state`: the plan, and the codes of what
    /// `inspect` says.
    fn plan(&self, provider: &str, state: &State) -> (Plan, Vec<String>) {
        let out = compute_plan(
            &[self.reviewer(provider)],
            state,
            &self.providers,
            &self.ctx(),
        );
        let codes = out.diagnostics.iter().map(|d| d.code.clone()).collect();
        (out.plan, codes)
    }

    /// Applies `plan` to `state`: what it returns, and the operations it ran.
    fn apply(&self, plan: &Plan, state: &State) -> (Result<State>, Vec<String>) {
        let before = self.fs.ops().len();
        let next = apply_plan(
            plan,
            state,
            self.dir.path(),
            &self.providers,
            &self.ctx(),
            &mut |_| {},
        );
        (next, self.fs.ops()[before..].to_vec())
    }

    /// The same files and state dir, on a `MemoryFs` that fails nothing.
    fn healed(self) -> Switch<'a> {
        let fs = MemoryFs::new();
        for (path, content) in self.fs.files() {
            fs.set(&path, &content);
        }
        Switch { fs, ..self }
    }

    /// Plans and applies `reviewer` on `provider`.
    fn run(&self, provider: &str, state: &State) -> (State, Vec<String>) {
        let (plan, _) = self.plan(provider, state);
        let (next, ops) = self.apply(&plan, state);
        (next.unwrap(), ops)
    }

    /// The paths `pair.provider` and `codex` both write in `W`.
    fn shared(&self) -> Vec<&'static str> {
        let theirs: Vec<&str> = self.pair.files.iter().map(|(path, _)| *path).collect();
        CODEX_FILES
            .into_iter()
            .filter(|path| theirs.contains(path))
            .collect()
    }

    /// `"write <W>/<path>"` for each of `paths` the other side doesn't write.
    fn ops(&self, op: &str, paths: &[&str]) -> Vec<String> {
        let shared = self.shared();
        paths
            .iter()
            .filter(|path| !shared.contains(path))
            .map(|path| format!("{op} {W}/{path}"))
            .collect()
    }

    /// The operations of the switch from `codex`: the provider's own files first, in render
    /// order, then `codex`'s, then the trust table taken out of your config, which keeps the
    /// rest of it. The shared file is neither written nor removed.
    fn away(&self) -> Vec<String> {
        let theirs: Vec<&str> = self.pair.files.iter().map(|(path, _)| *path).collect();
        let mut ops = self.ops("write", &theirs);
        ops.extend(self.ops("remove", &CODEX_FILES));
        ops.push(format!("write {HOME}/{CODEX_CONFIG}"));
        ops
    }

    /// The operations of the switch back: `codex`'s files and trust table, then the provider's
    /// files removed. The shared file is neither written nor removed.
    fn back(&self) -> Vec<String> {
        let theirs: Vec<&str> = self.pair.files.iter().map(|(path, _)| *path).collect();
        let mut ops = self.ops("write", &CODEX_FILES);
        ops.push(format!("write {HOME}/{CODEX_CONFIG}"));
        ops.extend(self.ops("remove", &theirs));
        ops
    }

    /// Every file on the fs, `W`'s by their path in it.
    fn files(&self) -> BTreeMap<String, String> {
        self.fs
            .files()
            .into_iter()
            .map(|(path, content)| {
                let path = path
                    .strip_prefix(&format!("{W}/"))
                    .map_or(path.clone(), str::to_string);
                (path, content)
            })
            .collect()
    }

    /// What the fs holds while `reviewer` is on `pair.provider`.
    fn on_provider(&self) -> BTreeMap<String, String> {
        let mut found = on_provider(self.pair);
        found.insert(format!("{HOME}/{CODEX_CONFIG}"), YOURS.into());
        for (path, content) in self.pair.home {
            found.insert(format!("{HOME}/{path}"), content.to_string());
        }
        found
    }
}

/// §13's recorded operation order for each switch, on the real providers: the new provider's
/// files first, then the old ones removed, and the shared file never written nor removed. The
/// first `plan` on the new provider gives its first-apply rows, since `state.managed` is false.
fn writes_new_files_before_removing_old_ones(pair: &Pair, first_apply: &[&str]) {
    let switch = Switch::new(pair);
    let (state, _) = switch.run("codex", &State::empty());

    let (plan, codes) = switch.plan(pair.provider, &state);
    assert_eq!(codes, first_apply);
    let (next, ops) = switch.apply(&plan, &state);
    assert_eq!(ops, switch.away());
    let next = next.unwrap();
    let record = &next.agents["reviewer"];
    assert_eq!(
        (record.provider.as_str(), &record.retiring),
        (pair.provider, &None)
    );
    assert_eq!(switch.files(), switch.on_provider());
    assert_eq!(switch.plan(pair.provider, &next).1, Vec::<String>::new());

    let (back, ops) = switch.run("codex", &next);
    assert_eq!(ops, switch.back());
    assert_eq!(back.agents["reviewer"].provider, "codex");
    let mut on_codex = on_codex(pair);
    on_codex.insert(format!("{HOME}/{CODEX_CONFIG}"), trusted(W));
    for (path, content) in pair.home {
        on_codex.insert(format!("{HOME}/{path}"), content.to_string());
    }
    assert_eq!(switch.files(), on_codex);
}

#[test]
fn writes_cursor_s_files_before_removing_codex_s_and_never_touches_agents_md() {
    writes_new_files_before_removing_old_ones(&CURSOR, &[]);
}

#[test]
fn writes_opencode_s_files_before_removing_codex_s_and_never_touches_agents_md() {
    writes_new_files_before_removing_old_ones(&OPENCODE, &[]);
}

#[test]
fn writes_pi_s_files_before_removing_codex_s_and_never_touches_agents_md() {
    writes_new_files_before_removing_old_ones(&PI, &["pi/needs-trust"]);
}

#[test]
fn writes_grok_build_s_files_before_removing_codex_s_and_never_touches_agents_md() {
    writes_new_files_before_removing_old_ones(&GROK_BUILD, &["grok-build/needs-trust"]);
}

#[test]
fn writes_gemini_cli_s_files_before_removing_codex_s_and_never_touches_agents_skills() {
    writes_new_files_before_removing_old_ones(&GEMINI_CLI, &["gemini-cli/experimental"]);
}

/// One `--json` resource of the core plan, in `W` or (for the trust table) in your config.
fn resource(id: &str, label: &str, action: &str, outside: Option<&str>) -> Value {
    let mut found = json!({ "id": id, "label": label, "action": action });
    if let Some(outside) = outside {
        found["outside"] = json!(outside);
    }
    found
}

/// §13's recovery for each switch: an apply that fails right after saving the new record (on
/// the new provider's first file) leaves both records holding the shared file. The next `plan`
/// has no `resource/unmanaged`, resumes the switch as an update that writes the missing files,
/// and its `destroy (after create)` removes `codex`'s other files but keeps the shared one.
fn recovers_from_a_failure_after_the_new_record_is_saved(pair: &Pair) {
    let switch = Switch::new(pair);
    let (state, _) = switch.run("codex", &State::empty());
    let shared = switch.shared();
    let theirs: Vec<&str> = pair
        .files
        .iter()
        .map(|(path, _)| *path)
        .filter(|path| !shared.contains(path))
        .collect();
    let first = format!("{W}/{}", theirs[0]);
    switch.fs.fail_on(&first, "write");
    let (plan, _) = switch.plan(pair.provider, &state);
    let (result, ops) = switch.apply(&plan, &state);
    assert_eq!(
        result,
        Err(Error::from(
            Diagnostic::error("apply/failed", format!("can't write {first}"))
                .with_agent("reviewer")
        ))
    );
    assert_eq!(ops, Vec::<String>::new());
    let after = read_state(switch.dir.path()).unwrap();
    let record = &after.agents["reviewer"];
    let retiring = record.retiring.as_ref().unwrap();
    assert_eq!(
        (record.provider.as_str(), retiring.provider.as_str()),
        (pair.provider, "codex"),
        "the record is the new provider's, and codex is the one retiring"
    );
    for path in &shared {
        let id = format!("file:{W}/{path}");
        assert!(record.resources.contains_key(&id) && retiring.resources.contains_key(&id));
    }

    let switch = switch.healed();
    let (retry, codes) = switch.plan(pair.provider, &after);
    assert_eq!(
        codes,
        Vec::<String>::new(),
        "no resource/unmanaged, nor any other"
    );
    let missing: Vec<Value> = theirs
        .iter()
        .map(|path| resource(&format!("file:{W}/{path}"), path, "update", Some("deleted")))
        .collect();
    let mut gone: Vec<Value> = CODEX_FILES
        .into_iter()
        .filter(|path| !shared.contains(path))
        .map(|path| resource(&format!("file:{W}/{path}"), path, "delete", None))
        .collect();
    gone.push(resource(
        &trust_id(HOME, W),
        "~/.codex/config.toml (trust)",
        "delete",
        None,
    ));
    assert_eq!(
        serde_json::to_value(&retry.changes).unwrap(),
        json!([
            {
                "agent": "reviewer", "provider": pair.provider, "action": "update",
                "afterCreate": false, "rights": [], "resources": missing
            },
            {
                "agent": "reviewer", "provider": "codex", "action": "destroy",
                "afterCreate": true, "rights": [], "resources": gone
            }
        ])
    );
    let (done, ops) = switch.apply(&retry, &after);
    assert_eq!(ops, switch.away());
    let done = done.unwrap();
    assert_eq!(done.agents["reviewer"].retiring, None);
    assert_eq!(switch.files(), switch.on_provider());
    assert_eq!(switch.plan(pair.provider, &done).0.changes, vec![]);
}

#[test]
fn recovers_a_switch_to_cursor_that_failed_after_saving_the_new_record() {
    recovers_from_a_failure_after_the_new_record_is_saved(&CURSOR);
}

#[test]
fn recovers_a_switch_to_opencode_that_failed_after_saving_the_new_record() {
    recovers_from_a_failure_after_the_new_record_is_saved(&OPENCODE);
}

#[test]
fn recovers_a_switch_to_pi_that_failed_after_saving_the_new_record() {
    recovers_from_a_failure_after_the_new_record_is_saved(&PI);
}

#[test]
fn recovers_a_switch_to_grok_build_that_failed_after_saving_the_new_record() {
    recovers_from_a_failure_after_the_new_record_is_saved(&GROK_BUILD);
}

#[test]
fn recovers_a_switch_to_gemini_cli_that_failed_after_saving_the_new_record() {
    recovers_from_a_failure_after_the_new_record_is_saved(&GEMINI_CLI);
}

/// M6 §5.6's baseline for a right `escadre.yaml` doesn't list: `files.read` allowed; `shell`,
/// `files.write`, `web.fetch` and MCP tools asked; `web.search` off. What `reviewer` gets on
/// each M8 provider when it comes from `claude-code` with no `rights` and keeps `github`
/// (`files.read` is never narrower than allowed, so it's left out):
///
/// | Provider | Verified at least as narrow, no diagnostic | Otherwise |
/// |---|---|---|
/// | `gemini-cli` | `files.write` (`default` mode asks) | `shell`, `web.fetch`, `web.search`, `github.*`: `gemini-cli/unlisted-unverified` |
/// | `cursor` | `shell`, `web.fetch`, `github.*` (no rule, which asks in allowlist mode, and `inspect` requires that mode) | `files.write`, `web.search`: `cursor/unlisted-unverified` |
/// | `opencode` | every right (`ask`, and `deny` for `web.search`) | |
/// | `pi` | `web.fetch`, `web.search` (no tool) | `shell`, `files.write`: `pi/unlisted` errors; `github.*` off: `pi/unlisted-off` |
/// | `kimi` | every right, removed (verified removal) | |
/// | `grok-build` | `shell`, `files.write`, `web.fetch`, `github.*` (`default` mode asks, which `inspect` checks) | `web.search`: `grok-build/unlisted` error |
struct Unlisted {
    provider: &'static str,
    /// What `validate` prints; an error stops every command before anything is written.
    checked: &'static str,
    /// Whether `validate` passes.
    valid: bool,
    /// What `plan` adds while the settings in `home` are missing: an error.
    without_home: &'static str,
    home: &'static [(&'static str, &'static str)],
    /// What `plan` and `apply` add on the switch.
    inspected: &'static str,
    /// What `apply` says under the created agent (M6 §4.3), or nothing.
    note: &'static str,
    /// Every file in `W` after the switch: the provider's, none of `claude-code`'s.
    files: &'static [&'static str],
    /// The files that hold what each unlisted right gets, by path in `W`.
    narrowest: &'static [(&'static str, &'static str)],
}

/// One case per M8 provider, in built-in order (§10).
const UNLISTED: [Unlisted; 6] = [
    Unlisted {
        provider: "gemini-cli",
        checked: "  ! reviewer: gemini-cli may not ask before shell, web.fetch, web.search, github.* when escadre.yaml doesn't list them  escadre.yaml:19:5
    → list them where gemini-cli can enforce them, or check its behavior after apply
",
        valid: true,
        without_home: "",
        home: &[],
        inspected: "  ! reviewer: Escadre's gemini-cli support for workspace settings in folders it hasn't trusted is experimental
    → after apply, run gemini in ~/agents/reviewer, trust the folder if it asks, and check /settings
",
        note: "",
        files: &[".agents/skills/code-review/SKILL.md", ".gemini/settings.json", "GEMINI.md"],
        narrowest: &[(
            ".gemini/settings.json",
            r#"{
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
      }
    }
  }
}
"#,
        )],
    },
    Unlisted {
        provider: "cursor",
        checked: "  ! reviewer: cursor may not ask before files.write, web.search when escadre.yaml doesn't list them  escadre.yaml:19:5
    → list them where cursor can enforce them, or check its behavior after apply
",
        valid: true,
        without_home: "  ✕ reviewer: cursor asks before shell, files.write, web.fetch, web.search, github.* only in allowlist mode, and ~/.cursor/cli-config.json doesn't set approvalMode to \"allowlist\"
    → set \"approvalMode\": \"allowlist\" in ~/.cursor/cli-config.json, or allow or deny those rights in escadre.yaml
",
        home: &[ALLOWLIST],
        inspected: "  ! reviewer: Cursor's editor loads reviewer's MCP servers but not its rules, so they apply only to the agent command
    → use reviewer with agent, not in the editor
",
        note: "",
        files: &[".cursor/cli.json", ".cursor/mcp.json", ".cursor/skills/code-review/SKILL.md", "AGENTS.md"],
        narrowest: &[(
            ".cursor/cli.json",
            "{\n  \"permissions\": {\n    \"allow\": [],\n    \"deny\": []\n  }\n}\n",
        )],
    },
    Unlisted {
        provider: "opencode",
        checked: "",
        valid: true,
        without_home: "",
        home: &[],
        inspected: "",
        note: "",
        files: &[".opencode/skills/code-review/SKILL.md", "AGENTS.md", "opencode.json"],
        narrowest: &[(
            "opencode.json",
            r#"{
  "$schema": "https://opencode.ai/config.json",
  "default_agent": "reviewer",
  "agent": {
    "reviewer": {
      "description": "Managed by Escadre. Edit escadre.yaml instead. Subagents are turned off, so they can't get around its rules.",
      "mode": "primary"
    }
  },
  "permission": {
    "bash": "ask",
    "edit": "ask",
    "webfetch": "ask",
    "websearch": "deny",
    "codesearch": "deny",
    "task": "deny",
    "github_*": "ask"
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
    }
  }
}
"#,
        )],
    },
    Unlisted {
        provider: "pi",
        checked: "  ✕ reviewer: escadre.yaml doesn't list shell for reviewer, and pi would run it without asking  escadre.yaml:19:5
    → add shell to allow, or move reviewer to a provider that can ask before it
  ✕ reviewer: escadre.yaml doesn't list files.write for reviewer, and pi would run it without asking  escadre.yaml:19:5
    → add files.write to allow, or move reviewer to a provider that can ask before it
  ! reviewer: pi can't ask, so Escadre turns off what escadre.yaml doesn't allow: github.*  escadre.yaml:19:5
    → allow the tools reviewer needs
",
        valid: false,
        without_home: "",
        home: &[],
        inspected: "",
        note: "",
        files: &[],
        narrowest: &[],
    },
    Unlisted {
        provider: "kimi",
        checked: "  ! reviewer: Escadre's kimi support for agents started with kimi --agent-file is experimental  escadre.yaml:13:3
    → start reviewer in ~/agents/reviewer with kimi --agent-file .kimi-code/agents/reviewer.md; plain kimi doesn't load its rights
  ! reviewer: Escadre's kimi support for project skills in .kimi-code/skills is experimental  escadre.yaml:17:5
    → check that kimi lists reviewer's skills after apply
",
        valid: true,
        without_home: "",
        home: &[],
        inspected: "  ! reviewer: Escadre's kimi support for workspaces it hasn't been asked to trust is experimental
    → after apply, start reviewer as kimi --agent-file shows, trust the folder if it asks, and check its tools
",
        note: "      → start it in its workspace with kimi --agent-file .kimi-code/agents/reviewer.md\n",
        files: &[".kimi-code/agents/reviewer.md", ".kimi-code/skills/code-review/SKILL.md"],
        narrowest: &[(
            ".kimi-code/agents/reviewer.md",
            "---\nname: reviewer\ndescription: \"Managed by Escadre. Edit escadre.yaml instead.\"\ntools: [\"Read\", \"Grep\", \"Glob\", \"ReadMediaFile\"]\ndisallowedTools: [\"Bash\", \"Write\", \"Edit\", \"FetchURL\", \"WebSearch\", \"mcp__github__*\"]\nsubagents: []\n---\n\nYou review pull requests.\n",
        )],
    },
    Unlisted {
        provider: "grok-build",
        checked: "  ✕ reviewer: escadre.yaml doesn't list web.search for reviewer, and grok-build would run it without asking  escadre.yaml:19:5
    → add web.search to allow, or move reviewer to a provider that can turn it off
",
        valid: false,
        without_home: "",
        home: &[],
        inspected: "",
        note: "",
        files: &[],
        narrowest: &[],
    },
];

/// §13's unlisted rights: `reviewer` applied on `claude-code` with no `rights`, then moved to
/// `case.provider`. `validate` prints exactly the case's diagnostics; an error stops `plan` and
/// `apply` with `W` as `claude-code` left it, and otherwise `apply` writes the narrowest setting
/// for every unlisted right.
fn never_widens_an_unlisted_right_silently(case: &Unlisted) {
    let tools = &["github"][..];
    let p = example_project(&example_config("claude-code", None, tools, &[]));
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stderr("");
    let w = p.home.path().join("agents/reviewer");
    let on_claude = files_under(&w);
    std::fs::write(
        p.path("escadre.yaml"),
        example_config(case.provider, None, tools, &[]),
    )
    .unwrap();
    let (code, stdout) = if case.valid { (0, VALID) } else { (1, "") };
    p.escadre()
        .arg("validate")
        .assert()
        .code(code)
        .stderr(case.checked)
        .stdout(stdout);
    if !case.valid {
        for args in [&["plan"][..], &["apply", "--yes"][..]] {
            p.escadre()
                .args(args)
                .assert()
                .code(1)
                .stderr(case.checked)
                .stdout("");
        }
        assert_eq!(
            files_under(&w),
            on_claude,
            "{} wrote nothing",
            case.provider
        );
        return;
    }
    if !case.without_home.is_empty() {
        p.escadre()
            .arg("plan")
            .assert()
            .code(1)
            .stderr(format!(
                "{}{}{}",
                case.checked, case.without_home, case.inspected
            ))
            .stdout("");
        write_files(p.home.path(), case.home);
    }
    let checked = format!("{}{}", case.checked, case.inspected);
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stderr(checked)
        .stdout(switched_with_note(case.provider, "claude-code", case.note));
    let written = files_under(&w);
    assert_eq!(
        written.keys().map(String::as_str).collect::<Vec<_>>(),
        case.files,
        "{}: claude-code's files are gone and nothing else is there",
        case.provider
    );
    for (path, content) in case.narrowest {
        assert_eq!(
            written.get(*path).map(String::as_str),
            Some(*content),
            "{path}"
        );
    }
}

#[test]
fn never_widens_an_unlisted_right_of_an_agent_switched_from_claude_code_without_saying_so() {
    for case in &UNLISTED {
        never_widens_an_unlisted_right_silently(case);
    }
}
