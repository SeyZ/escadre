mod common;

use common::{Fleet, Project, project_with};
use predicates::str::contains;

const AGENT: &str = "    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      allow: [files.read]\n      deny: [shell]\n";
const AGENTS_MD: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nReview pull requests.\n";
const CONFIG_TOML: &str = "# Managed by Escadre. Edit escadre.yaml instead.

approval_policy = \"on-request\"
approvals_reviewer = \"user\"
sandbox_mode = \"read-only\"
web_search = \"disabled\"

[features]
shell_tool = false
";

fn reviewer(provider: &str) -> String {
    format!(
        "agents:\n  reviewer:\n{}",
        AGENT.replace("claude-code", provider)
    )
}

/// The agent's workspace as Escadre names it (the project directory, symlinks resolved).
fn workspace(p: &Project) -> String {
    let dir = std::fs::canonicalize(p.dir.path()).unwrap();
    dir.join("ws").to_string_lossy().into_owned()
}

/// Your Codex config with Escadre's trust table for `workspace` after `yours`.
fn trusted(yours: &str, workspace: &str) -> String {
    format!("{yours}\n[projects.\"{workspace}\"]\ntrust_level = \"trusted\"\n")
}

#[test]
fn switches_an_agent_to_codex_and_back() {
    let p = project_with(&reviewer("claude-code"));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(p.path("ws/notes.md"), "mine\n").unwrap();
    let user_config = p.home.path().join(".codex/config.toml");
    std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    std::fs::write(&user_config, "model = \"o3\"\n").unwrap();

    std::fs::write(p.path("escadre.yaml"), reviewer("codex")).unwrap();
    p.escadre().arg("plan").assert().code(0).stderr("").stdout(
        "\n  + reviewer  codex        create\n  - reviewer  claude-code  destroy (after create)\n\n  1 to create, 1 to destroy\n",
    );
    p.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains(
            "\n\n  ✓ reviewer  codex        created\n  ✓ reviewer  claude-code  destroyed\n\n  Done. 1 created, 1 destroyed.\n",
        ));
    assert_eq!(p.read("ws/AGENTS.md"), AGENTS_MD);
    assert_eq!(p.read("ws/.codex/config.toml"), CONFIG_TOML);
    assert_eq!(
        std::fs::read_to_string(&user_config).unwrap(),
        trusted("model = \"o3\"\n", &workspace(&p))
    );
    assert!(!p.path("ws/CLAUDE.md").exists());
    assert!(!p.path("ws/.claude").exists());
    assert_eq!(p.read("ws/notes.md"), "mine\n");
    let state = p.read(".escadre/state.json");
    assert!(state.contains("\"provider\": \"codex\"") && !state.contains("retiring"));
    p.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");

    std::fs::write(p.path("escadre.yaml"), reviewer("claude-code")).unwrap();
    p.escadre().arg("plan").assert().code(0).stdout(
        "\n  + reviewer  claude-code  create\n  - reviewer  codex        destroy (after create)\n\n  1 to create, 1 to destroy\n",
    );
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    assert!(p.read("ws/CLAUDE.md").contains("Review pull requests."));
    assert!(!p.path("ws/AGENTS.md").exists());
    assert!(!p.path("ws/.codex").exists());
    assert_eq!(p.read("ws/notes.md"), "mine\n");
    assert_eq!(
        std::fs::read_to_string(&user_config).unwrap(),
        "model = \"o3\"\n"
    );
}

#[test]
fn leaves_your_own_codex_settings_out_of_drift() {
    let p = project_with(&reviewer("codex"));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let user_config = p.home.path().join(".codex/config.toml");
    let initial_config = std::fs::read_to_string(&user_config).unwrap();
    assert_eq!(initial_config, trusted("", &workspace(&p)).trim_start());
    let trust_and_yours = format!("{initial_config}\n[tui]\nanimations = false\n");
    std::fs::write(&user_config, &trust_and_yours).unwrap();
    p.escadre()
        .arg("drift")
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");

    std::fs::write(
        &user_config,
        trust_and_yours.replace("\"trusted\"", "\"untrusted\""),
    )
    .unwrap();
    p.escadre()
        .arg("drift")
        .assert()
        .code(2)
        .stdout("\n  - reviewer  ~/.codex/config.toml (trust)  deleted outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n");
}

