//! `escadre import --yes` (M7 spec §7.6, §7.7, §13): your files, then `escadre.yaml`, then state;
//! the next `plan` shows nothing or exactly the listed formatting updates; every write, failed
//! on purpose, leaves no agent in state that isn't in `escadre.yaml` and no file of yours changed.

mod common;

use std::collections::BTreeMap;
use std::path::Path;

use common::{Project, Tools, empty_project, project_with};
use escadre_core::hash_content;
use serde_json::{Value, json};

const HEADER: &str = "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n";
const SETTINGS: &str = "{\n  \"permissions\": {\n    \"defaultMode\": \"default\",\n    \"allow\": [\n      \"Read\"\n    ],\n    \"deny\": [\n      \"Bash\"\n    ]\n  }\n}\n";
const SKILL: &str = "---\nname: code-review\n---\n";

fn trust(p: &Project, dir: &Path) {
    let claude = p.home.path().join(".claude.json");
    let mut projects: Value = std::fs::read_to_string(&claude)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_else(|| json!({ "projects": {} }));
    projects["projects"][dir.to_string_lossy().as_ref()] = json!({});
    std::fs::write(&claude, projects.to_string()).unwrap();
}

/// `~/agents/reviewer` holding exactly what Escadre renders, or (`equivalent`) the same said
/// differently.
fn reviewer(p: &Project, equivalent: bool) -> std::path::PathBuf {
    let dir = p.home.path().join("agents/reviewer");
    std::fs::create_dir_all(dir.join(".claude/skills/code-review")).unwrap();
    let (role, settings) = match equivalent {
        false => (format!("{HEADER}Review pull requests.\n"), SETTINGS.to_string()),
        true => (
            "Review pull requests.".to_string(),
            "{\"permissions\":{\"deny\":[\"Bash\"],\"allow\":[\"Read\"],\"defaultMode\":\"default\"}}".to_string(),
        ),
    };
    std::fs::write(dir.join("CLAUDE.md"), role).unwrap();
    std::fs::write(dir.join(".claude/settings.json"), settings).unwrap();
    std::fs::write(dir.join(".claude/skills/code-review/SKILL.md"), SKILL).unwrap();
    trust(p, &dir);
    dir
}

fn run(p: &Project, tools: &Tools, args: &[&str]) -> (Option<i32>, String, String) {
    let out = p.escadre_with(tools).args(args).output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// Every file under `root` with its content, and every directory (ending in `/`, empty).
fn tree(root: &Path) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let rel = path.strip_prefix(root).unwrap().display().to_string();
            if path.is_dir() {
                files.insert(format!("{rel}/"), String::new());
                stack.push(path);
            } else {
                files.insert(rel, std::fs::read_to_string(&path).unwrap_or_default());
            }
        }
    }
    files
}

const CONFIG: &str = "version: 1\n\nagents:\n  reviewer:\n    provider: claude-code\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    rights:\n      allow: [files.read]\n      deny: [shell]\n";

