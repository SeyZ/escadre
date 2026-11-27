//! Values read from the state are printed safely (DECISIONS 153 (f), 154, 158): a hand-edited
//! `.escadre/state.json` or a shared state pushed by hand can't print a terminal escape, a bidi
//! override, a zero-width character or a token, in text or in `--json`, where a value that isn't
//! shown is `null`.

mod common;

use common::git::Shared;
use common::{Fleet, Project, Tools, empty_project, project_with};
use serde_json::{Value, json};

const HIDDEN: &str = "(it looks like it holds a secret, so it isn't shown)";

/// An agent name with a terminal escape and a bidi override, and how it's shown.
const ESCAPED: (&str, &str) = ("wri\u{1b}[2Jter\u{202e}", "wri[2Jter");

/// A GitHub token split by a zero-width space.
const TOKEN: &str = "ghp_\u{200b}a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6e7f8";

fn agent(name: &str) -> String {
    format!(
        "  {name}:\n    provider: claude-code\n    workspace: ./{name}\n    role: ./reviewer.md\n"
    )
}

fn run(cmd: &mut assert_cmd::Command) -> (Option<i32>, String, String) {
    let out = cmd.output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// No raw hostile character or token in `text`.
fn clean(text: &str) {
    for bad in ['\u{1b}', '\u{202e}', '\u{200b}', '\u{7}'] {
        assert!(!text.contains(bad), "{bad:?} in {text:?}");
    }
    assert!(!text.contains("ghp_"), "a token in {text:?}");
    assert!(!text.contains("a1b2c3d4e5f6"), "a token in {text:?}");
}

/// `reviewer` and `writer` applied, then `edit` run on the state file.
fn applied(edit: impl FnOnce(&mut Value)) -> Project {
    let p = project_with(&format!(
        "agents:\n{}{}",
        agent("reviewer"),
        agent("writer")
    ));
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    edit_state(&p, edit);
    p
}

/// `edit` run on `p`'s state file.
fn edit_state(p: &Project, edit: impl FnOnce(&mut Value)) {
    let mut state: Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    edit(&mut state);
    std::fs::write(
        p.path(".escadre/state.json"),
        serde_json::to_string_pretty(&state).unwrap() + "\n",
    )
    .unwrap();
}

/// `state` with `writer`'s record renamed `to`, its owner `owner` and every label `label`.
fn hostile_writer(state: &mut Value, to: &str, owner: &str, label: &str) {
    let agents = state["agents"].as_object_mut().unwrap();
    let mut writer = agents.remove("writer").unwrap();
    writer["owner"] = json!(owner);
    for resource in writer["resources"].as_object_mut().unwrap().values_mut() {
        resource["label"] = json!(label);
    }
    agents.insert(to.into(), writer);
}

#[test]
fn shows_a_hand_edited_destroy_and_its_drift_safely() {
    let label = "CLAU\u{1b}]0;pwned\u{7}DE.md";
    let p = applied(|state| hostile_writer(state, ESCAPED.0, "@al\u{1b}[31mice", label));
    std::fs::write(p.path("writer/CLAUDE.md"), "mine\n").unwrap();
    // U19: drift, text and `--json`.
    let (code, stdout, stderr) = run(p.escadre().arg("drift"));
    assert_eq!(code, Some(2), "{stderr}");
    clean(&stdout);
    assert!(
        stdout.contains("  ~ wri[2Jter  CLAU]0;pwnedDE.md  changed outside Escadre\n"),
        "{stdout}"
    );
    let (_, stdout, _) = run(p.escadre().args(["drift", "--json"]));
    clean(&stdout);
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["drift"],
        json!([{ "agent": "wri[2Jter", "label": "CLAU]0;pwnedDE.md", "kind": "changed" }])
    );
    // U18: the orphan's resources in `status --json`.
    let (_, stdout, _) = run(p.escadre().args(["status", "--json"]));
    clean(&stdout);
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["status"][2],
        json!({ "agent": "wri[2Jter", "provider": "claude-code", "state": "orphaned", "resources": [{ "label": "CLAU]0;pwnedDE.md", "kind": "changed" }] })
    );
    // U2, U3: the destroy line and its `changes[]`.
    std::fs::write(
        p.path("escadre.yaml"),
        format!("agents:\n{}", agent("reviewer")),
    )
    .unwrap();
    let (code, stdout, stderr) = run(p.escadre().arg("plan"));
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert_eq!(
        stdout,
        "\n  - wri[2Jter  claude-code  destroy  owned by @al[31mice\n\n  1 to destroy\n"
    );
    let (_, stdout, _) = run(p.escadre().args(["plan", "--json"]));
    clean(&stdout);
    let document: Value = serde_json::from_str(&stdout).unwrap();
    let change = &document["changes"][0];
    assert_eq!(change["agent"], "wri[2Jter");
    assert_eq!(change["owner"], "@al[31mice");
    for resource in change["resources"].as_array().unwrap() {
        assert_eq!(resource["label"], "CLAU]0;pwnedDE.md");
    }
    // U16: `applied[]`, and the `✓` line.
    let (code, stdout, _) = run(p.escadre().args(["apply", "--yes", "--json"]));
    assert_eq!(code, Some(0));
    clean(&stdout);
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["applied"],
        json!([{ "agent": "wri[2Jter", "provider": "claude-code", "action": "destroy" }])
    );
}