#[test]
fn refuses_to_plan_or_apply_over_a_trust_entry_you_wrote() {
    let p = project_with(&reviewer("codex"));
    let user_config = p.home.path().join(".codex/config.toml");
    std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    let ws = workspace(&p);
    let yours = format!("[projects.\"{ws}\"]\ntrust_level = \"trusted\"\n");
    std::fs::write(&user_config, &yours).unwrap();
    let refusal = "  ✕ reviewer: ~/.codex/config.toml (trust) already exists and isn't managed by Escadre\n    → remove it, or point reviewer at an empty workspace\n";
    for args in [vec!["plan"], vec!["apply", "--yes"]] {
        p.escadre()
            .args(args)
            .assert()
            .code(1)
            .stdout("")
            .stderr(refusal);
    }
    assert!(!p.path("ws").exists());
    assert!(!p.path(".escadre").exists());
    assert_eq!(std::fs::read_to_string(&user_config).unwrap(), yours);
}

/// `escadre` in `p` with a `PATH` that holds no program at all.
fn sealed(p: &Project) -> assert_cmd::Command {
    let mut cmd = p.escadre();
    cmd.env("PATH", p.home.path().join("no-programs"));
    cmd
}

/// Writes your Codex config in `p`'s home.
fn your_codex_config(p: &Project, text: &str) -> std::path::PathBuf {
    let user_config = p.home.path().join(".codex/config.toml");
    std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    std::fs::write(&user_config, text).unwrap();
    user_config
}

#[test]
fn stops_plan_and_apply_when_inspect_finds_an_error() {
    let p = project_with(&reviewer("codex"));
    sealed(&p).args(["apply", "--yes"]).assert().code(0);
    let state = p.read(".escadre/state.json");
    std::fs::write(p.path("reviewer.md"), "Review pull requests carefully.\n").unwrap();
    let ws = workspace(&p);
    let inline = format!("projects = {{ \"{ws}\" = {{ trust_level = \"trusted\" }} }}\n");
    let user_config = your_codex_config(&p, &inline);
    let refusal = "  ✕ reviewer: ~/.codex/config.toml sets projects inline, so Escadre can't add its trust entry safely\n    → rewrite it with [projects.\"<W>\"] tables\n";
    for args in [vec!["plan"], vec!["apply", "--yes"]] {
        sealed(&p)
            .args(args)
            .assert()
            .code(1)
            .stdout("")
            .stderr(refusal);
    }
    assert_eq!(p.read(".escadre/state.json"), state);
    assert_eq!(p.read("ws/AGENTS.md"), AGENTS_MD);
    assert_eq!(p.read("ws/.codex/config.toml"), CONFIG_TOML);
    assert_eq!(std::fs::read_to_string(&user_config).unwrap(), inline);
}

#[test]
fn never_shows_your_codex_config_in_an_error() {
    let p = project_with(&reviewer("codex"));
    your_codex_config(
        &p,
        "model = \"o3\"\nhttp_headers = { Authorization = \"Bearer sk-live-SECRET\" broken }\n",
    );
    sealed(&p)
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer: ~/.codex/config.toml isn't valid TOML (line 2, column 58)\n");
    let out = sealed(&p).args(["plan", "--json"]).assert().code(1);
    let json = String::from_utf8(out.get_output().stdout.clone()).unwrap();
    assert!(
        json.contains("\"message\": \"~/.codex/config.toml isn't valid TOML (line 2, column 58)\"")
    );
    assert!(!json.contains("SECRET"));
    assert!(!p.path("ws").exists());
}

#[test]
fn preserves_user_comments_and_tables_in_codex_config() {
    let p = project_with(&reviewer("codex"));
    let user_config = p.home.path().join(".codex/config.toml");
    std::fs::create_dir_all(user_config.parent().unwrap()).unwrap();
    let user_content =
        "# My personal config\nmodel = \"o3\"\n\n[tui]\n# I like it fast\nanimations = false\n";
    std::fs::write(&user_config, user_content).unwrap();

    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let with_trust = std::fs::read_to_string(&user_config).unwrap();
    assert!(with_trust.starts_with(user_content));
    assert!(with_trust.contains(&format!("[projects.\"{}\"]", workspace(&p))));

    std::fs::write(p.path("escadre.yaml"), reviewer("claude-code")).unwrap();
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    assert_eq!(std::fs::read_to_string(&user_config).unwrap(), user_content);
}

