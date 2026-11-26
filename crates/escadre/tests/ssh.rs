mod common;

use common::Fleet;
use predicates::str::contains;

const TARGET: &str = "targets:\n  ci:\n    hosts: [ci-1.internal, ci-2.internal]\n";
const REMOTE: &str = "  reviewer:\n    provider: claude-code\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./reviewer.md\n    rights:\n      allow: [files.read]\n";
const LOCAL: &str =
    "  writer:\n    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n";
const CLAUDE_MD: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nReview pull requests.\n";

fn fleet() -> Fleet {
    Fleet::new(&format!("{TARGET}agents:\n{REMOTE}"))
}

#[test]
fn validates_without_contacting_hosts() {
    let f = fleet();
    f.escadre()
        .arg("validate")
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    assert!(f.calls().is_empty());
    f.configure(&format!(
        "{TARGET}agents:\n{}",
        REMOTE.replace("~/agents/reviewer", "./agents/reviewer")
    ));
    f.escadre()
        .arg("validate")
        .assert()
        .code(1)
        .stderr("  ✕ reviewer: reviewer runs on ci, so its workspace must start with / or ~/  escadre.yaml:8:5\n    → use workspace: ~/agents/reviewer\n");
}

#[test]
fn deploys_local_and_remote_agents_from_one_file() {
    let f = Fleet::new(&format!("{TARGET}agents:\n{REMOTE}{LOCAL}"));
    f.escadre().arg("plan").assert().code(0).stderr("").stdout(
        "\n  + reviewer  claude-code  create  on ci\n      + allow  files.read\n  + writer    claude-code  create\n\n  2 to create\n",
    );
    f.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains(
            "\n\n  ✓ reviewer  claude-code  created  on ci\n  ✓ writer    claude-code  created\n\n  Done. 2 created.\n",
        ));
    for host in ["ci-1.internal", "ci-2.internal"] {
        assert_eq!(f.read(host, "agents/reviewer/CLAUDE.md"), CLAUDE_MD);
        assert!(
            f.read(host, "agents/reviewer/.claude/settings.json")
                .contains("\"Read\"")
        );
    }
    assert_eq!(f.project.read("ws/CLAUDE.md"), CLAUDE_MD);
    assert!(!f.project.home.path().join("agents").exists());

    let state: serde_json::Value =
        serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    let reviewer = &state["agents"]["reviewer"];
    assert_eq!(reviewer["target"], "ci");
    let id = |host: &str, label: &str| {
        format!(
            "ssh://{host}/file:{}/agents/reviewer/{label}",
            f.home(host).display()
        )
    };
    let keys: Vec<&String> = reviewer["resources"].as_object().unwrap().keys().collect();
    assert_eq!(
        keys,
        [
            &id("ci-1.internal", "CLAUDE.md"),
            &id("ci-1.internal", ".claude/settings.json"),
            &id("ci-2.internal", "CLAUDE.md"),
            &id("ci-2.internal", ".claude/settings.json"),
        ]
    );
    assert_eq!(
        reviewer["resources"][id("ci-2.internal", "CLAUDE.md")]["host"],
        "ci-2.internal"
    );
    assert!(state["agents"]["writer"].get("target").is_none());

    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
}

#[test]
fn detects_and_repairs_drift_on_one_host() {
    let f = fleet();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(
        f.home("ci-2.internal").join("agents/reviewer/CLAUDE.md"),
        "edited\n",
    )
    .unwrap();
    f.escadre()
        .arg("drift")
        .assert()
        .code(2)
        .stdout("\n  ~ reviewer  ci-2.internal:CLAUDE.md  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n");
    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  ~ reviewer  claude-code  update  on ci\n      ~ ci-2.internal:CLAUDE.md  (changed outside Escadre)\n\n  1 to update\n");
    f.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  ✓ reviewer  claude-code  updated  on ci\n"));
    assert_eq!(
        f.read("ci-2.internal", "agents/reviewer/CLAUDE.md"),
        CLAUDE_MD
    );
    f.escadre()
        .arg("drift")
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
}

