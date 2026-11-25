//! `escadre import`'s preview (M7 spec §7.1 to §7.6, §7.8, §11): what it finds, what it would
//! write, and why it can't take an agent as it is. Nothing here passes `--yes`.

mod common;

use common::{Project, Tools, empty_project, project_with};
use escadre_claude_managed_agents::testing::{FakeAccount, serve};
use escadre_provider::http::Method;
use serde_json::{Value, json};

const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
const SETTINGS: &str = "{\n  \"permissions\": {\n    \"defaultMode\": \"default\",\n    \"allow\": [\n      \"Read\"\n    ],\n    \"deny\": [\n      \"Bash\"\n    ]\n  }\n}\n";

/// `~/agents/<name>` with `files`, trusted in `~/.claude.json`.
fn workspace(p: &Project, name: &str, files: &[(&str, &str)]) {
    let home = p.home.path();
    let claude = home.join(".claude.json");
    let mut projects: Value = std::fs::read_to_string(&claude)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({ "projects": {} }));
    let dir = home.join("agents").join(name);
    projects["projects"][dir.to_string_lossy().as_ref()] = json!({});
    std::fs::write(&claude, projects.to_string()).unwrap();
    for (file, content) in files {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
}

fn reviewer(p: &Project) {
    workspace(
        p,
        "reviewer",
        &[
            ("CLAUDE.md", &format!("{HEADER}Review pull requests.\n")),
            (".claude/settings.json", SETTINGS),
        ],
    );
}

fn import(p: &Project, tools: &Tools, args: &[&str]) -> (Option<i32>, String, String) {
    let out = p
        .escadre_with(tools)
        .arg("import")
        .args(args)
        .output()
        .unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// Every file under `dir` with its bytes, sorted by path: to show a run wrote nothing there.
fn snapshot(dir: &std::path::Path) -> Vec<(std::path::PathBuf, Vec<u8>)> {
    let mut found = Vec::new();
    let mut todo = vec![dir.to_path_buf()];
    while let Some(next) = todo.pop() {
        for entry in std::fs::read_dir(&next).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                todo.push(path.clone());
                found.push((path, Vec::new()));
            } else {
                let bytes = std::fs::read(&path).unwrap();
                found.push((path, bytes));
            }
        }
    }
    found.sort();
    found
}

fn files_of(p: &Project) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(p.dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn previews_a_workspace_escadre_could_have_written() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p);
    let home = snapshot(p.home.path());
    assert_eq!(
        import(&p, &tools, &[]),
        (
            Some(0),
            "\n  + reviewer  claude-code  ~/agents/reviewer\n      + allow  files.read\n      + deny   shell\n      + roles/reviewer.md\n\n  1 to import\n  Run escadre import --yes to bring it under management.\n".to_string(),
            String::new()
        )
    );
    assert!(files_of(&p).is_empty(), "the preview writes nothing");
    assert_eq!(snapshot(p.home.path()), home, "nor in the home");
    tools.assert_only_version();
}