#[test]
fn hides_a_token_a_hand_put_in_the_state_and_names_no_provider_it_doesnt_know() {
    let p = applied(|state| {
        hostile_writer(state, TOKEN, "@alice", "CLAUDE.md");
        state["agents"][TOKEN]["provider"] = json!("../bin/evil\u{1b}[2J");
    });
    std::fs::write(
        p.path("escadre.yaml"),
        format!("agents:\n{}", agent("reviewer")),
    )
    .unwrap();
    let unavailable = format!(
        "  ✕ another provider isn't available for an agent {HIDDEN}\n    → install its provider, or remove an agent {HIDDEN} from .escadre/state.json\n"
    );
    // U12: plan, drift and status.
    for args in [&["plan"][..], &["drift"], &["apply", "--yes"]] {
        let (code, stdout, stderr) = run(p.escadre().args(args));
        assert_eq!(code, Some(1), "{args:?}: {stdout}");
        clean(&stdout);
        assert_eq!(stderr, unavailable, "{args:?}");
    }
    for args in [
        &["plan", "--json"][..],
        &["drift", "--json"],
        &["status", "--json"],
    ] {
        let (_, stdout, _) = run(p.escadre().args(args));
        clean(&stdout);
        let document: Value = serde_json::from_str(&stdout).unwrap();
        let found = document["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|d| d["code"] == "provider/unavailable")
            .unwrap()
            .clone();
        assert_eq!(found.get("agent"), None, "{args:?}");
        if args[0] == "status" {
            // U17: the orphan's line names nothing it can't show.
            let line = &document["status"][1];
            assert_eq!(
                (&line["agent"], &line["provider"]),
                (&Value::Null, &Value::Null),
                "{stdout}"
            );
        }
    }
    let (_, stdout, _) = run(p.escadre().arg("status"));
    assert!(
        stdout.contains(&format!(
            "  an agent {HIDDEN}  another provider  orphaned\n"
        )),
        "{stdout}"
    );
}

#[test]
fn says_another_command_for_a_local_lock_it_doesnt_know() {
    // U21.
    let p = applied(|_| {});
    let me = std::process::id();
    std::fs::write(
        p.path(".escadre/state.lock"),
        format!("{{\"pid\": {me}, \"command\": \"apply\\u001b[2J {TOKEN}\"}}\n"),
    )
    .unwrap();
    let (code, stdout, stderr) = run(p.escadre().args(["apply", "--yes"]));
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert_eq!(
        stderr,
        format!(
            "  ✕ another command (pid {me}) is using .escadre/state.json\n    → wait for it to finish, or delete .escadre/state.lock if no escadre is running\n"
        )
    );
}

#[test]
fn shows_a_shared_state_pushed_by_hand_safely() {
    let config = format!(
        "state:\n  backend: git\nagents:\n{}{}",
        agent("reviewer"),
        agent("writer")
    );
    let s = Shared::new(&config);
    s.escadre()
        .args(["apply", "--yes", "--init-state"])
        .assert()
        .code(0);
    let mut state: Value = serde_json::from_str(&s.state_json().unwrap()).unwrap();
    hostile_writer(
        &mut state,
        ESCAPED.0,
        "@al\u{1b}[31mice",
        "CLAU\u{202e}DE.md",
    );
    state["imported"] = json!({ TOKEN: { "provider": "codex\u{1b}[2J", "rights": { "allow": [], "ask": [], "deny": [] }, "resources": {} } });
    s.put_state(&(serde_json::to_string_pretty(&state).unwrap() + "\n"));
    s.configure(&format!(
        "state:\n  backend: git\nagents:\n{}",
        agent("reviewer")
    ));
    let (code, stdout, stderr) = run(s.escadre().arg("plan"));
    assert_eq!(code, Some(0), "{stderr}");
    clean(&stdout);
    clean(&stderr);
    assert_eq!(
        stdout,
        "\n  - wri[2Jter  claude-code  destroy  owned by @al[31mice\n\n  1 to destroy\n"
    );
    assert!(
        stderr.starts_with(&format!(
            "  ! an agent {HIDDEN} was imported, and waits for a commit that adds it to escadre.yaml"
        )),
        "{stderr}"
    );
    let (_, stdout, _) = run(s.escadre().args(["plan", "--json"]));
    clean(&stdout);
    let (_, stdout, _) = run(s.escadre().args(["status", "--json"]));
    clean(&stdout);
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["status"][2],
        json!({ "agent": null, "provider": null, "state": "imported" })
    );
}