#[test]
fn imports_an_identical_workspace_and_plans_no_changes() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    let ws = reviewer(&p, false);
    let before = tree(&ws);
    let (code, stdout, stderr) = run(&p, &tools, &["import", "--yes"]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert_eq!(
        stdout,
        "\n  + reviewer  claude-code  ~/agents/reviewer\n      + allow  files.read\n      + deny   shell\n      + roles/reviewer.md\n      + skills/code-review/\n\n  1 to import\n\n  ✓ reviewer  claude-code  imported\n\n  Done. 1 imported.\n"
    );
    assert_eq!(p.read("escadre.yaml"), CONFIG);
    assert_eq!(p.read("roles/reviewer.md"), "Review pull requests.\n");
    assert_eq!(p.read("skills/code-review/SKILL.md"), SKILL);
    assert_eq!(tree(&ws), before, "not a byte of the agent changed");
    let state: Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    let w = ws.display();
    let real = std::fs::canonicalize(&ws).unwrap().display().to_string();
    assert_eq!(
        state,
        json!({
            "version": 1,
            "agents": { "reviewer": {
                "provider": "claude-code",
                "workspace": real,
                "rights": { "allow": ["files.read"], "ask": [], "deny": ["shell"] },
                "resources": {
                    format!("file:{w}/CLAUDE.md"): { "label": "CLAUDE.md", "folder": real, "hash": hash_content(&before["CLAUDE.md"]) },
                    format!("file:{w}/.claude/settings.json"): { "label": ".claude/settings.json", "folder": format!("{real}/.claude"), "hash": hash_content(&before[".claude/settings.json"]) },
                    format!("file:{w}/.claude/skills/code-review/SKILL.md"): { "label": ".claude/skills/code-review/SKILL.md", "folder": format!("{real}/.claude/skills/code-review"), "hash": hash_content(SKILL) }
                }
            }}
        })
    );
    assert!(!p.path(".escadre/state.lock").exists());
    assert_eq!(
        run(&p, &tools, &["plan"]).1,
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    assert_eq!(run(&p, &tools, &["drift"]).0, Some(0));
    tools.assert_only_version();
}

/// §7.7.1, DECISIONS 91 (a): an `escadre.yaml` without an `agents` key gains the section.
#[test]
fn adds_the_agents_section_to_an_escadre_yaml_that_has_none() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    std::fs::write(p.path("escadre.yaml"), "version: 1\n").unwrap();
    let (code, stdout, stderr) = run(&p, &tools, &["import", "--yes"]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert!(stdout.ends_with("\n  Done. 1 imported.\n"), "{stdout}");
    assert_eq!(p.read("escadre.yaml"), CONFIG);
    assert_eq!(
        run(&p, &tools, &["plan"]).1,
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
}

/// DECISIONS 91 (a): where import can't append `agents: {}` (a flow map), M1's error says how.
#[test]
fn says_how_to_add_agents_where_import_cant_add_them() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    std::fs::write(p.path("escadre.yaml"), "{version: 1}\n").unwrap();
    let (code, stdout, stderr) = run(&p, &tools, &["import"]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert_eq!(
        stderr,
        "  ✕ escadre.yaml is missing \"agents\"  escadre.yaml:1:1\n    → write agents: {} in escadre.yaml\n"
    );
}

#[test]
fn imports_an_equivalent_workspace_and_plans_exactly_its_formatting_updates() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, true);
    let (code, stdout, _) = run(&p, &tools, &["import", "--yes"]);
    assert_eq!(code, Some(0));
    assert!(stdout.ends_with("\n  ✓ reviewer  claude-code  imported\n\n  ~ reviewer  CLAUDE.md  (Escadre will rewrite its formatting on the next apply)\n  ~ reviewer  .claude/settings.json  (Escadre will rewrite its formatting on the next apply)\n\n  Done. 1 imported.\n"), "{stdout}");
    assert_eq!(
        run(&p, &tools, &["plan"]).1,
        "\n  ~ reviewer  claude-code  update\n      ~ CLAUDE.md\n      ~ .claude/settings.json\n\n  1 to update\n"
    );
    assert_eq!(
        run(&p, &tools, &["drift"]).0,
        Some(0),
        "nothing changed outside Escadre"
    );
    assert_eq!(run(&p, &tools, &["apply", "--yes"]).0, Some(0));
    assert_eq!(
        run(&p, &tools, &["plan"]).1,
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
}

#[test]
fn adopts_an_agent_already_in_escadre_yaml_recording_state_only() {
    let p = project_with(
        "# mine\nagents:\n  docs-bot:\n    provider: claude-code\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    skills: [./skills/code-review]\n    rights:\n      allow: [files.read]\n      deny: [shell]\n",
    );
    std::fs::write(p.path("reviewer.md"), "Review pull requests.\n").unwrap();
    std::fs::create_dir_all(p.path("skills/code-review")).unwrap();
    std::fs::write(p.path("skills/code-review/SKILL.md"), SKILL).unwrap();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    let config = p.read("escadre.yaml");
    let (code, stdout, _) = run(&p, &tools, &["import", "--yes"]);
    assert_eq!(code, Some(0));
    assert!(
        stdout.ends_with("\n  ✓ docs-bot  claude-code  adopted\n\n  Done. 1 adopted.\n"),
        "{stdout}"
    );
    assert_eq!(
        p.read("escadre.yaml"),
        config,
        "escadre.yaml stays as it is"
    );
    assert_eq!(
        run(&p, &tools, &["plan"]).1,
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
}

#[test]
fn writes_through_a_symlinked_escadre_yaml_keeping_its_mode() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    let real = p.path("config/real.yaml");
    std::fs::create_dir_all(real.parent().unwrap()).unwrap();
    std::fs::write(&real, "# shared\nversion: 1\nagents: {}\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o640)).unwrap();
    std::os::unix::fs::symlink(&real, p.path("escadre.yaml")).unwrap();
    assert_eq!(run(&p, &tools, &["import", "--yes"]).0, Some(0));
    assert!(
        std::fs::symlink_metadata(p.path("escadre.yaml"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(
        std::fs::read_to_string(&real)
            .unwrap()
            .starts_with("# shared\nversion: 1\nagents:\n  reviewer:\n")
    );
    assert_eq!(
        std::fs::metadata(&real).unwrap().permissions().mode() & 0o777,
        0o640
    );
}

#[test]
fn rolls_back_a_fault_at_every_write() {
    let internal = |what: &str| {
        format!(
            "  ✕ import put everything back: {what}\n    → please report this with escadre --version\n"
        )
    };
    let formatting = internal("plan shows more than formatting updates for reviewer");
    for (fault, stderr) in [
        (
            "dir",
            "  ✕ can't write roles/reviewer.md: injected fault\n".to_string(),
        ),
        (
            "role",
            "  ✕ can't write roles/reviewer.md: injected fault\n".to_string(),
        ),
        (
            "skill",
            "  ✕ can't write skills/code-review/SKILL.md: injected fault\n".to_string(),
        ),
        (
            "config",
            "  ✕ can't write escadre.yaml: injected fault\n".to_string(),
        ),
        (
            "state",
            "  ✕ can't write .escadre/state.json: injected fault\n".to_string(),
        ),
        ("final", formatting.clone()),
        ("plan", formatting.clone()),
        (
            "edit",
            internal("escadre.yaml would change more than the agents it adds"),
        ),
        (
            "touch",
            "  ✕ CLAUDE.md changed while import was running\n    → rerun escadre import\n"
                .to_string(),
        ),
    ] {
        let p = project_with("# keep me\nagents: {}\n");
        let tools = Tools::new(&["claude"]);
        // `plan` makes the final plan refuse the listed formatting updates, so it needs some.
        let ws = reviewer(&p, fault == "plan");
        let (project, home) = (tree(p.dir.path()), tree(&ws));
        let out = p
            .escadre_with(&tools)
            .env("ESCADRE_TEST_IMPORT_FAULT", fault)
            .args(["import", "--yes"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(1), "{fault}");
        assert_eq!(String::from_utf8(out.stderr).unwrap(), stderr, "{fault}");
        assert_eq!(
            tree(p.dir.path()),
            project,
            "{fault}: the project is as it was, directories included"
        );
        if fault != "touch" {
            assert_eq!(
                tree(&ws),
                home,
                "{fault}: the agent's files are as they were"
            );
        }
        let plan = run(&p, &tools, &["plan"]).1;
        assert!(!plan.contains("destroy"), "{fault}: {plan}");
    }
}

#[test]
fn keeps_the_files_escadre_yaml_names_when_it_cant_be_restored() {
    let p = project_with("# keep me\nagents: {}\n");
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    let out = p
        .escadre_with(&tools)
        .env("ESCADRE_TEST_IMPORT_FAULT", "final,restore-config")
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "  ✕ import couldn't restore escadre.yaml, so it kept the role and skill files it wrote\n    → please report this with escadre --version\n"
    );
    // State is back (there was none), escadre.yaml keeps the agent, and its files are there.
    assert!(!p.path(".escadre/state.json").exists());
    assert!(p.read("escadre.yaml").contains("  reviewer:\n"));
    assert_eq!(p.read("roles/reviewer.md"), "Review pull requests.\n");
    assert_eq!(p.read("skills/code-review/SKILL.md"), SKILL);
}

#[test]
fn warns_about_a_stale_lock_and_what_it_couldnt_remove_even_when_it_fails() {
    let p = project_with("# keep me\nagents: {}\n");
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    // A process that ran and is gone (tried again while its pid is reused at once).
    let check = escadre_core::system_processes();
    let pid = (0..100)
        .find_map(|_| {
            let mut child = std::process::Command::new("/usr/bin/true").spawn().unwrap();
            let pid = child.id();
            child.wait().unwrap();
            (check.is_running(pid) == Some(false)).then_some(pid)
        })
        .expect("a pid that isn't running");
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    std::fs::write(
        p.path(".escadre/state.lock"),
        format!("{{\"pid\": {pid}, \"command\": \"apply\"}}\n"),
    )
    .unwrap();
    let out = p
        .escadre_with(&tools)
        .env("ESCADRE_TEST_IMPORT_FAULT", "state,remove")
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let left = |name: &str| {
        format!(
            "  ! couldn't remove {name}: injected fault\n    → remove it yourself before you rerun escadre import\n"
        )
    };
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        format!(
            "  ! removed a lock left by escadre apply (pid {pid}), which isn't running\n{}{}{}{}{}  ✕ can't write .escadre/state.json: injected fault\n",
            left("skills/code-review/SKILL.md"),
            left("roles/reviewer.md"),
            left("skills/code-review"),
            left("skills"),
            left("roles"),
        )
    );
}

#[test]
fn stops_when_a_file_escadre_yaml_names_changed_since_the_preview() {
    let config = "# mine\nagents:\n  docs-bot:\n    provider: claude-code\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    skills: [./skills/code-review]\n    rights:\n      allow: [files.read]\n      deny: [shell]\n";
    let p = project_with(config);
    std::fs::create_dir_all(p.path("skills/code-review")).unwrap();
    std::fs::write(p.path("skills/code-review/SKILL.md"), SKILL).unwrap();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    let out = p
        .escadre_with(&tools)
        .env("ESCADRE_TEST_IMPORT_FAULT", "adopted")
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "  ✕ reviewer.md changed while import was running\n    → rerun escadre import\n",
        "your own edit is a change, never import/internal"
    );
    assert_eq!(p.read("escadre.yaml"), config);
    assert!(!p.path(".escadre").exists());
}

#[test]
fn stops_when_a_file_it_adopted_changed_since_the_preview() {
    let p = project_with("agents: {}\n");
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/reviewer.md"), "Review pull requests.\n").unwrap();
    let out = p
        .escadre_with(&tools)
        .env("ESCADRE_TEST_IMPORT_FAULT", "adopted")
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "  ✕ roles/reviewer.md changed while import was running\n    → rerun escadre import\n"
    );
    assert_eq!(p.read("escadre.yaml"), "agents: {}\n");
    assert!(!p.path("skills").exists() && !p.path(".escadre").exists());
}

#[test]
fn keeps_escadre_yaml_when_the_state_cant_be_restored() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    let out = p
        .escadre_with(&tools)
        .env("ESCADRE_TEST_IMPORT_FAULT", "final,restore-state")
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "  ✕ import couldn't restore .escadre/state.json, so it kept escadre.yaml as written\n    → please report this with escadre --version\n"
    );
    // An agent in state is in escadre.yaml, and its role file is there.
    assert_eq!(p.read("escadre.yaml"), CONFIG);
    assert!(p.path("roles/reviewer.md").exists());
    let state: Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    assert!(state["agents"]["reviewer"].is_object());
}