/// §7.4, DECISIONS 91 (b): a `model` that looks like a secret never reaches `escadre.yaml`.
#[test]
fn blocks_a_model_that_looks_like_it_holds_a_secret() {
    let canary = "sk-ant-api03-canaryMODEL0000";
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    workspace(
        &p,
        "reviewer",
        &[
            ("CLAUDE.md", &format!("{HEADER}Review pull requests.\n")),
            (
                ".claude/settings.json",
                &SETTINGS.replacen("{\n", &format!("{{\n  \"model\": \"{canary}\",\n"), 1),
            ),
        ],
    );
    let (code, stdout, stderr) = import(&p, &tools, &["--yes"]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert_eq!(
        stdout,
        "\n  ✕ reviewer  claude-code  ~/agents/reviewer\n      has a model that looks like it holds a secret, so it isn't shown\n        → set the model in the tool's settings to a model name, then rerun escadre import\n\n  1 can't be imported\n"
    );
    assert!(files_of(&p).is_empty(), "nothing is written");
    let (code, stdout, stderr) = import(&p, &tools, &["reviewer", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    assert!(
        stdout.contains("\"has a model that looks like it holds a secret, so it isn't shown\"")
    );
    assert!(!stdout.contains(canary) && !stderr.contains(canary));
}

#[test]
fn lists_the_files_whose_formatting_the_next_apply_rewrites() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    workspace(
        &p,
        "reviewer",
        &[
            ("CLAUDE.md", "Review pull requests."),
            (
                ".claude/settings.json",
                "{\"permissions\":{\"deny\":[\"Bash\"],\"allow\":[\"Read\"],\"defaultMode\":\"default\"}}",
            ),
            (
                ".claude/skills/code-review/SKILL.md",
                "---\nname: code-review\n---\n",
            ),
        ],
    );
    assert_eq!(
        import(&p, &tools, &[]).1,
        "\n  + reviewer  claude-code  ~/agents/reviewer\n      + allow  files.read\n      + deny   shell\n      + roles/reviewer.md\n      + skills/code-review/\n      ~ CLAUDE.md  (Escadre will rewrite its formatting on the next apply)\n      ~ .claude/settings.json  (Escadre will rewrite its formatting on the next apply)\n\n  1 to import\n  Run escadre import --yes to bring it under management.\n"
    );
}

#[test]
fn says_why_it_cant_import_an_agent_and_more_when_you_name_it() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p);
    workspace(
        &p,
        "triager",
        &[
            ("CLAUDE.md", "Triage.\n"),
            (
                ".claude/settings.json",
                "{\"hooks\": {}, \"permissions\": {\"defaultMode\": \"plan\", \"allow\": [\"Bash(npm test)\"]}}",
            ),
        ],
    );
    let keep_out = "leave this agent out of Escadre for now if they restrict it; otherwise remove them, then rerun escadre import";
    let (code, stdout, stderr) = import(&p, &tools, &[]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert_eq!(
        stdout,
        format!(
            "\n  + reviewer  claude-code  ~/agents/reviewer\n      + allow  files.read\n      + deny   shell\n      + roles/reviewer.md\n  ✕ triager   claude-code  ~/agents/triager\n      .claude/settings.json holds settings Escadre doesn't manage: hooks\n        → {keep_out}\n      and 2 more: run escadre import triager to see them\n\n  1 to import, 1 can't be imported\n  Run escadre import --yes to bring it under management.\n"
        )
    );
    let (code, stdout, stderr) = import(&p, &tools, &["triager"]);
    assert_eq!(code, Some(1));
    assert_eq!(stderr, "  ✕ triager can't be imported\n");
    assert_eq!(
        stdout,
        format!(
            "\n  ✕ triager  claude-code  ~/agents/triager\n      .claude/settings.json holds settings Escadre doesn't manage: hooks\n        → {keep_out}\n      .claude/settings.json sets permissions.defaultMode to \"plan\", and Escadre always writes \"default\"\n        → set permissions.defaultMode to \"default\"\n      .claude/settings.json has a rule Escadre can't express: Bash(npm test)\n        → remove it (Claude Code then asks before those calls), then rerun escadre import\n\n  1 can't be imported\n"
        )
    );
}

#[test]
fn matches_agents_by_their_workspace_and_names_the_ones_it_manages() {
    let p = project_with(
        "agents:\n  docs-bot:\n    provider: claude-code\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    rights:\n      allow: [files.read]\n      deny: [shell]\n",
    );
    let tools = Tools::new(&["claude"]);
    std::fs::write(p.path("reviewer.md"), "Review pull requests.\n").unwrap();
    reviewer(&p);
    assert_eq!(
        import(&p, &tools, &[]).1,
        "\n  ~ docs-bot  claude-code  ~/agents/reviewer  (in escadre.yaml, not in state yet)\n\n  1 to adopt\n  Run escadre import --yes to bring it under management.\n"
    );
    let plan = p.escadre_with(&tools).arg("plan").output().unwrap();
    assert!(
        String::from_utf8(plan.stderr)
            .unwrap()
            .contains("already exists and isn't managed by Escadre")
    );
    std::fs::remove_dir_all(p.home.path().join("agents/reviewer")).unwrap();
    p.escadre_with(&tools)
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    assert_eq!(
        import(&p, &tools, &[]).1,
        "\n  = docs-bot  claude-code  ~/agents/reviewer  (already managed)\n\n  1 already managed\n"
    );
}

#[test]
fn refuses_names_files_and_tools_that_are_taken() {
    let p = project_with(
        "tools:\n  github:\n    command: npx\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ./agents/reviewer\n    role: ./reviewer.md\n",
    );
    let tools = Tools::new(&["claude"]);
    reviewer(&p);
    let (code, _, stderr) = import(&p, &tools, &[]);
    assert_eq!(code, Some(1));
    assert_eq!(
        stderr,
        "  ✕ reviewer is already in escadre.yaml (claude-code, ./agents/reviewer)  escadre.yaml:5:3\n    → import it under another name: escadre import reviewer --as reviewer-2\n"
    );
    let (code, stdout, stderr) = import(&p, &tools, &["reviewer", "--as", "reviewer-2"]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert!(
        stdout.starts_with("\n  + reviewer-2  claude-code  ~/agents/reviewer\n"),
        "{stdout}"
    );
    assert!(stdout.contains("      + roles/reviewer-2.md\n"));
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/reviewer-2.md"), "Something else.\n").unwrap();
    let (code, _, stderr) = import(&p, &tools, &["reviewer", "--as", "reviewer-2"]);
    assert_eq!(code, Some(1));
    assert_eq!(
        stderr,
        "  ✕ roles/reviewer-2.md already exists with other content\n    → move it, or import under another name with --as\n  ✕ reviewer-2 can't be imported\n"
    );
    std::fs::write(p.path("roles/reviewer-2.md"), "Review pull requests.\n").unwrap();
    let (_, stdout, _) = import(&p, &tools, &["reviewer", "--as", "reviewer-2"]);
    assert!(
        stdout.contains("      + roles/reviewer-2.md\n"),
        "an identical file is adopted: {stdout}"
    );
    workspace(
        &p,
        "helper",
        &[
            ("CLAUDE.md", "Help.\n"),
            (
                ".claude/settings.json",
                "{\"permissions\": {\"defaultMode\": \"default\"}, \"enabledMcpjsonServers\": [\"github\"]}",
            ),
            (
                ".mcp.json",
                "{\"mcpServers\": {\"github\": {\"command\": \"uvx\"}}}",
            ),
        ],
    );
    let (code, _, stderr) = import(&p, &tools, &["helper"]);
    assert_eq!(code, Some(1));
    assert!(stderr.starts_with("  ✕ tools.github in escadre.yaml differs from helper's github server\n    → make them match, or rename the server in ~/agents/helper/.mcp.json\n"), "{stderr}");
    let (code, stdout, stderr) = import(&p, &tools, &["reviewer", "helper", "--as", "x"]);
    assert_eq!(
        (code, stderr.as_str()),
        (
            Some(1),
            "  ✕ --as renames one agent, so name exactly one\n    → run escadre import reviewer --as reviewer-2\n"
        )
    );
    assert_eq!(
        stdout, "",
        "a preview that stops says nothing was found only when it looked"
    );
    // DECISIONS 83 (e): a target escadre.yaml lacks stops before anything is listed.
    assert_eq!(
        import(&p, &tools, &["--on", "nope"]),
        (
            Some(1),
            String::new(),
            "  ✕ there's no target named \"nope\" in escadre.yaml\n    → add it under targets:, or leave --on out\n".into()
        )
    );
}

/// DECISIONS 91 (c): a tool that differs from one an earlier candidate of this run brings says
/// so, and how to import the rest; one that differs from `escadre.yaml`'s names that file.
#[test]
fn says_which_agent_of_this_run_brings_a_tool_that_differs() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    for (name, command) in [("alpha", "npx"), ("beta", "uvx")] {
        workspace(
            &p,
            name,
            &[
                ("CLAUDE.md", &format!("{HEADER}Help.\n")),
                (
                    ".claude/settings.json",
                    "{\n  \"permissions\": {\n    \"defaultMode\": \"default\"\n  },\n  \"enabledMcpjsonServers\": [\n    \"github\"\n  ]\n}\n",
                ),
                (
                    ".mcp.json",
                    &format!(
                        "{{\n  \"mcpServers\": {{\n    \"github\": {{\n      \"command\": \"{command}\"\n    }}\n  }}\n}}\n"
                    ),
                ),
            ],
        );
    }
    let (code, stdout, stderr) = import(&p, &tools, &[]);
    assert_eq!(code, Some(1));
    assert_eq!(
        stderr,
        "  ✕ beta's github server differs from the github tool alpha brings in this run\n    → make them match, rename the server in ~/agents/beta/.mcp.json, or name the agents you want to import\n"
    );
    assert!(
        stdout.starts_with("\n  + alpha  claude-code  ~/agents/alpha\n"),
        "{stdout}"
    );
    assert!(
        stdout.contains("  ✕ beta   claude-code  ~/agents/beta\n      tools.github differs from the github tool alpha brings in this run\n"),
        "{stdout}"
    );
    // Against a config of another name, its name.
    std::fs::write(
        p.path("fleet.yaml"),
        "tools:\n  github:\n    command: node\nagents: {}\n",
    )
    .unwrap();
    let (code, stdout, stderr) = import(&p, &tools, &["--config", "fleet.yaml", "beta"]);
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with("  ✕ tools.github in fleet.yaml differs from beta's github server\n    → make them match, or rename the server in ~/agents/beta/.mcp.json\n"),
        "{stderr}"
    );
    assert!(
        stdout.contains("      tools.github differs from the one in fleet.yaml\n"),
        "{stdout}"
    );
}