#[test]
fn names_a_host_or_an_account_the_config_lost_safely() {
    // U15: a record whose host or account no config names. Its account's key is set, so drift
    // reaches the account.
    let account = "OLD\u{1b}[2J_KEY";
    for (field, value, said) in [
        ("host", "ci\u{1b}[2J", "ci[2J isn't a known host"),
        (
            "account",
            account,
            "OLD[2J_KEY isn't a known claude-code account",
        ),
    ] {
        let p = with_resources(field, value);
        let (code, stdout, stderr) = run(p.escadre().env(account, "a-long-key-value").arg("drift"));
        assert_eq!(code, Some(1), "{field}: {stdout}");
        clean(&stderr);
        assert!(stderr.contains(said), "{field}: {stderr}");
        let (_, stdout, _) = run(p
            .escadre()
            .env(account, "a-long-key-value")
            .args(["drift", "--json"]));
        clean(&stdout);
    }
    // A key that breaks a rule names the variable only when it's a variable name.
    let p = with_resources("account", account);
    let (_, _, stderr) = run(p.escadre().env(account, "short").arg("drift"));
    assert_eq!(
        stderr,
        "  ✕ writer: an unnamed variable is shorter than 8 characters\n    → use the token your service issued\n"
    );
    // U19: a recorded account whose key isn't set, named in the `?` line.
    let p = with_resources("account", TOKEN);
    let (code, stdout, _) = run(p.escadre().arg("drift"));
    assert_eq!(code, Some(0));
    assert!(
        stdout.contains(&format!(
            "  ? writer  CLAUDE.md              not checked, a variable {HIDDEN} isn't set\n"
        )),
        "{stdout}"
    );
    let (_, stdout, _) = run(p.escadre().args(["drift", "--json"]));
    clean(&stdout);
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["drift"][0]["account"], Value::Null);
    assert_eq!(document["drift"][0]["unset"], json!([null]));
}

/// `applied` with `field` set to `value` on each of `writer`'s resources.
fn with_resources(field: &str, value: &str) -> Project {
    applied(|state| {
        for resource in state["agents"]["writer"]["resources"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            resource[field] = json!(value);
        }
    })
}