/// DECISIONS 84 amendment: an `escadre.yaml` that changed since step 3 isn't put back, so the
/// files it names stay too.
#[test]
fn keeps_the_files_it_wrote_when_escadre_yaml_changed_meanwhile() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    let out = p
        .escadre_with(&tools)
        .env("ESCADRE_TEST_IMPORT_FAULT", "reformat,final")
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "  ✕ import couldn't restore escadre.yaml because it changed while import was running, so it kept the role and skill files it wrote\n    → check escadre.yaml, then run escadre plan\n"
    );
    assert_eq!(
        p.read("escadre.yaml"),
        format!("{CONFIG}# saved by an editor\n")
    );
    assert_eq!(p.read("roles/reviewer.md"), "Review pull requests.\n");
    assert_eq!(p.read("skills/code-review/SKILL.md"), SKILL);
    // State is put back: no agent is in it.
    assert!(!p.path(".escadre/state.json").exists());
}

/// DECISIONS 89: a folder that became a link since the preview is refused before anything is
/// written, even when it became one after the other checks, right before the first write.
#[test]
fn checks_for_links_again_before_it_writes() {
    for fault in ["link", "late-link"] {
        checks_for_links_again_with(fault);
    }
}

fn checks_for_links_again_with(fault: &str) {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    let out = p
        .escadre_with(&tools)
        .env("ESCADRE_TEST_IMPORT_FAULT", fault)
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        String::from_utf8(out.stderr).unwrap(),
        "  ✕ roles is a link to nothing, so import can't write roles/reviewer.md through it\n    → remove the link, then rerun escadre import\n"
    );
    let mut left: Vec<String> = std::fs::read_dir(p.dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(left, ["roles"], "only the link the test made");
    assert!(p.path("roles").symlink_metadata().unwrap().is_symlink());
}

