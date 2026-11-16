//! More of `import` end to end (M7 spec §7.2, §7.4, §7.6, §13): `--on` with identical and
//! differing hosts, variable names that are taken, values that fail M4's rules, symlinks in
//! skills, and role text that starts with `---`.

mod common;

use common::{Fleet, Project, Tools, empty_project, project_with};
use serde_json::json;

const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
const SETTINGS: &str = "{\n  \"permissions\": {\n    \"defaultMode\": \"default\"\n  }\n}\n";

fn trust(home: &std::path::Path, dir: &std::path::Path) {
    std::fs::write(
        home.join(".claude.json"),
        json!({ "projects": { dir.to_string_lossy(): {} } }).to_string(),
    )
    .unwrap();
}

const CI: &str = "targets:\n  ci:\n    hosts: [ci-1.internal, ci-2.internal]\n    user: deploy\n    port: 2222\n";

#[test]
fn imports_from_a_target_only_when_every_host_matches() {
    let fleet = Fleet::new(&format!(
        "{CI}agents:\n  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n"
    ));
    std::fs::write(fleet.project.path("reviewer.md"), "Review pull requests.\n").unwrap();
    fleet.escadre().args(["apply", "--yes"]).assert().code(0);
    let applied: serde_json::Value =
        serde_json::from_str(&fleet.project.read(".escadre/state.json")).unwrap();
    // Only the first host's `~/.claude.json` lists the workspace: the listing reads that host.
    trust(
        &fleet.home("ci-1.internal"),
        &fleet.home("ci-1.internal").join("agents/reviewer"),
    );
    fleet.configure(&format!("{CI}agents: {{}}\n"));
    std::fs::remove_dir_all(fleet.project.path(".escadre")).unwrap();
    let out = fleet
        .escadre()
        .args(["import", "--on", "ci", "--provider", "claude-code"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  + reviewer  claude-code  ~/agents/reviewer  on ci\n      + roles/reviewer.md\n\n  1 to import\n  Run escadre import --yes to bring it under management.\n"
    );
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    std::fs::write(
        fleet
            .home("ci-2.internal")
            .join("agents/reviewer/CLAUDE.md"),
        "Something else.\n",
    )
    .unwrap();
    let out = fleet
        .escadre()
        .args([
            "import",
            "reviewer",
            "--on",
            "ci",
            "--provider",
            "claude-code",
            "--yes",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  ✕ reviewer  claude-code  ~/agents/reviewer  on ci\n      ci-2.internal:CLAUDE.md differs from what Escadre would write\n\n  1 can't be imported\n"
    );
    assert_eq!(
        fleet.project.read("escadre.yaml"),
        format!("{CI}agents: {{}}\n")
    );
    assert!(!fleet.project.path("roles").exists() && !fleet.project.path(".escadre").exists());
    std::fs::write(
        fleet
            .home("ci-2.internal")
            .join("agents/reviewer/CLAUDE.md"),
        format!("{HEADER}Review pull requests.\n"),
    )
    .unwrap();
    let out = fleet
        .escadre()
        .args(["import", "--on", "ci", "--provider", "claude-code", "--yes"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        fleet.project.read("escadre.yaml"),
        format!(
            "{CI}agents:\n  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n"
        )
    );
    // Recorded as apply records each host's files, user and port included.
    let imported: serde_json::Value =
        serde_json::from_str(&fleet.project.read(".escadre/state.json")).unwrap();
    assert_eq!(
        imported["agents"]["reviewer"]["resources"],
        applied["agents"]["reviewer"]["resources"]
    );
    let plan = fleet.escadre().arg("plan").output().unwrap();
    assert_eq!(
        String::from_utf8(plan.stdout).unwrap(),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    assert_eq!(
        fleet.escadre().arg("drift").output().unwrap().status.code(),
        Some(0)
    );
}

/// §7.1, §7.7.1, DECISIONS 91 (a): `--on` needs a target, so the first `escadre.yaml` of a fleet
/// holds only `targets:`; import adds the `agents` section itself.
#[test]
fn imports_on_a_target_from_an_escadre_yaml_that_holds_only_targets() {
    let ci = "targets:\n  ci:\n    hosts: [ci-1.internal]\n";
    let fleet = Fleet::new(&format!(
        "{ci}agents:\n  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n"
    ));
    std::fs::write(fleet.project.path("reviewer.md"), "Review pull requests.\n").unwrap();
    fleet.escadre().args(["apply", "--yes"]).assert().code(0);
    trust(
        &fleet.home("ci-1.internal"),
        &fleet.home("ci-1.internal").join("agents/reviewer"),
    );
    fleet.configure(ci);
    std::fs::remove_dir_all(fleet.project.path(".escadre")).unwrap();
    let out = fleet
        .escadre()
        .args(["import", "--on", "ci", "--provider", "claude-code"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  + reviewer  claude-code  ~/agents/reviewer  on ci\n      + roles/reviewer.md\n\n  1 to import\n  Run escadre import --yes to bring it under management.\n"
    );
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        fleet.project.read("escadre.yaml"),
        ci,
        "the preview wrote nothing"
    );
    let out = fleet
        .escadre()
        .args(["import", "--on", "ci", "--provider", "claude-code", "--yes"])
        .output()
        .unwrap();
    assert_eq!(
        (out.status.code(), String::from_utf8(out.stderr).unwrap()),
        (Some(0), String::new())
    );
    assert_eq!(
        fleet.project.read("escadre.yaml"),
        format!(
            "{ci}\nagents:\n  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n"
        )
    );
    let plan = fleet.escadre().arg("plan").output().unwrap();
    assert_eq!(
        String::from_utf8(plan.stdout).unwrap(),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
}

/// An OpenClaw `support` agent whose Slack account holds `bot` and `app`.
fn openclaw(bot: &str, app: &str) -> (Project, Tools) {
    let p = empty_project();
    let tools = Tools::new(&["openclaw"]);
    let oc = p.home.path().join(".openclaw");
    let ws = p.home.path().join("agents/support");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&oc).unwrap();
    std::fs::write(ws.join("AGENTS.md"), format!("{HEADER}Answer.\n")).unwrap();
    let doc = json!({
        "agents": { "ownership": "explicit", "entries": { "support": { "contextInjection": "always", "workspace": ws } } },
        "channels": { "slack": { "accounts": { "support": { "appToken": app, "botToken": bot } } } },
        "bindings": [{ "agentId": "support", "comment": "escadre:support", "match": { "accountId": "support", "channel": "slack" } }]
    });
    std::fs::write(
        oc.join("openclaw.json"),
        serde_json::to_string_pretty(&doc).unwrap() + "\n",
    )
    .unwrap();
    (p, tools)
}

/// The preview of an OpenClaw `support` agent whose bot token goes to `bot_var` and whose app
/// token, set where you run escadre to the same value, isn't listed.
fn moved(bot_var: &str) -> String {
    format!(
        "\n  + support  openclaw  agents.entries.support\n      + listens  support\n      + roles/support.md\n      + channels.support\n\n  Variables to set before escadre apply:\n    {bot_var}  ~/.openclaw/openclaw.json (channels.slack.accounts.support.botToken)\n\n  1 to import\n  Run escadre import --yes to bring it under management.\n"
    )
}

fn plaintext(bot_var: &str) -> String {
    format!(
        "  ! support: ~/.openclaw/openclaw.json stores secrets in plaintext: {bot_var}, SUPPORT_SLACK_APP_TOKEN  escadre.yaml:10:3\n    → keep it readable only by you (Escadre writes it with mode 600)\n"
    )
}

#[test]
fn moves_to_the_next_free_variable_name() {
    // Taken in the environment: the bot token moves on; the app token, set to the same value,
    // isn't listed.
    let (p, tools) = openclaw("xoxb-canary-4f1d9c-2222", "xapp-canary-77ab01-2222");
    let out = p
        .escadre_with(&tools)
        .env("SUPPORT_SLACK_BOT_TOKEN", "xoxb-someone-elses-0000")
        .env("SUPPORT_SLACK_APP_TOKEN", "xapp-canary-77ab01-2222")
        .arg("import")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        moved("SUPPORT_SUPPORT_SLACK_BOT_TOKEN")
    );
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        plaintext("SUPPORT_SUPPORT_SLACK_BOT_TOKEN")
    );
    assert!(!tools.runs().is_empty());
    tools.assert_only_version();

    // Taken in `.env`, where the environment wins: `.env`'s other app token doesn't count.
    let (p, tools) = openclaw("xoxb-canary-4f1d9c-6666", "xapp-canary-77ab01-6666");
    std::fs::write(
        p.path(".env"),
        "SUPPORT_SLACK_BOT_TOKEN=xoxb-someone-elses-0000\nSUPPORT_SLACK_APP_TOKEN=xapp-someone-elses-0000\n",
    )
    .unwrap();
    let run = |args: &[&str]| {
        p.escadre_with(&tools)
            .env("SUPPORT_SLACK_APP_TOKEN", "xapp-canary-77ab01-6666")
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&["import"]);
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        moved("SUPPORT_SUPPORT_SLACK_BOT_TOKEN")
    );
    let out = run(&["import", "--yes"]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.ends_with(
            "  Done. 1 imported. Set the variables above before you run escadre apply.\n"
        ),
        "{stdout}"
    );
    let config = p.read("escadre.yaml");
    assert_eq!(
        config,
        "version: 1\n\nchannels:\n  support:\n    type: slack\n    token: ${SUPPORT_SUPPORT_SLACK_BOT_TOKEN}\n    app_token: ${SUPPORT_SLACK_APP_TOKEN}\n\nagents:\n  support:\n    provider: openclaw\n    workspace: ~/agents/support\n    role: ./roles/support.md\n    listens: [support]\n"
    );
    let state = p.read(".escadre/state.json");
    for text in [
        &stdout,
        &config,
        &state,
        &String::from_utf8(out.stderr).unwrap(),
    ] {
        assert!(
            !text.contains("canary") && !text.contains("someone"),
            "{text}"
        );
    }
    let plan = p
        .escadre_with(&tools)
        .env("SUPPORT_SLACK_APP_TOKEN", "xapp-canary-77ab01-6666")
        .env("SUPPORT_SUPPORT_SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c-6666")
        .arg("plan")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(plan.stdout).unwrap(),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    assert!(!tools.runs().is_empty());
    tools.assert_only_version();
}

#[test]
fn refuses_when_every_variable_name_is_taken_and_values_that_fail_m4s_rules() {
    let (p, tools) = openclaw("xoxb-canary-4f1d9c-3333", "xapp-canary-77ab01-3333");
    let out = p
        .escadre_with(&tools)
        .env("SUPPORT_SLACK_BOT_TOKEN", "xoxb-other-0000000001")
        .env("SUPPORT_SUPPORT_SLACK_BOT_TOKEN", "xoxb-other-0000000002")
        .arg("import")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  ✕ support  openclaw  agents.entries.support\n      has a secret every variable name for is taken\n\n  1 can't be imported\n"
    );
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "  ✕ every name import tried for the secret of channels.support (SLACK_BOT_TOKEN) is taken: SUPPORT_SLACK_BOT_TOKEN, SUPPORT_SUPPORT_SLACK_BOT_TOKEN\n    → import support under another name with --as, or unset SUPPORT_SLACK_BOT_TOKEN where you run escadre\n"
    );
    assert!(!tools.runs().is_empty());
    tools.assert_only_version();

    // A token too short and one with other characters: each row names the variable only.
    let (bot, app) = ("xoxb-q1", "xapp-canary 77ab01-4444");
    let (p, tools) = openclaw(bot, app);
    let out = p
        .escadre_with(&tools)
        .args(["import", "support", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(
        stdout,
        "\n  ✕ support  openclaw  agents.entries.support\n      SUPPORT_SLACK_BOT_TOKEN is shorter than 8 characters\n      SUPPORT_SLACK_APP_TOKEN has characters other than letters, digits and _ . : , @ / + = -\n\n  1 can't be imported\n"
    );
    assert_eq!(stderr, "  ✕ support can't be imported\n");
    let json = p
        .escadre_with(&tools)
        .args(["import", "--json"])
        .output()
        .unwrap();
    let json = String::from_utf8(json.stdout).unwrap();
    assert!(json.contains("\"message\": \"SUPPORT_SLACK_BOT_TOKEN is shorter than 8 characters\""));
    for text in [&stdout, &stderr, &json] {
        assert!(!text.contains(bot) && !text.contains("canary"), "{text}");
    }
    assert!(!p.path("escadre.yaml").exists() && !p.path(".escadre").exists());
    assert!(!tools.runs().is_empty());
    tools.assert_only_version();

    // A token another channel's bot already uses (`channel/shared-token`).
    let (p, tools) = openclaw("xoxb-canary-4f1d9c-5555", "xapp-canary-77ab01-5555");
    std::fs::write(
        p.path("escadre.yaml"),
        "channels:\n  ops:\n    type: slack\n    token: ${OPS_BOT}\n    app_token: ${OPS_APP}\nagents:\n  ops:\n    provider: openclaw\n    workspace: ~/agents/ops\n    role: ./ops.md\n    listens: [ops]\n",
    )
    .unwrap();
    std::fs::write(p.path("ops.md"), "Ops.\n").unwrap();
    let out = p
        .escadre_with(&tools)
        .env("OPS_BOT", "xoxb-canary-4f1d9c-5555")
        .env("OPS_APP", "xapp-ops-00000000001")
        .arg("import")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  ✕ support  openclaw  agents.entries.support\n      channels ops and support use the same bot (OPS_BOT and SUPPORT_SLACK_BOT_TOKEN have the same value)\n\n  1 can't be imported\n"
    );
    assert!(!String::from_utf8(out.stderr).unwrap().contains("canary"));
    assert!(!tools.runs().is_empty());
    tools.assert_only_version();
}