#[test]
fn looks_where_you_point_it_and_says_when_it_finds_nothing() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    assert_eq!(
        import(&p, &tools, &[]),
        (
            Some(0),
            "\n  No agents to import on this machine.\n".into(),
            String::new()
        )
    );
    // DECISIONS 83 (g): when every name misses, the errors say it and stdout says nothing.
    let missed = "  ✕ no agent named nope to import on this machine\n    → run escadre import to see what's there\n";
    assert_eq!(
        import(&p, &tools, &["nope"]),
        (Some(1), String::new(), missed.into())
    );
    // M8: the built-ins whose `list` takes paths, in built-in order.
    let needs = "  ✕ --path needs --provider set to claude-code, codex, gemini-cli, cursor, opencode, pi, kimi or grok-build\n";
    assert_eq!(import(&p, &tools, &["--path", "./ws"]).2, needs);
    assert_eq!(
        import(&p, &tools, &["--provider", "openclaw", "--path", "./ws"]).2,
        needs
    );
    std::fs::create_dir_all(p.path("ws")).unwrap();
    std::fs::write(p.path("ws/CLAUDE.md"), format!("{HEADER}Work.\n")).unwrap();
    std::fs::create_dir_all(p.path("ws/.claude")).unwrap();
    std::fs::write(
        p.path("ws/.claude/settings.json"),
        "{\n  \"permissions\": {\n    \"defaultMode\": \"default\"\n  }\n}\n",
    )
    .unwrap();
    let (code, stdout, _) = import(&p, &tools, &["--provider", "claude-code", "--path", "./ws"]);
    assert_eq!(code, Some(0));
    let ws = std::fs::canonicalize(p.dir.path()).unwrap().join("ws");
    assert!(
        stdout.starts_with(&format!("\n  + ws  claude-code  {}\n", ws.display())),
        "{stdout}"
    );
    // DECISIONS 83 (e): a name nothing listed fails the run, and what was found still shows.
    reviewer(&p);
    assert_eq!(
        import(&p, &tools, &["reviewer", "nope"]),
        (
            Some(1),
            "\n  + reviewer  claude-code  ~/agents/reviewer\n      + allow  files.read\n      + deny   shell\n      + roles/reviewer.md\n\n  1 to import\n".into(),
            "  ✕ no agent named nope to import on this machine\n    → run escadre import to see what's there\n".into()
        )
    );
    // Even when the listing found other agents, with nothing to say on stdout either.
    assert_eq!(
        import(&p, &tools, &["nope"]),
        (Some(1), String::new(), missed.into())
    );
    let (code, stdout, stderr) = import(&p, &tools, &["nope", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document.get("candidates"), None, "{document}");
    // A listing that fails stops the preview: nothing on stdout, nor `candidates` in `--json`.
    let account = FakeAccount::new();
    for _ in 0..2 {
        account.fail(Method::Get, "/v1/agents", 403, "this key can't list agents");
    }
    let server = serve(account);
    let failed = |json: bool| {
        let mut cmd = p.escadre_with(&tools);
        cmd.env("ANTHROPIC_API_KEY", "sk-ant-test-0123456789abcdef")
            .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
            .args(["import", "--provider", "claude-managed-agents"]);
        if json {
            cmd.arg("--json");
        }
        let out = cmd.output().unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    assert_eq!(
        failed(false),
        (
            Some(1),
            String::new(),
            "  ✕ the Claude API answered 403 permission_error: this key can't list agents (request req_test403)\n".into()
        )
    );
    let (code, stdout, stderr) = failed(true);
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["ok"], false);
    assert_eq!(document.get("candidates"), None, "{document}");
}