#[test]
fn names_the_holder_of_a_file_an_import_would_take_safely() {
    // U20.
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    let home = p.home.path();
    let dir = home.join("agents/reviewer");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        home.join(".claude.json"),
        json!({ "projects": { dir.to_string_lossy(): {} } }).to_string(),
    )
    .unwrap();
    std::fs::write(dir.join("CLAUDE.md"), "Review pull requests.\n").unwrap();
    std::fs::create_dir_all(dir.join(".claude")).unwrap();
    std::fs::write(
        dir.join(".claude/settings.json"),
        "{\"permissions\": {\"defaultMode\": \"default\"}}\n",
    )
    .unwrap();
    for (holder, shown) in [ESCAPED, (TOKEN, &format!("an agent {HIDDEN}"))] {
        let state = json!({
            "version": 1,
            "agents": {
                holder: {
                    "provider": "claude-code",
                    "rights": { "allow": [], "ask": [], "deny": [] },
                    "resources": {
                        format!("file:{}", dir.join("CLAUDE.md").display()): { "label": "CLAUDE.md", "hash": "0000" }
                    }
                }
            }
        });
        std::fs::create_dir_all(p.path(".escadre")).unwrap();
        std::fs::write(p.path(".escadre/state.json"), state.to_string()).unwrap();
        let (code, stdout, stderr) = run(p.escadre_with(&tools).arg("import"));
        assert_eq!((code, stderr.as_str()), (Some(0), ""));
        assert!(
            stdout.contains(&format!(
                "      CLAUDE.md is recorded for {shown} in .escadre/state.json\n"
            )),
            "{stdout}"
        );
        let (_, stdout, _) = run(p.escadre_with(&tools).args(["import", "--json"]));
        clean(&stdout);
    }
}

/// Rule 6, DECISIONS 154 (a): with shared state, a provider only the state names resolves to a
/// built-in or a plugin `escadre.yaml` declares, so a pushed state can't start a program from
/// `PATH`.
#[test]
fn never_starts_a_plugin_only_the_shared_state_names() {
    let s = Shared::new(&format!(
        "state:\n  backend: git\nagents:\n{}",
        agent("reviewer")
    ));
    s.escadre()
        .args(["apply", "--yes", "--init-state"])
        .assert()
        .code(0);
    let started = s.home().join("started");
    s.fleet.install(
        "escadre-provider-evil",
        &format!("#!/bin/sh\ntouch '{}'\nexit 1\n", started.display()),
    );
    let mut state: Value = serde_json::from_str(&s.state_json().unwrap()).unwrap();
    state["agents"]["old"] = json!({ "provider": "evil", "rights": { "allow": [], "ask": [], "deny": [] }, "resources": {} });
    s.put_state(&(serde_json::to_string_pretty(&state).unwrap() + "\n"));
    for args in [&["plan"][..], &["drift"], &["status"], &["apply", "--yes"]] {
        let (_, stdout, stderr) = run(s.escadre().args(args));
        assert!(
            stderr.contains("  ✕ old: provider \"evil\" isn't available for old"),
            "{args:?}: {stdout}{stderr}"
        );
        assert!(!started.exists(), "{args:?} started the plugin");
    }
}