#[test]
fn tells_you_which_rights_codex_cant_enforce() {
    let p = project_with(
        "agents:\n  reviewer:\n    provider: codex\n    workspace: ./ws\n    role: ./reviewer.md\n    rights:\n      ask: [shell]\n",
    );
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer: codex can't ask before shell  escadre.yaml:7:7\n    → move shell to allow or deny\n");
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  reviewer:\n    provider: codex\n    workspace: ./ws\n    role: ./reviewer.md\n",
    )
    .unwrap();
    p.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n")
        .stderr("  ! reviewer: codex runs shell commands without asking, inside its sandbox  escadre.yaml:2:3\n    → add shell to allow or deny to make this explicit\n");
}

#[test]
fn trusts_each_hosts_workspace_in_that_hosts_codex_home() {
    let f = Fleet::new(&format!(
        "targets:\n  ci:\n    hosts: [ci-1.internal, ci-2.internal]\nagents:\n  reviewer:\n{}",
        AGENT
            .replace("claude-code", "codex\n    on: ci")
            .replace("./ws", "~/agents/reviewer")
    ));
    let alt = f.root.path().join("ci-2.internal/codex");
    std::fs::create_dir_all(f.root.path().join("ci-2.internal")).unwrap();
    std::fs::write(
        f.root.path().join("ci-2.internal/env"),
        format!("CODEX_HOME='{}'\n", alt.display()),
    )
    .unwrap();
    f.escadre()
        .env("CODEX_HOME", f.project.home.path().join("local-codex"))
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  ✓ reviewer  codex  created  on ci\n"));
    let block = |host: &str| {
        trusted("", &format!("{}/agents/reviewer", f.home(host).display()))
            .trim_start()
            .to_string()
    };
    assert_eq!(
        f.read("ci-1.internal", ".codex/config.toml"),
        block("ci-1.internal")
    );
    assert_eq!(
        std::fs::read_to_string(alt.join("config.toml")).unwrap(),
        block("ci-2.internal")
    );
    assert_eq!(
        f.read("ci-2.internal", "agents/reviewer/.codex/config.toml"),
        CONFIG_TOML
    );
    assert!(!f.home("ci-2.internal").join(".codex").exists());
    assert!(!f.project.home.path().join("local-codex").exists());
}

/// DECISIONS 178 (b): your Codex config kept as a link into a dotfiles folder is followed, as
/// before M11: the link stays, its target gets the trust table and keeps its mode.
#[test]
fn writes_your_codex_config_through_its_link_and_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let p = project_with(&reviewer("codex"));
    let dotfiles = p.home.path().join("dotfiles");
    std::fs::create_dir_all(&dotfiles).unwrap();
    std::fs::create_dir_all(p.home.path().join(".codex")).unwrap();
    let target = dotfiles.join("codex.toml");
    let yours = "[tui]\nanimations = false\n";
    std::fs::write(&target, yours).unwrap();
    std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600)).unwrap();
    let link = p.home.path().join(".codex/config.toml");
    std::os::unix::fs::symlink("../dotfiles/codex.toml", &link).unwrap();
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_to_string(&target).unwrap(),
        trusted(yours, &workspace(&p))
    );
    let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    p.escadre().args(["destroy", "--yes"]).assert().code(0);
    assert!(
        std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(std::fs::read_to_string(&target).unwrap(), yours);
    let mode = std::fs::metadata(&target).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

/// DECISIONS 180 (c): a managed block in a file inside the workspace (a Codex home set there)
/// refuses a link at that file, whether the block is removed or rewritten.
#[test]
fn refuses_a_link_at_a_file_holding_a_managed_block_in_the_workspace() {
    let p = project_with(&reviewer("codex"));
    let codex_home = std::fs::canonicalize(p.dir.path()).unwrap().join("ws/ch");
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.env("CODEX_HOME", &codex_home).args(args);
        cmd
    };
    run(&["apply", "--yes"]).assert().code(0);
    let outside = p.home.path().join("outside/v.toml");
    std::fs::create_dir_all(outside.parent().unwrap()).unwrap();
    let theirs = format!(
        "# victim keeps this\n{}",
        std::fs::read_to_string(codex_home.join("config.toml")).unwrap()
    );
    std::fs::write(&outside, &theirs).unwrap();
    std::fs::remove_file(codex_home.join("config.toml")).unwrap();
    std::os::unix::fs::symlink(&outside, codex_home.join("config.toml")).unwrap();
    let error = "  ✕ reviewer: ch/config.toml is a link, so Escadre won't edit the block it manages there\n    → replace the link with a copy of the file it points to\n";
    // Rewriting the block (any plan renders it), then removing it (DECISIONS 186 (a)).
    for args in [&["plan"][..], &["apply", "--yes"], &["destroy", "--yes"]] {
        run(args).assert().code(1).stdout("").stderr(error);
    }
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), theirs);
}