#[test]
fn prints_the_preview_as_one_json_document() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p);
    let out = p
        .escadre_with(&tools)
        .args(["import", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document,
        json!({
            "version": 1,
            "command": "import",
            "ok": true,
            "diagnostics": [],
            "candidates": [{
                "agent": "reviewer",
                "provider": "claude-code",
                "native": "~/agents/reviewer",
                "action": "import",
                "applied": false,
                "rights": [
                    { "sign": "+", "level": "allow", "right": "files.read" },
                    { "sign": "+", "level": "deny", "right": "shell" }
                ],
                "writes": ["roles/reviewer.md"]
            }]
        })
    );
    assert!(files_of(&p).is_empty());
}

/// DECISIONS 73, R14: a file another state record holds would be recorded twice, and the next
/// `apply` would delete it while it destroys that record. The preview blocks it instead.
#[test]
fn blocks_a_workspace_whose_files_another_state_record_holds() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p);
    let claude = p.home.path().join("agents/reviewer/CLAUDE.md");
    let state = json!({
        "version": 1,
        "agents": {
            "old-reviewer": {
                "provider": "claude-code",
                "rights": { "allow": [], "ask": [], "deny": [] },
                "resources": {
                    format!("file:{}", claude.display()): {
                        "label": "CLAUDE.md",
                        "hash": "0000"
                    }
                }
            }
        }
    });
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    std::fs::write(p.path(".escadre/state.json"), state.to_string()).unwrap();
    let before = p.read(".escadre/state.json");
    assert_eq!(
        import(&p, &tools, &[]),
        (
            Some(0),
            "\n  ✕ reviewer  claude-code  ~/agents/reviewer\n      CLAUDE.md is recorded for old-reviewer in .escadre/state.json\n\n  1 can't be imported\n".to_string(),
            String::new()
        )
    );
    let (code, _, stderr) = import(&p, &tools, &["reviewer"]);
    assert_eq!(
        (code, stderr.as_str()),
        (Some(1), "  ✕ reviewer can't be imported\n")
    );
    assert_eq!(
        p.read(".escadre/state.json"),
        before,
        "the preview writes nothing"
    );
    assert_eq!(files_of(&p), [".escadre"]);
}