#[test]
fn blocks_symlinks_in_skills_without_following_a_loop() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    let ws = p.home.path().join("agents/reviewer");
    std::fs::create_dir_all(ws.join(".claude/skills/review")).unwrap();
    std::fs::write(ws.join("CLAUDE.md"), format!("{HEADER}Review.\n")).unwrap();
    std::fs::write(ws.join(".claude/settings.json"), SETTINGS).unwrap();
    std::fs::write(ws.join(".claude/skills/review/SKILL.md"), "x").unwrap();
    std::os::unix::fs::symlink(
        ws.join(".claude/skills/review"),
        ws.join(".claude/skills/review/loop"),
    )
    .unwrap();
    // A skill folder that is itself a link.
    std::fs::create_dir_all(ws.join("elsewhere")).unwrap();
    std::fs::write(ws.join("elsewhere/SKILL.md"), "y").unwrap();
    std::os::unix::fs::symlink(ws.join("elsewhere"), ws.join(".claude/skills/other")).unwrap();
    trust(p.home.path(), &ws);
    let out = p
        .escadre_with(&tools)
        .args(["import", "reviewer"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "\n  ✕ reviewer  claude-code  ~/agents/reviewer\n      .claude/skills/other is a symbolic link, and Escadre copies files\n        → replace it with the file it points to, or remove it\n      .claude/skills/review/loop is a symbolic link, and Escadre copies files\n        → replace it with the file it points to, or remove it\n\n  1 can't be imported\n"
    );
    assert!(!tools.runs().is_empty());
    tools.assert_only_version();
}