const LINKED_BLOCK: &str = "  ✕ reviewer: ch/config.toml is a link, so Escadre won't edit the block it manages there\n    → replace the link with a copy of the file it points to\n";

/// review-redesign R1 (DECISIONS 186 (a)): a link at the block's file in the workspace whose
/// target goes through another link and back up (`L/../config.toml`), and one to a file in the
/// same folder, are refused on removal, for a declared destroy and for a drop.
#[test]
fn refuses_to_remove_a_block_through_any_link_at_its_file_in_the_workspace() {
    for (case, drop) in [
        ("dotdot", false),
        ("dotdot", true),
        ("same", false),
        ("same", true),
    ] {
        let p = project_with(&reviewer("codex"));
        let codex_home = std::fs::canonicalize(p.dir.path()).unwrap().join("ws/ch");
        let run = |args: &[&str]| {
            let out = p
                .escadre()
                .env("CODEX_HOME", &codex_home)
                .args(args)
                .output()
                .unwrap();
            (out.status.code(), String::from_utf8(out.stderr).unwrap())
        };
        assert_eq!(run(&["apply", "--yes"]).0, Some(0));
        let config = codex_home.join("config.toml");
        let theirs = format!(
            "# victim keeps this\n{}",
            std::fs::read_to_string(&config).unwrap()
        );
        let victim = match case {
            "dotdot" => {
                let outside = p.home.path().join("outside");
                std::fs::create_dir_all(outside.join("sub")).unwrap();
                std::os::unix::fs::symlink(outside.join("sub"), codex_home.join("L")).unwrap();
                outside.join("config.toml")
            }
            _ => codex_home.join("user.toml"),
        };
        std::fs::write(&victim, &theirs).unwrap();
        std::fs::remove_file(&config).unwrap();
        let target = match case {
            "dotdot" => "L/../config.toml",
            _ => "user.toml",
        };
        std::os::unix::fs::symlink(target, &config).unwrap();
        let outcome = match drop {
            true => {
                std::fs::write(p.path("escadre.yaml"), "agents: {}\n").unwrap();
                run(&["apply", "--yes"])
            }
            false => run(&["destroy", "--yes"]),
        };
        assert_eq!(
            outcome,
            (Some(1), LINKED_BLOCK.to_string()),
            "{case} {drop}"
        );
        assert_eq!(
            std::fs::read_to_string(&victim).unwrap(),
            theirs,
            "{case} {drop}"
        );
    }
}

/// DECISIONS 184 (b): removing the trust block from `codex_home/config.toml`, refused.
fn moved_block(codex_home: &std::path::Path) -> String {
    let file = codex_home.join("config.toml");
    let file = file.display();
    format!(
        "  ✕ reviewer: {file} (trust) now resolves to another folder than the one Escadre wrote to, so Escadre won't remove it\n    → check the links on the way to {file}, or remove it by hand\n"
    )
}