/// What a workspace holds beyond what Escadre writes (DECISIONS 81), and what it lacks.
#[test]
fn says_what_a_workspace_holds_beyond_escadre_and_what_it_lacks() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    workspace(
        &p,
        "reviewer",
        &[
            ("CLAUDE.md", &format!("{HEADER}Review pull requests.\n")),
            (".claude/settings.json", SETTINGS),
            (".claude/skills/.cache/SKILL.md", "---\nname: cache\n---\n"),
        ],
    );
    let (code, stdout, stderr) = import(&p, &tools, &["reviewer"]);
    assert_eq!(
        (code, stderr.as_str()),
        (Some(1), "  ✕ reviewer can't be imported\n")
    );
    assert_eq!(
        stdout,
        "\n  ✕ reviewer  claude-code  ~/agents/reviewer\n      ~/agents/reviewer/.claude/skills/.cache/SKILL.md isn't something Escadre writes for this agent, so it would stay as it is\n        → remove it, then rerun escadre import\n\n  1 can't be imported\n"
    );
    // The agent escadre.yaml describes has a skill the workspace lacks.
    let p = project_with(
        "agents:\n  docs-bot:\n    provider: claude-code\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    skills: [./skills/code-review]\n    rights:\n      allow: [files.read]\n      deny: [shell]\n",
    );
    std::fs::create_dir_all(p.path("skills/code-review")).unwrap();
    std::fs::write(
        p.path("skills/code-review/SKILL.md"),
        "---\nname: code-review\n---\n",
    )
    .unwrap();
    reviewer(&p);
    assert_eq!(
        import(&p, &tools, &[]).1,
        "\n  ✕ docs-bot  claude-code  ~/agents/reviewer\n      .claude/skills/code-review/SKILL.md is missing, and Escadre would write it\n\n  1 can't be imported\n"
    );
}