#[test]
fn adopts_an_identical_role_file_and_never_deletes_it() {
    let p = project_with("agents: {}\n");
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/reviewer.md"), "Review pull requests.\n").unwrap();
    let out = p
        .escadre_with(&tools)
        .env("ESCADRE_TEST_IMPORT_FAULT", "state")
        .args(["import", "--yes"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(
        p.read("roles/reviewer.md"),
        "Review pull requests.\n",
        "never deleted"
    );
    assert_eq!(p.read("escadre.yaml"), "agents: {}\n");
    assert!(!p.path("skills").exists());
}

#[test]
fn refuses_to_write_while_another_command_holds_the_lock() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    let me = std::process::id();
    std::fs::write(
        p.path(".escadre/state.lock"),
        format!("{{\"pid\": {me}, \"command\": \"apply\"}}\n"),
    )
    .unwrap();
    let (code, _, stderr) = run(&p, &tools, &["import", "--yes"]);
    assert_eq!(code, Some(1));
    assert_eq!(
        stderr,
        format!(
            "  ✕ escadre apply (pid {me}) is using .escadre/state.json\n    → wait for it to finish, or delete .escadre/state.lock if no escadre is running\n"
        )
    );
    assert!(!p.path("escadre.yaml").exists() && !p.path("roles").exists());
    let out = p
        .escadre_with(&tools)
        .args(["import", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0), "the preview needs no lock");
}

#[test]
fn reports_what_it_wrote_in_json() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    reviewer(&p, false);
    let out = p
        .escadre_with(&tools)
        .args(["import", "--yes", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document["written"],
        json!([
            "roles/reviewer.md",
            "skills/code-review/SKILL.md",
            "escadre.yaml"
        ])
    );
    assert_eq!(document["candidates"][0]["applied"], json!(true));
}

/// `~/agents/<name>`, as Escadre renders it, with the skill `code-review` holding `skill`.
fn workspace(p: &Project, name: &str, skill: &[(&str, &str)]) -> std::path::PathBuf {
    let dir = p.home.path().join("agents").join(name);
    let skills = dir.join(".claude/skills/code-review");
    std::fs::create_dir_all(&skills).unwrap();
    std::fs::write(
        dir.join("CLAUDE.md"),
        format!("{HEADER}Review pull requests.\n"),
    )
    .unwrap();
    std::fs::write(dir.join(".claude/settings.json"), SETTINGS).unwrap();
    for (path, content) in skill {
        std::fs::write(skills.join(path), content).unwrap();
    }
    trust(p, &dir);
    dir
}

#[test]
fn writes_a_skill_two_agents_share_once_and_one_that_differs_beside_it() {
    // The same skill in two workspaces: one folder, written once, used by both.
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    workspace(&p, "helper", &[("SKILL.md", SKILL)]);
    workspace(&p, "reviewer", &[("SKILL.md", SKILL)]);
    let (code, stdout, stderr) = run(&p, &tools, &["import", "--yes", "--json"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["written"],
        json!([
            "roles/helper.md",
            "skills/code-review/SKILL.md",
            "roles/reviewer.md",
            "escadre.yaml"
        ])
    );
    let config = p.read("escadre.yaml");
    assert_eq!(
        config.matches("skills: [./skills/code-review]").count(),
        2,
        "{config}"
    );
    assert_eq!(
        run(&p, &tools, &["plan"]).1,
        "\n  No changes. Your agents match escadre.yaml.\n"
    );

    // The second holds one more file: its folder goes under its own name, and the first
    // agent's folder never gains that file.
    let p = empty_project();
    workspace(&p, "helper", &[("SKILL.md", SKILL)]);
    workspace(
        &p,
        "reviewer",
        &[("SKILL.md", SKILL), ("notes.md", "Be kind.\n")],
    );
    let (code, stdout, stderr) = run(&p, &tools, &["import", "--yes", "--json"]);
    assert_eq!(code, Some(0), "{stdout}{stderr}");
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["written"],
        json!([
            "roles/helper.md",
            "skills/code-review/SKILL.md",
            "roles/reviewer.md",
            "skills/reviewer/code-review/SKILL.md",
            "skills/reviewer/code-review/notes.md",
            "escadre.yaml"
        ])
    );
    assert!(!p.path("skills/code-review/notes.md").exists());
    assert_eq!(
        run(&p, &tools, &["plan"]).1,
        "\n  No changes. Your agents match escadre.yaml.\n"
    );
    tools.assert_only_version();
}

#[test]
fn plans_the_agents_it_doesnt_import_only_when_it_writes() {
    let fleet = common::Fleet::new(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n  other:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/other\n    role: ./reviewer.md\n",
    );
    let p = &fleet.project;
    let tools = Tools::new(&["claude"]);
    reviewer(p, false);
    let escadre = |args: &[&str]| {
        let path = tools.search_path(&format!("{}:", fleet.bin_path()));
        let out = p
            .escadre_with(&tools)
            .env("PATH", path)
            .env("ESCADRE_FAKE_SSH_ROOT", fleet.root.path())
            .args(args)
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8(out.stdout).unwrap())
    };
    let (code, stdout) = escadre(&["import"]);
    assert_eq!(code, Some(0), "{stdout}");
    assert!(stdout.contains("+ reviewer"), "{stdout}");
    assert_eq!(
        fleet.calls(),
        Vec::<String>::new(),
        "the preview reaches no host"
    );
    let (code, stdout) = escadre(&["import", "--yes"]);
    assert_eq!(code, Some(0), "{stdout}");
    assert!(stdout.ends_with("  Done. 1 imported.\n"), "{stdout}");
    assert!(
        fleet.calls().iter().any(|c| c.contains("ci-1.internal")),
        "--yes compares the other agent's plan before and after"
    );
}