/// fix2 J2 and the m2 variant, fix3 P2: once the agent is dropped, a link at its Codex home,
/// or at the file holding the block, is refused, whatever the recorded workspace says.
#[test]
fn refuses_a_dropped_agents_block_through_a_link_in_its_workspace() {
    for (at_file, strip) in [(false, false), (true, false), (false, true), (true, true)] {
        let p = project_with(&reviewer("codex"));
        let codex_home = std::fs::canonicalize(p.dir.path()).unwrap().join("ws/ch");
        let run = |args: &[&str]| {
            let mut cmd = p.escadre();
            cmd.env("CODEX_HOME", &codex_home).args(args);
            cmd
        };
        run(&["apply", "--yes"]).assert().code(0);
        if strip {
            // A hand-edited workspace that has nothing to do with the files.
            let path = p.path(".escadre/state.json");
            let mut state: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let elsewhere = p.home.path().join("elsewhere");
            state["agents"]["reviewer"]["workspace"] = elsewhere.to_string_lossy().as_ref().into();
            std::fs::write(&path, state.to_string()).unwrap();
        }
        let outside = p.home.path().join("outside/och");
        std::fs::create_dir_all(&outside).unwrap();
        let theirs = format!(
            "# victim keeps this\n{}",
            std::fs::read_to_string(codex_home.join("config.toml")).unwrap()
        );
        std::fs::write(outside.join("config.toml"), &theirs).unwrap();
        if at_file {
            std::fs::remove_file(codex_home.join("config.toml")).unwrap();
            std::os::unix::fs::symlink(outside.join("config.toml"), codex_home.join("config.toml"))
                .unwrap();
        } else {
            std::fs::remove_dir_all(&codex_home).unwrap();
            std::os::unix::fs::symlink(&outside, &codex_home).unwrap();
        }
        std::fs::write(p.path("escadre.yaml"), "agents: {}\n").unwrap();
        let out = run(&["apply", "--yes"]).output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        // A link at the file in the recorded workspace is refused whatever its target; with a
        // hand-edited workspace, its target's folder still isn't the recorded one.
        let error = match (at_file, strip) {
            (true, false) => LINKED_BLOCK.to_string(),
            _ => moved_block(&codex_home),
        };
        assert_eq!(
            (out.status.code(), stderr),
            (Some(1), error),
            "{at_file} {strip}"
        );
        assert_eq!(
            std::fs::read_to_string(outside.join("config.toml")).unwrap(),
            theirs,
            "{at_file}"
        );
    }
}

/// DECISIONS 186 (a): the folder a removal checks is resolved by the file system, so a `..` after
/// a link goes up from the link's target. Your Codex config outside the workspace, linked after
/// apply through `L/../config.toml`, leads to another folder, and its block isn't removed there.
#[test]
fn resolves_a_dot_dot_after_a_link_the_way_the_file_system_does() {
    let p = project_with(&reviewer("codex"));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let codex = p.home.path().join(".codex");
    let config = codex.join("config.toml");
    let outside = p.home.path().join("outside");
    std::fs::create_dir_all(outside.join("sub")).unwrap();
    let theirs = format!(
        "# victim keeps this\n{}",
        std::fs::read_to_string(&config).unwrap()
    );
    std::fs::write(outside.join("config.toml"), &theirs).unwrap();
    std::os::unix::fs::symlink(outside.join("sub"), codex.join("L")).unwrap();
    std::fs::remove_file(&config).unwrap();
    std::os::unix::fs::symlink("L/../config.toml", &config).unwrap();
    let out = p.escadre().args(["destroy", "--yes"]).output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains("~/.codex/config.toml (trust) now resolves to another folder"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("config.toml")).unwrap(),
        theirs
    );
}

/// DECISIONS 186 (c): a link that loops on the way to a file Escadre would write is refused at
/// plan time, before any write.
#[test]
fn refuses_a_looping_link_before_writing_anything() {
    let p = project_with(&reviewer("codex"));
    std::os::unix::fs::symlink(".codex", p.home.path().join(".codex")).unwrap();
    for args in [&["plan"][..], &["apply", "--yes"]] {
        let out = p.escadre().args(args).output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(stderr.contains("/.codex/config.toml"), "{args:?}: {stderr}");
    }
    assert!(!p.path("ws").exists());
    assert!(!p.path(".escadre").exists());
}