#[test]
fn names_a_resource_the_provider_doesnt_manage_safely() {
    // U13: `provider/failed` for a destroyed record's id, with its agent in front.
    let p = applied(|state| {
        hostile_writer(state, ESCAPED.0, "@alice", "CLAUDE.md");
        state["agents"][ESCAPED.0]["resources"][format!("nope\u{1b}[2J:{TOKEN}")] =
            json!({ "label": "x", "hash": "0000" });
    });
    std::fs::write(
        p.path("escadre.yaml"),
        format!("agents:\n{}", agent("reviewer")),
    )
    .unwrap();
    let (code, stdout, stderr) = run(p.escadre().arg("plan"));
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert_eq!(
        stderr,
        format!("  ✕ wri[2Jter: claude-code doesn't manage a resource id {HIDDEN}\n")
    );
    let (_, stdout, _) = run(p.escadre().args(["plan", "--json"]));
    clean(&stdout);
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["diagnostics"][0]["agent"], "wri[2Jter");
    // A name it can't show is said in the message instead.
    let p = applied(|state| {
        hostile_writer(state, TOKEN, "@alice", "CLAUDE.md");
        state["agents"][TOKEN]["resources"]["nope:x"] = json!({ "label": "x", "hash": "0000" });
    });
    std::fs::write(
        p.path("escadre.yaml"),
        format!("agents:\n{}", agent("reviewer")),
    )
    .unwrap();
    let (_, stdout, _) = run(p.escadre().args(["plan", "--json"]));
    clean(&stdout);
    let document: Value = serde_json::from_str(&stdout).unwrap();
    let d = &document["diagnostics"][0];
    assert_eq!(d.get("agent"), None);
    assert_eq!(
        d["message"],
        format!("an agent {HIDDEN}: claude-code doesn't manage nope:x")
    );
}

#[test]
fn names_a_pushed_file_without_its_hidden_characters() {
    // DECISIONS 156 (e): the file `state push` reads, named as typed but cleaned.
    let p = applied(|_| {});
    let (code, _, stderr) = run(p
        .escadre()
        .args(["state", "push", "gone\u{1b}[2J.json", "--yes"]));
    assert_eq!(code, Some(1));
    assert!(
        stderr.starts_with("  ✕ can't read gone[2J.json: "),
        "{stderr:?}"
    );
    assert!(
        stderr.ends_with("    → fix gone[2J.json, then rerun escadre state push\n"),
        "{stderr:?}"
    );
}

/// A case of `checks_a_recorded_id…`: given the project, the id to record and the message about it.
type IdCase = Box<dyn Fn(&Project) -> (String, String)>;

/// DECISIONS 160 (a): `drift` and `status` check a recorded id as `plan` does before they ask the
/// provider to read it, and a provider's error about a recorded resource is shown cleaned.
#[test]
fn checks_a_recorded_id_before_reading_it_and_shows_the_providers_error_safely() {
    let foreign = |id: String, shown: String| -> IdCase {
        Box::new(move |_| (id.clone(), format!("claude-code doesn't manage {shown}")))
    };
    // An id the provider manages, whose file is a directory: the error repeats its path.
    let unreadable = |dir: &'static str, shown: Option<&'static str>| -> IdCase {
        Box::new(move |p| {
            let path = p.path(dir).join("CLAUDE.md");
            std::fs::create_dir_all(&path).unwrap();
            let message = match shown {
                Some(shown) => format!(
                    "can't read {}/{shown}/CLAUDE.md: Is a directory (os error 21)",
                    p.dir.path().display()
                ),
                None => format!("can't read a resource id {HIDDEN}"),
            };
            (format!("file:{}", path.display()), message)
        })
    };
    for case in [
        foreign(
            "file:/nowhere/x\u{1b}[2J\u{202e}y".into(),
            "file:/nowhere/x[2Jy".into(),
        ),
        foreign(
            format!("file:/nowhere/{TOKEN}"),
            format!("a resource id {HIDDEN}"),
        ),
        unreadable("x\u{1b}[2J\u{202e}y", Some("x[2Jy")),
        unreadable(TOKEN, None),
    ] {
        let p = applied(|_| {});
        let (id, message) = case(&p);
        edit_state(&p, |state| {
            // Its real folder, so the removal it plans gets as far as reading it (DECISIONS 184).
            let parent = std::path::Path::new(id.trim_start_matches("file:"))
                .parent()
                .unwrap();
            let folder = std::fs::canonicalize(parent).unwrap_or_else(|_| parent.into());
            state["agents"]["writer"]["resources"][&id] =
                json!({ "label": "x", "folder": folder, "hash": "0000" });
        });
        for command in ["drift", "status"] {
            let (_, stdout, stderr) = run(p.escadre().arg(command));
            clean(&stdout);
            clean(&stderr);
            assert!(
                stderr.contains(&format!("  ✕ writer: {message}\n")),
                "{command} {id:?}: {stderr}"
            );
            let (_, stdout, _) = run(p.escadre().args([command, "--json"]));
            clean(&stdout);
            let document: Value = serde_json::from_str(&stdout).unwrap();
            let d = &document["diagnostics"][0];
            assert_eq!(
                (&d["code"], &d["agent"], &d["message"]),
                (&json!("provider/failed"), &json!("writer"), &json!(message)),
                "{command} {id:?}"
            );
        }
    }
}