#[test]
fn keeps_role_text_that_starts_with_a_front_matter_marker() {
    let p = project_with("agents: {}\n");
    let tools = Tools::new(&["claude"]);
    let ws = p.home.path().join("agents/notes");
    std::fs::create_dir_all(ws.join(".claude/skills/tidy")).unwrap();
    std::fs::write(
        ws.join("CLAUDE.md"),
        format!("{HEADER}---\ntitle: notes\n---\nTake notes.\n"),
    )
    .unwrap();
    std::fs::write(ws.join(".claude/settings.json"), SETTINGS).unwrap();
    // Hidden files in and next to skill folders are neither imported nor in the way (R16).
    std::fs::write(ws.join(".claude/skills/tidy/SKILL.md"), "Tidy up.\n").unwrap();
    std::fs::write(ws.join(".claude/skills/tidy/.DS_Store"), "finder").unwrap();
    std::fs::write(ws.join(".claude/skills/.DS_Store"), "finder").unwrap();
    trust(p.home.path(), &ws);
    let out = p
        .escadre_with(&tools)
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert_eq!(
        p.read("roles/notes.md"),
        "---\n---\n---\ntitle: notes\n---\nTake notes.\n"
    );
    assert_eq!(p.read("skills/tidy/SKILL.md"), "Tidy up.\n");
    assert!(!p.path("skills/tidy/.DS_Store").exists() && !p.path("skills/.DS_Store").exists());
    let plan = p.escadre_with(&tools).arg("plan").output().unwrap();
    assert_eq!(
        String::from_utf8(plan.stdout).unwrap(),
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    let drift = p.escadre_with(&tools).arg("drift").output().unwrap();
    assert_eq!(drift.status.code(), Some(0));
    assert!(!tools.runs().is_empty());
    tools.assert_only_version();
}

/// A project whose `notes` agent (claude-code, with a `tidy` skill) is ready to import.
fn notes() -> (Project, Tools) {
    let p = project_with("agents: {}\n");
    let tools = Tools::new(&["claude"]);
    let ws = p.home.path().join("agents/notes");
    std::fs::create_dir_all(ws.join(".claude/skills/tidy")).unwrap();
    std::fs::write(ws.join("CLAUDE.md"), format!("{HEADER}Take notes.\n")).unwrap();
    std::fs::write(ws.join(".claude/settings.json"), SETTINGS).unwrap();
    std::fs::write(ws.join(".claude/skills/tidy/SKILL.md"), "Tidy up.\n").unwrap();
    trust(p.home.path(), &ws);
    (p, tools)
}

#[test]
fn never_writes_through_a_link_that_leads_outside_the_project() {
    const OUTSIDE: &str =
        "replace the link with a folder in this project, then rerun escadre import";
    const REMOVE: &str = "remove the link, then rerun escadre import";
    let outside = tempfile::TempDir::new().unwrap();
    // `roles` leads to a folder holding another `notes.md`: the link is the reason, not the file.
    let taken = tempfile::TempDir::new().unwrap();
    std::fs::write(taken.path().join("notes.md"), "Other notes.\n").unwrap();
    // `skills` leads to skill folders that differ, or to one identical to the skill: neither is
    // judged by what it holds.
    let skills_taken = tempfile::TempDir::new().unwrap();
    for folder in ["tidy", "notes/tidy"] {
        std::fs::create_dir_all(skills_taken.path().join(folder)).unwrap();
        std::fs::write(
            skills_taken.path().join(folder).join("SKILL.md"),
            "Other.\n",
        )
        .unwrap();
    }
    let skills_same = tempfile::TempDir::new().unwrap();
    std::fs::create_dir(skills_same.path().join("tidy")).unwrap();
    std::fs::write(skills_same.path().join("tidy/SKILL.md"), "Tidy up.\n").unwrap();
    for (link, to, code, message, fix) in [
        (
            "roles",
            outside.path().to_path_buf(),
            "import/outside",
            "leads outside this project, so import won't use roles/notes.md through it",
            OUTSIDE,
        ),
        (
            "skills",
            outside.path().to_path_buf(),
            "import/outside",
            "leads outside this project, so import won't use skills/tidy/SKILL.md through it",
            OUTSIDE,
        ),
        (
            "roles",
            std::path::PathBuf::from("gone"),
            "import/dangling-link",
            "is a link to nothing, so import can't write roles/notes.md through it",
            REMOVE,
        ),
        (
            "roles",
            taken.path().to_path_buf(),
            "import/outside",
            "leads outside this project, so import won't use roles/notes.md through it",
            OUTSIDE,
        ),
        (
            "skills",
            skills_taken.path().to_path_buf(),
            "import/outside",
            "leads outside this project, so import won't use skills/tidy/SKILL.md through it",
            OUTSIDE,
        ),
        (
            "skills",
            skills_same.path().to_path_buf(),
            "import/outside",
            "leads outside this project, so import won't use skills/tidy/SKILL.md through it",
            OUTSIDE,
        ),
    ] {
        let (p, tools) = notes();
        std::os::unix::fs::symlink(&to, p.path(link)).unwrap();
        for args in [&["import", "notes"][..], &["import", "notes", "--yes"]] {
            let out = p.escadre_with(&tools).args(args).output().unwrap();
            assert_eq!(out.status.code(), Some(1), "{link} {args:?}");
            assert_eq!(
                String::from_utf8(out.stdout).unwrap(),
                format!(
                    "\n  ✕ notes  claude-code  ~/agents/notes\n      {link} {message}\n\n  1 can't be imported\n"
                ),
                "{link} {args:?}"
            );
            assert_eq!(
                String::from_utf8(out.stderr).unwrap(),
                format!("  ✕ {link} {message}\n    → {fix}\n  ✕ notes can't be imported\n"),
                "{link} {args:?}"
            );
        }
        let out = p
            .escadre_with(&tools)
            .args(["import", "notes", "--json"])
            .output()
            .unwrap();
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(
            doc["candidates"][0]["reasons"],
            json!([{ "label": link, "message": message }])
        );
        assert_eq!(
            doc["diagnostics"][0],
            json!({ "severity": "error", "code": code, "message": format!("{link} {message}"), "fix": fix })
        );
        assert_eq!(p.read("escadre.yaml"), "agents: {}\n");
        assert!(!p.path(".escadre").exists());
        assert!(!tools.runs().is_empty());
        tools.assert_only_version();
    }
    assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
    assert_eq!(std::fs::read_dir(taken.path()).unwrap().count(), 1);
    assert_eq!(
        std::fs::read_to_string(taken.path().join("notes.md")).unwrap(),
        "Other notes.\n"
    );
    for (dir, folder, text) in [
        (&skills_taken, "tidy", "Other.\n"),
        (&skills_taken, "notes/tidy", "Other.\n"),
        (&skills_same, "tidy", "Tidy up.\n"),
    ] {
        let folder = dir.path().join(folder);
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 1);
        assert_eq!(
            std::fs::read_to_string(folder.join("SKILL.md")).unwrap(),
            text
        );
    }
    assert_eq!(std::fs::read_dir(skills_same.path()).unwrap().count(), 1);
    // A link that stays in the project is written through.
    let (p, tools) = notes();
    std::fs::create_dir(p.path("mine")).unwrap();
    std::os::unix::fs::symlink(p.path("mine"), p.path("roles")).unwrap();
    let out = p
        .escadre_with(&tools)
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(p.read("mine/notes.md"), "Take notes.\n");
    assert!(!tools.runs().is_empty());
    tools.assert_only_version();
}