#[test]
fn reads_user_settings_on_each_host_not_on_this_machine() {
    let f = fleet();
    let settings = |dir: &std::path::Path, rule: &str| {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(
            dir.join("settings.json"),
            format!(r#"{{"permissions":{{"allow":["{rule}"]}}}}"#),
        )
        .unwrap();
    };
    settings(&f.project.home.path().join(".claude"), "Bash");
    settings(&f.home("ci-1.internal").join(".claude"), "WebFetch");
    let config_dir = f.root.path().join("ci-2.internal/claude config");
    settings(&config_dir, "WebSearch");
    std::fs::write(
        f.root.path().join("ci-2.internal/env"),
        format!("CLAUDE_CONFIG_DIR='{}'\n", config_dir.display()),
    )
    .unwrap();
    f.escadre().arg("plan").assert().code(0).stderr(format!(
        "  ! reviewer on ci-1.internal: your user settings also allow: WebFetch\n    → remove them from {}/.claude/settings.json, or deny them in escadre.yaml\n  ! reviewer on ci-2.internal: your user settings also allow: WebSearch\n    → remove them from {}/settings.json, or deny them in escadre.yaml\n",
        f.home("ci-1.internal").display(),
        config_dir.display()
    ));
}

#[test]
fn moves_the_agent_to_other_hosts() {
    let f = fleet();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    std::fs::write(
        f.home("ci-1.internal").join("agents/reviewer/notes.md"),
        "mine\n",
    )
    .unwrap();
    f.configure(&format!(
        "{}agents:\n{REMOTE}",
        TARGET.replace(
            "ci-1.internal, ci-2.internal",
            "ci-2.internal, ci-3.internal"
        )
    ));
    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  ~ reviewer  claude-code  update  on ci\n      + ci-3.internal:CLAUDE.md\n      + ci-3.internal:.claude/settings.json\n      - ci-1.internal:CLAUDE.md\n      - ci-1.internal:.claude/settings.json\n\n  1 to update\n");
    f.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  ✓ reviewer  claude-code  updated  on ci\n"));
    assert_eq!(
        f.read("ci-3.internal", "agents/reviewer/CLAUDE.md"),
        CLAUDE_MD
    );
    let old = f.home("ci-1.internal").join("agents/reviewer");
    assert!(!old.join("CLAUDE.md").exists() && !old.join(".claude").exists());
    assert_eq!(
        f.read("ci-1.internal", "agents/reviewer/notes.md"),
        "mine\n"
    );
}

#[test]
fn destroys_through_the_state_after_the_target_is_removed_from_the_file() {
    let f = fleet();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure("agents: {}\n");
    let before = f.calls().len();
    f.escadre()
        .args(["destroy", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  - reviewer  claude-code  destroy  on ci\n"))
        .stdout(contains("  ✓ reviewer  claude-code  destroyed  on ci\n"));
    for host in ["ci-1.internal", "ci-2.internal"] {
        assert!(!f.home(host).join("agents/reviewer/CLAUDE.md").exists());
        assert!(f.home(host).join("agents/reviewer").exists());
    }
    let state: serde_json::Value =
        serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    assert_eq!(state["agents"], serde_json::json!({}));
    assert!(
        f.calls()[before..]
            .iter()
            .any(|c| c.contains(" -- ci-1.internal rm -f "))
    );
}

#[test]
fn names_the_unreachable_host_and_still_closes_connections() {
    let f = Fleet::new(&format!(
        "{}agents:\n{REMOTE}",
        TARGET.replace("ci-2.internal", "down.internal")
    ));
    f.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer on down.internal: can't reach down.internal: ssh: connect to host down.internal port 22: Connection refused\n    → check that ssh down.internal works without a password prompt\n");
    let closed: Vec<String> = f
        .calls()
        .iter()
        .filter(|c| c.contains(" -O exit "))
        .map(|c| c.rsplit(' ').next().unwrap().to_string())
        .collect();
    assert_eq!(closed, ["ci-1.internal", "down.internal"]);
}

#[test]
fn multiplexes_connections_unless_turned_off() {
    let f = fleet();
    f.escadre().arg("plan").assert().code(0);
    let calls = f.calls();
    let (exits, operations): (Vec<&String>, Vec<&String>) =
        calls.iter().partition(|c| c.contains(" -O exit "));
    assert_eq!(exits.len(), 2);
    let control_path = operations[0]
        .split(' ')
        .find(|arg| arg.starts_with("ControlPath="))
        .unwrap();
    assert!(control_path.starts_with("ControlPath=/tmp/escadre-") && control_path.ends_with("-%C"));
    for call in &calls {
        assert!(call.contains(control_path), "{call}");
    }
    for call in &operations {
        assert!(call.starts_with("-o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -o ControlMaster=auto -o ControlPath=/tmp/escadre-"));
        assert!(call.contains("-o ControlPersist=60 -- ci-"), "{call}");
    }

    let before = calls.len();
    f.escadre()
        .arg("plan")
        .env("ESCADRE_SSH_MULTIPLEX", "0")
        .assert()
        .code(0);
    let unplexed = &f.calls()[before..];
    assert!(!unplexed.is_empty());
    for call in unplexed {
        assert!(
            call.starts_with("-o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -- ci-"),
            "{call}"
        );
    }
}

#[test]
fn connects_with_the_targets_user_port_and_identity() {
    let f = Fleet::new(&format!(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\n    user: deploy\n    port: 2222\n    identity: ./keys/ci\nagents:\n{REMOTE}"
    ));
    std::fs::create_dir(f.project.path("keys")).unwrap();
    std::fs::write(f.project.path("keys/ci"), "key\n").unwrap();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    let identity = std::fs::canonicalize(f.project.path("keys/ci")).unwrap();
    let calls = f.calls();
    assert!(
        calls[0].contains(&format!(
            "-p 2222 -i {} -l deploy -- ci-1.internal ",
            identity.display()
        )),
        "{}",
        calls[0]
    );
    assert!(
        calls
            .last()
            .unwrap()
            .ends_with(" -O exit -p 2222 -l deploy -- ci-1.internal")
    );
    std::fs::remove_file(f.home("ci-1.internal").join("agents/reviewer/CLAUDE.md")).unwrap();
    f.escadre()
        .arg("drift")
        .assert()
        .code(2)
        .stdout("\n  - reviewer  ci-1.internal:CLAUDE.md  deleted outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it.\n");
}

#[test]
fn local_environment_does_not_leak_to_fake_hosts() {
    let f = fleet();
    // Set CLAUDE_CONFIG_DIR locally to a path with Bash permission
    let local_config_dir = f.project.home.path().join("local-config");
    std::fs::create_dir_all(&local_config_dir).unwrap();
    std::fs::write(
        local_config_dir.join("settings.json"),
        r#"{"permissions":{"allow":["Bash"]}}"#,
    )
    .unwrap();

    // Set CLAUDE_CONFIG_DIR on the remote host to a different path with WebFetch permission
    let remote_config_dir = f.root.path().join("ci-1.internal/remote-config");
    std::fs::create_dir_all(&remote_config_dir).unwrap();
    std::fs::write(
        remote_config_dir.join("settings.json"),
        r#"{"permissions":{"allow":["WebFetch"]}}"#,
    )
    .unwrap();
    std::fs::write(
        f.root.path().join("ci-1.internal/env"),
        format!("CLAUDE_CONFIG_DIR='{}'\n", remote_config_dir.display()),
    )
    .unwrap();

    // Run with local CLAUDE_CONFIG_DIR set - it should NOT affect the remote host
    let output = f
        .escadre()
        .env("CLAUDE_CONFIG_DIR", &local_config_dir)
        .arg("plan")
        .assert()
        .code(0)
        .get_output()
        .stderr
        .clone();
    let stderr = String::from_utf8_lossy(&output);
    // The remote host should see WebFetch (from its own env), not Bash (from local env)
    assert!(
        stderr.contains("WebFetch"),
        "Expected WebFetch from remote env, got: {stderr}"
    );
    assert!(
        !stderr.contains("Bash"),
        "Local Bash permission leaked to remote host: {stderr}"
    );
}

#[test]
fn keeps_the_files_when_the_target_gains_a_default_user_and_port() {
    let f = fleet();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure(&format!(
        "{TARGET}    user: deploy\n    port: 22\nagents:\n{REMOTE}"
    ));
    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    for host in ["ci-1.internal", "ci-2.internal"] {
        assert_eq!(f.read(host, "agents/reviewer/CLAUDE.md"), CLAUDE_MD);
        assert!(
            f.home(host)
                .join("agents/reviewer/.claude/settings.json")
                .exists()
        );
    }
    assert!(
        f.calls()
            .iter()
            .any(|c| c.contains(" -p 22 -l deploy -- ci-1.internal "))
    );
}

#[test]
fn keeps_the_files_when_a_host_entry_names_its_user() {
    let f = fleet();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure(&format!(
        "{}agents:\n{REMOTE}",
        TARGET.replace("[ci-1.internal", "[deploy@ci-1.internal")
    ));
    f.escadre().arg("plan").assert().code(0).stderr("").stdout(
        "\n  ~ reviewer  claude-code  update  on ci\n      + deploy@ci-1.internal:CLAUDE.md\n      + deploy@ci-1.internal:.claude/settings.json\n\n  1 to update\n",
    );
    f.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  Done. 1 updated.\n"));
    assert_eq!(
        f.read("ci-1.internal", "agents/reviewer/CLAUDE.md"),
        CLAUDE_MD
    );
    assert!(
        f.home("ci-1.internal")
            .join("agents/reviewer/.claude/settings.json")
            .exists()
    );
    let state: serde_json::Value =
        serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    let hosts: Vec<&str> = state["agents"]["reviewer"]["resources"]
        .as_object()
        .unwrap()
        .values()
        .map(|r| r["host"].as_str().unwrap())
        .collect();
    assert_eq!(
        hosts,
        [
            "ci-2.internal",
            "ci-2.internal",
            "deploy@ci-1.internal",
            "deploy@ci-1.internal"
        ]
    );
    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    f.escadre().arg("drift").assert().code(0);
}

#[test]
fn tells_you_how_to_forget_a_host_that_is_gone() {
    let f = fleet();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.take_down("ci-2.internal");
    f.configure(&format!(
        "{}agents:\n{REMOTE}",
        TARGET.replace(", ci-2.internal", "")
    ));
    let unreachable = "  ✕ reviewer on ci-2.internal: can't reach ci-2.internal: ssh: connect to host ci-2.internal port 22: Connection refused\n    → if ci-2.internal is gone for good, remove its resources from .escadre/state.json\n";
    f.escadre()
        .args(["apply", "--yes"])
        .assert()
        .code(1)
        .stderr(unreachable);
    f.escadre()
        .arg("drift")
        .assert()
        .code(1)
        .stdout("")
        .stderr(unreachable);
}

#[test]
fn refuses_a_second_agent_on_a_deployed_workspace() {
    let f = fleet();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure(&format!(
        "{TARGET}agents:\n{REMOTE}{}",
        REMOTE.replace("  reviewer:", "  triager:")
    ));
    let both = |label: &str| {
        format!(
            "  ✕ reviewer and triager both write {label}\n    → give each agent its own workspace\n"
        )
    };
    f.escadre().arg("plan").assert().code(1).stdout("").stderr(
        [
            "ci-1.internal:CLAUDE.md",
            "ci-1.internal:.claude/settings.json",
            "ci-2.internal:CLAUDE.md",
            "ci-2.internal:.claude/settings.json",
        ]
        .map(both)
        .concat(),
    );
}

#[test]
fn keeps_the_files_when_a_host_entry_adds_the_default_port() {
    let f = fleet();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure(&format!(
        "{}agents:\n{REMOTE}",
        TARGET.replace("[ci-1.internal", "[ci-1.internal:22")
    ));
    f.escadre().arg("plan").assert().code(0).stderr("").stdout(
        "\n  ~ reviewer  claude-code  update  on ci\n      + ci-1.internal:22:CLAUDE.md\n      + ci-1.internal:22:.claude/settings.json\n\n  1 to update\n",
    );
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    assert_eq!(
        f.read("ci-1.internal", "agents/reviewer/CLAUDE.md"),
        CLAUDE_MD
    );
    assert!(
        f.home("ci-1.internal")
            .join("agents/reviewer/.claude/settings.json")
            .exists()
    );
}

#[test]
fn checks_the_new_path_when_a_host_moves_to_another_port() {
    let f = Fleet::new(&format!(
        "targets:\n  ci:\n    hosts: [gateway.internal:2201]\nagents:\n{REMOTE}"
    ));
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure(&format!(
        "targets:\n  ci:\n    hosts: [gateway.internal:2202]\nagents:\n{REMOTE}"
    ));
    // The fake ssh ignores -p, so the files the 2201 deploy wrote sit on the 2202 path too.
    let unmanaged = |label: &str| {
        format!(
            "  ✕ reviewer: gateway.internal:2202:{label} already exists and isn't managed by Escadre\n    → remove it, or point reviewer at an empty workspace\n"
        )
    };
    f.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr(unmanaged("CLAUDE.md") + &unmanaged(".claude/settings.json"));
}

#[test]
fn reaches_a_removed_host_as_it_was_reached_when_deployed() {
    let target = "targets:\n  ci:\n    hosts: [ci-1.internal, ci-2.internal]\n    user: deploy\n    port: 2222\n";
    let f = Fleet::new(&format!("{target}agents:\n{REMOTE}"));
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    let state: serde_json::Value =
        serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    for resource in state["agents"]["reviewer"]["resources"]
        .as_object()
        .unwrap()
        .values()
    {
        let keys: Vec<&String> = resource.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["label", "host", "user", "port", "hash"]);
        assert_eq!(
            (&resource["user"], &resource["port"]),
            (&"deploy".into(), &2222.into())
        );
    }

    f.configure(&format!(
        "{}agents:\n{REMOTE}",
        target.replace(", ci-2.internal", "")
    ));
    let before = f.calls().len();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    assert!(
        f.calls()[before..]
            .iter()
            .any(|c| c.contains(" -p 2222 -l deploy -- ci-2.internal rm -f ")),
        "{:?}",
        &f.calls()[before..]
    );
    assert!(
        !f.home("ci-2.internal")
            .join("agents/reviewer/CLAUDE.md")
            .exists()
    );

    f.configure("agents: {}\n");
    let before = f.calls().len();
    f.escadre().args(["destroy", "--yes"]).assert().code(0);
    assert!(
        f.calls()[before..]
            .iter()
            .any(|c| c.contains(" -p 2222 -l deploy -- ci-1.internal rm -f ")),
        "{:?}",
        &f.calls()[before..]
    );
}

#[test]
fn keeps_the_files_when_the_agent_moves_to_another_key_for_its_machine() {
    let old = "  old:\n    hosts: [ci-1.internal]\n    port: 2222\n";
    let new = "  new:\n    hosts: [deploy@ci-1.internal]\n    port: 2222\n";
    let f = Fleet::new(&format!(
        "targets:\n{old}agents:\n{}",
        REMOTE.replace("on: ci", "on: old")
    ));
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure(&format!(
        "targets:\n{old}{new}agents:\n{}",
        REMOTE.replace("on: ci", "on: new")
    ));
    f.escadre().arg("plan").assert().code(0).stderr("").stdout(
        "\n  ~ reviewer  claude-code  update  on new\n      + deploy@ci-1.internal:CLAUDE.md\n      + deploy@ci-1.internal:.claude/settings.json\n\n  1 to update\n",
    );
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    assert_eq!(
        f.read("ci-1.internal", "agents/reviewer/CLAUDE.md"),
        CLAUDE_MD
    );
    assert!(
        f.home("ci-1.internal")
            .join("agents/reviewer/.claude/settings.json")
            .exists()
    );
}

#[test]
fn reaches_hosts_an_older_state_recorded_by_their_key_alone() {
    let target = "targets:\n  ci:\n    hosts: [ci-1.internal]\n    user: deploy\n    port: 2222\n";
    let f = Fleet::new(&format!("{target}agents:\n{REMOTE}"));
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    let path = f.project.path(".escadre/state.json");
    let mut state: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    for resource in state["agents"]["reviewer"]["resources"]
        .as_object_mut()
        .unwrap()
        .values_mut()
    {
        let resource = resource.as_object_mut().unwrap();
        resource.remove("user");
        resource.remove("port");
    }
    std::fs::write(&path, serde_json::to_string_pretty(&state).unwrap() + "\n").unwrap();
    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    f.configure("agents: {}\n");
    let before = f.calls().len();
    f.escadre().args(["destroy", "--yes"]).assert().code(0);
    assert!(
        f.calls()[before..]
            .iter()
            .any(|c| c.contains("ControlPersist=60 -- ci-1.internal rm -f ")),
        "{:?}",
        &f.calls()[before..]
    );
    assert!(
        !f.home("ci-1.internal")
            .join("agents/reviewer/CLAUDE.md")
            .exists()
    );
}

/// The re-review's repro D: a port change the files survive, then a move to another key for
/// the same machine, with the old target kept in the file.
#[test]
fn keeps_the_files_when_the_agent_moves_after_a_port_change_they_survived() {
    let old = |port: u16| format!("  old:\n    hosts: [ci-1.internal]\n    port: {port}\n");
    let new = "  new:\n    hosts: [deploy@ci-1.internal]\n    port: 2201\n";
    let on = |target: &str| REMOTE.replace("on: ci", &format!("on: {target}"));
    let f = Fleet::new(&format!("targets:\n{}agents:\n{}", old(2222), on("old")));
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure(&format!("targets:\n{}agents:\n{}", old(2201), on("old")));
    f.escadre()
        .arg("plan")
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    f.configure(&format!(
        "targets:\n{}{new}agents:\n{}",
        old(2201),
        on("new")
    ));
    f.escadre().arg("plan").assert().code(0).stderr("").stdout(
        "\n  ~ reviewer  claude-code  update  on new\n      + deploy@ci-1.internal:CLAUDE.md\n      + deploy@ci-1.internal:.claude/settings.json\n\n  1 to update\n",
    );
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    assert_eq!(
        f.read("ci-1.internal", "agents/reviewer/CLAUDE.md"),
        CLAUDE_MD
    );
    assert!(
        f.home("ci-1.internal")
            .join("agents/reviewer/.claude/settings.json")
            .exists()
    );
    f.escadre()
        .arg("drift")
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
}

/// The re-review's repro C: a port change, a role edit that rewrites only CLAUDE.md, then a new
/// entry for the same machine.
#[test]
fn keeps_the_files_when_the_entry_changes_after_a_port_change_and_a_role_edit() {
    let config = |port: u16, entry: &str| {
        format!("targets:\n  ci:\n    hosts: [{entry}]\n    port: {port}\nagents:\n{REMOTE}")
    };
    let f = Fleet::new(&config(2222, "ci-1.internal"));
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    f.configure(&config(2201, "ci-1.internal"));
    std::fs::write(
        f.project.path("reviewer.md"),
        "Review pull requests carefully.\n",
    )
    .unwrap();
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    // The settings file didn't change, but its record now remembers the port it's reached on.
    let state: serde_json::Value =
        serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    let ports: Vec<&serde_json::Value> = state["agents"]["reviewer"]["resources"]
        .as_object()
        .unwrap()
        .values()
        .map(|r| &r["port"])
        .collect();
    assert_eq!(ports, [&serde_json::json!(2201), &serde_json::json!(2201)]);

    f.configure(&config(2201, "deploy@ci-1.internal"));
    f.escadre().arg("plan").assert().code(0).stderr("").stdout(
        "\n  ~ reviewer  claude-code  update  on ci\n      + deploy@ci-1.internal:CLAUDE.md\n      + deploy@ci-1.internal:.claude/settings.json\n\n  1 to update\n",
    );
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    assert!(
        f.read("ci-1.internal", "agents/reviewer/CLAUDE.md")
            .ends_with("Review pull requests carefully.\n")
    );
    assert!(
        f.home("ci-1.internal")
            .join("agents/reviewer/.claude/settings.json")
            .exists()
    );
    f.escadre()
        .arg("drift")
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
}

/// An `openclaw` agent on `ops` listening to a Slack channel whose app token variable is
/// `app`, so the provider materializes both of its tokens.
fn openclaw_on_a_host(app: &str) -> String {
    format!(
        "targets:\n  ops:\n    hosts: [ops-1.internal]\nchannels:\n  support:\n    type: slack\n    token: ${{SLACK_BOT_TOKEN}}\n    app_token: ${{{app}}}\nagents:\n  support:\n    provider: openclaw\n    on: ops\n    workspace: ~/agents/support\n    role: ./reviewer.md\n    listens: [support]\n"
    )
}

#[test]
fn starts_ssh_without_the_variables_whose_values_it_handles() {
    let f = Fleet::new(&openclaw_on_a_host("SLACK_APP_TOKEN"));
    let config = f.home("ops-1.internal").join(".openclaw/openclaw.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        "{\n  \"agents\": {\n    \"ownership\": \"explicit\"\n  }\n}\n",
    )
    .unwrap();
    let values = [
        ("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c"),
        ("SLACK_APP_TOKEN", "xapp-canary-77ab01"),
        ("SUPPORT_APP_TOKEN", "xapp-canary-support-1"),
    ];
    let run = |args: &[&str], set: &[(&str, &str)]| {
        f.escadre()
            .envs(set.iter().copied())
            .env("UNRELATED_SETTING", "1")
            .args(args)
            .assert()
            .code(0);
    };
    run(&["apply", "--yes"], &values[..2]);
    assert!(
        std::fs::read_to_string(&config)
            .unwrap()
            .contains("xoxb-canary-4f1d9c")
    );
    // Renamed: state alone still records SLACK_APP_TOKEN, and plan resolves it to read the host.
    f.configure(&openclaw_on_a_host("SUPPORT_APP_TOKEN"));
    run(&["plan"], &values);
    let names = f.ssh_env();
    assert!(names.iter().any(|n| n == "UNRELATED_SETTING"), "{names:?}");
    for (name, _) in values {
        assert!(!names.iter().any(|n| n == name), "ssh got {name}");
    }
}

#[test]
fn starts_ssh_without_the_bots_tombstones_name() {
    let f = Fleet::new(&openclaw_on_a_host("SLACK_APP_TOKEN"));
    let config = f.home("ops-1.internal").join(".openclaw/openclaw.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        "{\n  \"agents\": {\n    \"ownership\": \"explicit\"\n  }\n}\n",
    )
    .unwrap();
    let tokens = [
        ("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c"),
        ("SLACK_APP_TOKEN", "xapp-canary-77ab01"),
    ];
    let run = |args: &[&str]| {
        f.escadre()
            .envs(tokens)
            .env("UNRELATED_SETTING", "1")
            .args(args)
            .assert()
            .code(0);
    };
    run(&["apply", "--yes"]);
    // The agent stops listening and the channel leaves escadre.yaml: only the tombstone of the
    // released bot names SLACK_BOT_TOKEN now.
    f.configure("targets:\n  ops:\n    hosts: [ops-1.internal]\nagents:\n  support:\n    provider: openclaw\n    on: ops\n    workspace: ~/agents/support\n    role: ./reviewer.md\n");
    run(&["apply", "--yes"]);
    let state: serde_json::Value =
        serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    assert_eq!(state["released"][0]["bot"], "SLACK_BOT_TOKEN");
    std::fs::remove_file(f.root.path().join("env.log")).unwrap();
    run(&["plan"]);
    let names = f.ssh_env();
    assert!(names.iter().any(|n| n == "UNRELATED_SETTING"), "{names:?}");
    assert!(
        !names.iter().any(|n| n == "SLACK_BOT_TOKEN"),
        "ssh got SLACK_BOT_TOKEN"
    );
}

#[test]
fn starts_ssh_without_the_token_of_a_channel_nobody_listens_to() {
    let f = Fleet::new(&openclaw_on_a_host("SLACK_APP_TOKEN").replace(
        "agents:\n",
        "  idle:\n    type: telegram\n    token: ${IDLE_BOT_TOKEN}\nagents:\n",
    ));
    let config = f.home("ops-1.internal").join(".openclaw/openclaw.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(
        &config,
        "{\n  \"agents\": {\n    \"ownership\": \"explicit\"\n  }\n}\n",
    )
    .unwrap();
    f.escadre()
        .env("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c")
        .env("SLACK_APP_TOKEN", "xapp-canary-77ab01")
        .env("IDLE_BOT_TOKEN", "123456:idle-canary")
        .env("UNRELATED_SETTING", "1")
        .arg("plan")
        .assert()
        .code(0);
    let names = f.ssh_env();
    assert!(names.iter().any(|n| n == "UNRELATED_SETTING"), "{names:?}");
    assert!(
        !names.iter().any(|n| n == "IDLE_BOT_TOKEN"),
        "ssh got IDLE_BOT_TOKEN"
    );
}

#[test]
fn starts_ssh_without_any_api_key() {
    // M6 spec §3.6: a target's key, the default ones and the ones state records, whatever
    // uses them. A key only `.env` holds never reaches a child's environment either.
    let f = Fleet::new(&format!(
        "{TARGET}  prod:\n    api_key: ${{PROD_CLOUD_API_KEY}}\n  staging:\n    api_key: ${{STAGING_CLOUD_API_KEY}}\nagents:\n{REMOTE}"
    ));
    std::fs::write(
        f.project.path(".env"),
        "STAGING_CLOUD_API_KEY=sk-canary-staging-4b5c\n",
    )
    .unwrap();
    // Set in the environment: the first three, and the fourth once state names it.
    let keys = [
        ("PROD_CLOUD_API_KEY", "sk-canary-prod-0a1b2c"),
        ("ANTHROPIC_API_KEY", "sk-ant-canary-3d4e5f"),
        ("ANTHROPIC_AUTH_TOKEN", "sk-ant-canary-6a7b8c"),
        ("OLD_CLOUD_API_KEY", "sk-canary-old-9d0e1f"),
        ("STAGING_CLOUD_API_KEY", "sk-canary-staging-4b5c"),
    ];
    let set = std::cell::Cell::new(3);
    let run = |args: &[&str]| {
        let out = f
            .escadre()
            .envs(keys[..set.get()].iter().copied())
            .env("UNRELATED_SETTING", "1")
            .args(args)
            .output()
            .unwrap();
        (out.status.code(), String::from_utf8(out.stderr).unwrap())
    };
    let checked = |what: &str| {
        let names = f.ssh_env();
        assert!(
            names.iter().any(|n| n == "UNRELATED_SETTING"),
            "{what}: {names:?}"
        );
        for (name, _) in keys {
            assert!(!names.iter().any(|n| n == name), "{what}: ssh got {name}");
        }
        common::sweep::assert_no_canary(&keys, "env.log", &f.env_log());
        std::fs::remove_file(f.root.path().join("env.log")).unwrap();
    };
    for args in [
        &["plan"][..],
        &["apply", "--yes"],
        &["drift"],
        &["destroy", "--yes"],
    ] {
        let (code, stderr) = run(args);
        assert_eq!(code, Some(0), "{args:?}: {stderr}");
        checked(&format!("{args:?}"));
    }
    assert_eq!(run(&["apply", "--yes"]).0, Some(0));
    // A hand-written record in an account (no built-in is an API provider yet): drift reads the
    // host's files over ssh before it meets that account.
    let mut state: serde_json::Value =
        serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    state["agents"]["old"] = serde_json::json!({
        "provider": "claude-code",
        "rights": { "allow": [], "ask": [], "deny": [] },
        "resources": { "api://OLD_CLOUD_API_KEY/claude-code://agents/old": {
            "label": "agents/old",
            "account": "OLD_CLOUD_API_KEY",
            "hash": "sha256-0"
        } }
    });
    std::fs::write(f.project.path(".escadre/state.json"), state.to_string()).unwrap();
    std::fs::remove_file(f.root.path().join("env.log")).unwrap();
    set.set(4);
    run(&["drift"]);
    checked("drift with an account in state");
}

#[test]
fn reaches_no_host_without_the_fake_ssh() {
    // `Project` alone puts no fake `ssh` on `PATH`: the one it has refuses to run.
    let p = common::project_with(
        "targets:\n  ops:\n    hosts: [ops-1.internal]\nagents:\n  reviewer:\n    provider: claude-code\n    on: ops\n    workspace: ~/ws\n    role: ./reviewer.md\n",
    );
    p.escadre()
        .arg("plan")
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer on ops-1.internal: can't reach ops-1.internal: ssh: tests reach hosts only through the fake ssh\n    → check that ssh ops-1.internal works without a password prompt\n");
}

#[cfg(unix)]
#[test]
fn reads_no_env_file_for_what_a_host_prints_of_a_tool_variable() {
    // Only a tool names GITHUB_TOKEN, and claude-code writes it as `${GITHUB_TOKEN}`: no value of
    // it is ever on a host, so what the host prints isn't masked with it and `.env` stays shut.
    let f = Fleet::new(&format!(
        "{}targets:\n  ci:\n    hosts: [down.internal]\nagents:\n{}    tools: [github]\n",
        common::TOOLS,
        REMOTE.replace("    rights:\n      allow: [files.read]\n", "")
    ));
    // Reading this `.env` would wait forever for a writer.
    let made = std::process::Command::new("/usr/bin/mkfifo")
        .arg(f.project.path(".env"))
        .status()
        .unwrap();
    assert!(made.success());
    f.escadre()
        .env_remove("GITHUB_TOKEN")
        .arg("plan")
        .timeout(std::time::Duration::from_secs(20))
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ reviewer on down.internal: can't reach down.internal: ssh: connect to host down.internal port 22: Connection refused\n    → check that ssh down.internal works without a password prompt\n");
}

#[test]
fn refuses_a_recorded_user_that_isnt_a_user_name_before_reaching_ssh() {
    for user in [
        "-oProxyCommand=touch /tmp/pwn",
        "$(touch${IFS}/tmp/pwn)%r'\"\n-oProxyCommand=x",
    ] {
        let target =
            "targets:\n  ci:\n    hosts: [ci-1.internal, ci-2.internal]\n    user: deploy\n";
        let f = Fleet::new(&format!("{target}agents:\n{REMOTE}"));
        f.escadre().args(["apply", "--yes"]).assert().code(0);
        let path = f.project.path(".escadre/state.json");
        let mut state: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for resource in state["agents"]["reviewer"]["resources"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            resource["user"] = user.into();
        }
        std::fs::write(&path, state.to_string()).unwrap();
        f.configure("agents: {}\n");
        for args in [
            &["plan"][..],
            &["apply", "--yes"],
            &["drift"],
            &["destroy", "--yes"],
        ] {
            let before = f.calls().len();
            f.escadre().args(args).assert().code(1).stdout("").stderr(
                "  ✕ .escadre/state.json: agents.reviewer.resources[0].user isn't a user name\n    → restore it from git or a backup\n",
            );
            assert_eq!(f.calls().len(), before, "{args:?}");
        }
        assert!(!f.args_log().contains("ProxyCommand"));
    }
}

#[test]
fn refuses_a_remote_workspace_that_is_the_hosts_home_written_out() {
    let target = "targets:\n  ci:\n    hosts: [ci-1.internal]\n";
    let f = Fleet::new(&format!("{target}agents:\n{REMOTE}"));
    let home = f.home("ci-1.internal");
    std::fs::create_dir_all(&home).unwrap();
    f.configure(&format!(
        "{target}agents:\n{}",
        REMOTE.replace("~/agents/reviewer", &home.to_string_lossy())
    ));
    for args in [&["plan"][..], &["apply", "--yes"]] {
        let out = f.escadre().args(args).output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
        assert_eq!(
            stderr,
            "  ✕ reviewer on ci-1.internal: its workspace is your home folder, so Escadre would write your own settings as the agent's  escadre.yaml:8:5\n    → use a folder under your home, such as ~/agents/reviewer\n",
            "{args:?}"
        );
    }
    assert!(!home.join("CLAUDE.md").exists());
    assert!(!home.join(".claude").exists());
}