/// R16: a skill folder already in the project that differs only by hidden files is the same
/// skill, used as it is; a name only state records is taken.
#[test]
fn uses_an_identical_skill_folder_and_refuses_a_name_state_records() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    workspace(
        &p,
        "reviewer",
        &[
            ("CLAUDE.md", &format!("{HEADER}Review pull requests.\n")),
            (".claude/settings.json", SETTINGS),
            (
                ".claude/skills/code-review/SKILL.md",
                "---\nname: code-review\n---\n",
            ),
        ],
    );
    std::fs::create_dir_all(p.path("skills/code-review")).unwrap();
    std::fs::write(
        p.path("skills/code-review/SKILL.md"),
        "---\nname: code-review\n---\n",
    )
    .unwrap();
    std::fs::write(p.path("skills/code-review/.DS_Store"), "finder").unwrap();
    let (code, stdout, _) = import(&p, &tools, &[]);
    assert_eq!(code, Some(0));
    assert!(
        stdout.contains("      + roles/reviewer.md\n      + skills/code-review/\n"),
        "{stdout}"
    );
    let state = json!({
        "version": 1,
        "agents": {
            "reviewer": {
                "provider": "claude-code",
                "rights": { "allow": [], "ask": [], "deny": [] },
                "resources": {}
            }
        }
    });
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    std::fs::write(p.path(".escadre/state.json"), state.to_string()).unwrap();
    let (code, stdout, stderr) = import(&p, &tools, &[]);
    assert_eq!(
        (code, stderr.as_str()),
        (
            Some(1),
            "  ✕ reviewer is already in .escadre/state.json\n    → import it under another name: escadre import reviewer --as reviewer-2\n"
        )
    );
    assert!(
        stdout.contains(
            "  ✕ reviewer  claude-code  ~/agents/reviewer\n      reviewer is already taken\n"
        ),
        "{stdout}"
    );
}