/// DECISIONS 160 (b): `ssh/unreachable` for a host only the state names shows it as `shown` does,
/// in its message, its fix and its `host`.
#[test]
fn names_a_host_only_the_state_knows_safely_when_it_cant_be_reached() {
    const KEY: &str = "sk-ant-api03-a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6";
    let host = format!("a host {HIDDEN}");
    let f = Fleet::new(&format!("agents:\n{}", agent("writer")));
    f.escadre().args(["apply", "--yes"]).assert().code(0);
    edit_state(&f.project, |state| {
        for resource in state["agents"]["writer"]["resources"]
            .as_object_mut()
            .unwrap()
            .values_mut()
        {
            resource["host"] = json!(KEY);
        }
    });
    f.take_down(KEY);
    let (_, stdout, stderr) = run(f.escadre().arg("drift"));
    clean(&stdout);
    clean(&stderr);
    assert!(
        stderr.contains(&format!(
            ": can't reach {host}: ssh: connect to host {host} port 22: Connection refused\n    → if {host} is gone for good, remove its resources from .escadre/state.json\n"
        )),
        "{stderr}"
    );
    let (_, stdout, _) = run(f.escadre().args(["drift", "--json"]));
    clean(&stdout);
    let document: Value = serde_json::from_str(&stdout).unwrap();
    let d = &document["diagnostics"][0];
    assert_eq!(
        (&d["code"], &d["host"]),
        (&json!("ssh/unreachable"), &json!(host))
    );
    for args in [
        &["status"][..],
        &["apply", "--yes"],
        &["destroy", "--yes", "--json"],
    ] {
        let (_, stdout, stderr) = run(f.escadre().args(args));
        clean(&stdout);
        clean(&stderr);
    }
}

/// DECISIONS 160 (c): a recorded agent whose name looks like a token never reaches its provider's
/// `gateway_name` or `gateway_hint`, so neither a fix nor `applied[].hint` repeats it.
#[test]
fn never_asks_hermes_about_an_agent_name_that_looks_like_a_token() {
    const NAME: &str = "sk-ant-api03-a1b2c3d4e5f6a7b8c9d0e1f2a3b4c5d6";
    for args in [
        &["plan"][..],
        &["plan", "--json"],
        &["apply", "--yes"],
        &["apply", "--yes", "--json"],
        &["destroy", "--yes"],
        &["destroy", "--yes", "--json"],
    ] {
        let p = project_with("agents: {}\n");
        std::fs::create_dir_all(p.path(".escadre")).unwrap();
        let state = json!({
            "version": 1,
            "agents": {
                NAME: {
                    "provider": "hermes",
                    "rights": { "allow": [], "ask": [], "deny": [] },
                    "listens": ["help"],
                    "resources": {}
                }
            }
        });
        std::fs::write(p.path(".escadre/state.json"), state.to_string()).unwrap();
        let (_, stdout, stderr) = run(p.escadre().args(args));
        clean(&stdout);
        clean(&stderr);
        assert!(!stdout.contains("hermes -p"), "{args:?}: {stdout}");
        assert!(!stderr.contains("hermes -p"), "{args:?}: {stderr}");
        if args.contains(&"--json") && args[0] != "plan" {
            let document: Value = serde_json::from_str(&stdout).unwrap();
            assert_eq!(document["applied"][0].get("hint"), None, "{args:?}");
        }
    }
}
