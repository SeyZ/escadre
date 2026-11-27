//! `escadre init` (M7 spec §6, §11, §13): exact files and output for every combination of tools,
//! never overwriting a file, and running nothing but `--version`.

mod common;

use std::path::Path;

use common::{Project, Tools, empty_project, fake_tool_at};
use serde_json::{Value, json};

const TOOLS: [&str; 4] = ["claude", "codex", "openclaw", "hermes"];
const PROVIDERS: [&str; 4] = ["claude-code", "codex", "openclaw", "hermes"];
const VERSIONS: [&str; 4] = ["2.1.322", "0.167.0", "2026.11.2", "0.23.1"];

/// Each provider's starter entry, `NAME` standing for the agent name.
const ENTRIES: [&str; 4] = [
    "  NAME:\n    provider: claude-code\n    workspace: ./agents/NAME\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read]\n      ask: [files.write, shell, web.fetch]\n",
    "  NAME:\n    provider: codex\n    workspace: ./agents/NAME\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read, shell]\n      ask: [files.write]\n",
    "  NAME:\n    provider: openclaw\n    workspace: ./agents/NAME\n    role: ./roles/assistant.md\n",
    "  NAME:\n    provider: hermes\n    role: ./roles/assistant.md\n",
];

const ROLE: &str = "You are a careful assistant.\n\nBefore you change anything, say what you're about to do and why. Keep changes small, and ask when a request is unclear.\n";
const WROTE: &str =
    "\n  Wrote escadre.yaml and roles/assistant.md. Run escadre plan to see what they set up.\n";
const NONE: &str = "  ! no agent tool ready on this machine, so escadre.yaml uses claude-code\n    → install Claude Code, or change provider in escadre.yaml\n";

/// The tools of `mask` installed and ready: on `PATH`, with OpenClaw's config set to explicit
/// ownership and Hermes's home set up.
fn machine(mask: usize) -> (Project, Tools) {
    let p = empty_project();
    let tools = Tools::new(&[]);
    for (i, tool) in TOOLS.iter().enumerate() {
        if mask & (1 << i) != 0 {
            tools.add(tool);
        }
    }
    if mask & 4 != 0 {
        let oc = p.home.path().join(".openclaw");
        std::fs::create_dir_all(&oc).unwrap();
        std::fs::write(
            oc.join("openclaw.json"),
            "{\"agents\": {\"ownership\": \"explicit\"}}\n",
        )
        .unwrap();
    }
    if mask & 8 != 0 {
        let hermes = p.home.path().join(".hermes");
        std::fs::create_dir_all(&hermes).unwrap();
        std::fs::write(hermes.join("config.yaml"), "model:\n  default: x\n").unwrap();
    }
    (p, tools)
}

#[test]
fn writes_the_starter_for_every_combination_of_tools() {
    for mask in 0..16 {
        let (p, tools) = machine(mask);
        let mut picked: Vec<usize> = (0..4).filter(|i| mask & (1 << i) != 0).collect();
        let none = picked.is_empty();
        if none {
            picked.push(0);
        }
        let name = |i: usize| match picked.len() {
            1 => "assistant".to_string(),
            _ => format!("{}-assistant", PROVIDERS[i]),
        };
        let mut config = String::from("version: 1\n\nagents:\n");
        for &i in &picked {
            config.push_str(&ENTRIES[i].replace("NAME", &name(i)));
        }
        let aw = picked.iter().map(|&i| name(i).len()).max().unwrap();
        let pw = picked.iter().map(|&i| PROVIDERS[i].len()).max().unwrap();
        let mut stdout = String::from("\n");
        for &i in &picked {
            let version = if none { "" } else { VERSIONS[i] };
            let line = format!("  ✓ {:<aw$}  {:<pw$}  {version}", name(i), PROVIDERS[i]);
            stdout.push_str(line.trim_end());
            stdout.push('\n');
        }
        stdout.push_str(WROTE);
        p.escadre_with(&tools)
            .arg("init")
            .assert()
            .code(0)
            .stdout(stdout)
            .stderr(if none { NONE } else { "" });
        assert_eq!(p.read("escadre.yaml"), config, "mask {mask}");
        assert_eq!(p.read("roles/assistant.md"), ROLE);
        let agents = if picked.len() == 1 {
            "1 agent"
        } else {
            &format!("{} agents", picked.len())
        };
        p.escadre_with(&tools)
            .arg("validate")
            .assert()
            .code(0)
            .stdout(format!("\n  ✓ escadre.yaml is valid ({agents})\n"))
            .stderr("");
        p.escadre_with(&tools).arg("plan").assert().code(0);
        assert_eq!(
            tools.runs().len(),
            picked.len() - usize::from(none),
            "mask {mask}"
        );
        tools.assert_only_version();
    }
}

/// DECISIONS 91 (i): CLI tests give probes a long deadline, so a fake tool's `--version` answers
/// on a loaded machine; a test that wants a short one sets its own, and the probe keeps it.
#[test]
fn keeps_the_probe_deadline_a_test_sets() {
    assert!(
        empty_project().escadre().get_envs().any(|(name, value)| {
            name == "ESCADRE_TEST_PROBE_TIMEOUT" && value.is_some_and(|v| v == "60")
        }),
        "CLI tests probe with a 60 second deadline"
    );
    let (p, tools) = machine(1);
    tools.mode("claude", "sleep");
    let started = std::time::Instant::now();
    let out = p
        .escadre_with(&tools)
        .env("ESCADRE_TEST_PROBE_TIMEOUT", "1")
        .arg("init")
        .output()
        .unwrap();
    let took = started.elapsed();
    assert!(took < std::time::Duration::from_secs(4), "{took:?}");
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("it didn't answer"), "{stderr}");
    tools.assert_only_version();
}

#[test]
fn leaves_out_a_tool_whose_starter_wouldnt_plan() {
    let (p, tools) = machine(1 | 4);
    std::fs::write(p.home.path().join(".openclaw/openclaw.json"), "{}\n").unwrap();
    p.escadre_with(&tools)
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!("\n  ✓ assistant  claude-code  2.1.322\n{WROTE}"))
        .stderr("  ! left openclaw out: OpenClaw needs agents.ownership set to \"explicit\" before Escadre adds agents to ~/.openclaw/openclaw.json\n    → add \"ownership\": \"explicit\" under agents, or mark your main agent \"default\": true\n");
    assert!(
        p.read("escadre.yaml")
            .contains("    provider: claude-code\n")
    );
    let names: Vec<String> = tools.runs().into_iter().map(|r| r.name).collect();
    assert_eq!(names.len(), 2, "claude and openclaw both ran: {names:?}");
    assert!(names.contains(&"claude".into()) && names.contains(&"openclaw".into()));
    tools.assert_only_version();
    let (p, tools) = machine(4);
    std::fs::remove_file(p.home.path().join(".openclaw/openclaw.json")).unwrap();
    p.escadre_with(&tools)
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!("\n  ✓ assistant  claude-code\n{WROTE}"))
        .stderr(format!(
            "  ! left openclaw out: can't find ~/.openclaw/openclaw.json\n    → set up OpenClaw on this machine first, then rerun\n{NONE}"
        ));
    assert_eq!(tools.runs().len(), 1, "openclaw ran once");
    tools.assert_only_version();
}

#[test]
fn doesnt_count_a_hermes_that_never_ran() {
    let p = empty_project();
    let tools = Tools::new(&["hermes"]);
    p.escadre_with(&tools)
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!("\n  ✓ assistant  claude-code\n{WROTE}"))
        .stderr(format!(
            "  ! left hermes out: can't find ~/.hermes/config.yaml, so Hermes Agent hasn't run here\n    → run hermes once, then rerun, or ignore this if that hermes is another tool\n{NONE}"
        ));
    assert!(tools.runs().is_empty(), "that hermes never ran");
}

#[test]
fn says_when_a_tool_gives_no_version() {
    let (p, tools) = machine(1 | 2);
    tools.mode("claude", "fail");
    tools.mode("codex", "stdin");
    p.escadre_with(&tools)
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!(
            "\n  ✓ claude-code-assistant  claude-code\n  ✓ codex-assistant        codex\n{WROTE}"
        ))
        .stderr("  ! claude --version gave no version (it exited 1)\n    → if a version manager installed it, its shim may need your home directory; Escadre runs it without one\n  ! codex --version gave no version (it printed none)\n    → if a version manager installed it, its shim may need your home directory; Escadre runs it without one\n");
    tools.assert_only_version();
    assert!(tools.runs().iter().all(|r| {
        !std::process::Command::new("ps")
            .args(["-p", &r.pid, "-o", "pid="])
            .output()
            .unwrap()
            .status
            .success()
    }));
}

#[test]
fn never_runs_a_tool_from_the_current_directory() {
    for before in [":", ".:"] {
        let (p, tools) = machine(1);
        let planted = p.path("claude");
        std::fs::write(&planted, "#!/bin/sh\ntouch \"$0.ran\"\necho 9.9.9\n").unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.escadre()
            .env("PATH", tools.search_path(before))
            .arg("init")
            .assert()
            .code(0)
            .stdout(format!("\n  ✓ assistant  claude-code  2.1.322\n{WROTE}"));
        assert!(!p.path("claude.ran").exists(), "PATH {before}...");
        assert_eq!(tools.runs().len(), 1);
    }
}

#[test]
fn refuses_when_any_target_file_exists() {
    let config = "  ✕ escadre.yaml already exists\n    → edit it, or run escadre init in an empty directory\n";
    let role = "  ✕ roles/assistant.md already exists\n    → move it, or run escadre init in an empty directory\n";
    for (files, stderr) in [
        (&["escadre.yaml"][..], config.to_string()),
        (&["roles/assistant.md"][..], role.to_string()),
        (
            &["escadre.yaml", "roles/assistant.md"][..],
            format!("{config}{role}"),
        ),
    ] {
        let (p, tools) = machine(1);
        for file in files {
            std::fs::create_dir_all(p.path(file).parent().unwrap()).unwrap();
            std::fs::write(p.path(file), "mine\n").unwrap();
        }
        p.escadre_with(&tools)
            .arg("init")
            .assert()
            .code(1)
            .stdout("")
            .stderr(stderr);
        for file in files {
            assert_eq!(p.read(file), "mine\n");
        }
        assert_eq!(
            std::fs::read_dir(p.dir.path()).unwrap().count(),
            if files.len() == 1 && files[0] == "escadre.yaml" {
                1
            } else {
                files.len()
            },
            "nothing else written"
        );
        assert!(tools.runs().is_empty(), "nothing detected");
    }
}

#[test]
fn deletes_the_first_file_when_the_second_cant_be_created() {
    let (p, tools) = machine(1);
    // `roles` is a file, so `roles/assistant.md` can't be created.
    std::fs::write(p.path("roles"), "mine\n").unwrap();
    let out = p.escadre_with(&tools).arg("init").output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("  ✕ can't write roles/assistant.md: "),
        "{stderr}"
    );
    assert!(!p.path("escadre.yaml").exists());
    assert_eq!(p.read("roles"), "mine\n");
    let out = p
        .escadre_with(&tools)
        .args(["init", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(document["ok"], json!(false));
    assert_eq!(document["diagnostics"][0]["code"], json!("init/failed"));
    let message = document["diagnostics"][0]["message"].as_str().unwrap();
    assert!(
        message.starts_with("can't write roles/assistant.md: "),
        "{message}"
    );
    assert_eq!(document.get("written"), None);
    assert!(!p.path("escadre.yaml").exists());
    assert_eq!(std::fs::read_dir(p.dir.path()).unwrap().count(), 1);
}

#[test]
#[should_panic(expected = "run cargo build -p escadre-fake-tool first")]
fn asks_for_the_fake_tool_when_it_isnt_built() {
    fake_tool_at(&empty_project().path("escadre-fake-tool"));
}

#[test]
fn warns_about_a_project_in_a_parent_directory() {
    let (p, tools) = machine(1);
    std::fs::write(p.path("escadre.yaml"), "version: 1\n").unwrap();
    let sub = p.path("team/bots");
    std::fs::create_dir_all(&sub).unwrap();
    p.escadre_in(&sub)
        .env("PATH", tools.search_path(""))
        .arg("init")
        .assert()
        .code(0)
        .stderr("  ! ../../escadre.yaml also exists, and commands run here will use the new file\n    → run escadre init there instead, unless you want a separate project here\n");
    assert!(sub.join("escadre.yaml").is_file());
}

#[test]
fn writes_where_config_points() {
    let (p, tools) = machine(2);
    p.escadre_with(&tools)
        .args(["init", "--config", "ops/agents.yaml"])
        .assert()
        .code(0)
        .stdout("\n  ✓ assistant  codex  0.167.0\n\n  Wrote agents.yaml and roles/assistant.md. Run escadre plan to see what they set up.\n");
    assert!(
        p.read("ops/agents.yaml")
            .starts_with("version: 1\n\nagents:\n  assistant:\n    provider: codex\n")
    );
    assert_eq!(p.read("ops/roles/assistant.md"), ROLE);
}

#[test]
fn copies_an_example() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    p.escadre_with(&tools)
        .args(["init", "--example", "basic"])
        .assert()
        .code(0)
        .stdout("\n  ✓ Copied example basic: escadre.yaml, roles/reviewer.md, skills/code-review/SKILL.md\n\n  Run escadre plan to see what they set up.\n")
        .stderr("");
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/basic");
    for file in [
        "escadre.yaml",
        "roles/reviewer.md",
        "skills/code-review/SKILL.md",
    ] {
        assert_eq!(
            p.read(file),
            std::fs::read_to_string(examples.join(file)).unwrap()
        );
    }
    assert!(!p.path("README.md").exists());
    assert!(tools.runs().is_empty(), "no detection");
    p.escadre_with(&tools).arg("validate").assert().code(0);
    p.escadre_with(&tools)
        .args(["init", "--example", "basic"])
        .assert()
        .code(1)
        .stderr("  ✕ escadre.yaml already exists\n    → edit it, or run escadre init in an empty directory\n  ✕ roles/reviewer.md already exists\n    → move it, or run escadre init in an empty directory\n  ✕ skills/code-review/SKILL.md already exists\n    → move it, or run escadre init in an empty directory\n");
    empty_project()
        .escadre_with(&tools)
        .args(["init", "--example", "nope"])
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ there's no example named \"nope\"\n    → available examples: basic\n");
}

#[test]
fn prints_one_json_document() {
    let (p, tools) = machine(1 | 8);
    tools.mode("hermes", "silent");
    let out = p
        .escadre_with(&tools)
        .args(["init", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    let shim = "if a version manager installed it, its shim may need your home directory; Escadre runs it without one";
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({
            "version": 1,
            "command": "init",
            "ok": true,
            "diagnostics": [{
                "severity": "warning",
                "code": "hermes/version",
                "message": "hermes --version gave no version (it printed none)",
                "fix": shim
            }],
            "written": ["escadre.yaml", "roles/assistant.md"],
            "detected": [
                { "provider": "claude-code", "installed": true, "version": "2.1.322", "ready": true },
                { "provider": "codex", "installed": false, "ready": false },
                { "provider": "openclaw", "installed": false, "ready": false },
                { "provider": "hermes", "installed": true, "ready": true },
                { "provider": "opencode", "installed": false, "ready": false },
                { "provider": "pi", "installed": false, "ready": false },
                { "provider": "grok-build", "installed": false, "ready": false }
            ]
        })
    );
    let out = p
        .escadre_with(&tools)
        .args(["init", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        (
            document["ok"].clone(),
            document.get("written"),
            document.get("detected")
        ),
        (json!(false), None, None)
    );
    assert_eq!(
        document["diagnostics"][0]["code"],
        json!("init/exists"),
        "{document}"
    );
    assert_eq!(tools.runs().len(), 2, "the refused run detected nothing");
    tools.assert_only_version();
}

#[test]
fn copies_an_example_with_json() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    let out = p
        .escadre_with(&tools)
        .args(["init", "--example", "basic", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({
            "version": 1,
            "command": "init",
            "ok": true,
            "diagnostics": [],
            "written": ["escadre.yaml", "roles/reviewer.md", "skills/code-review/SKILL.md"]
        })
    );
    assert!(!p.path(".gitignore").exists() && !p.path("README.md").exists());
    assert!(tools.runs().is_empty(), "no detection");
}

#[test]
fn refuses_a_config_path_that_names_no_file() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    for config in ["/", "."] {
        p.escadre_with(&tools)
            .args(["init", "--config", config])
            .assert()
            .code(1)
            .stdout("")
            .stderr(format!("  ✕ --config {config} doesn't name a file\n    → name the file to create, like --config ./escadre.yaml\n"));
    }
    assert_eq!(std::fs::read_dir(p.dir.path()).unwrap().count(), 0);
    assert!(tools.runs().is_empty(), "nothing detected");
}

#[test]
fn never_writes_through_a_link_that_leaves_the_project() {
    let outside = tempfile::TempDir::new().unwrap();
    for example in [None, Some("basic")] {
        let (p, tools) = machine(1);
        std::os::unix::fs::symlink(outside.path(), p.path("roles")).unwrap();
        let mut cmd = p.escadre_with(&tools);
        cmd.arg("init");
        if let Some(name) = example {
            cmd.args(["--example", name]);
        }
        let file = if example.is_some() {
            "reviewer"
        } else {
            "assistant"
        };
        cmd.assert().code(1).stdout("").stderr(format!(
            "  ✕ roles leads outside this project, so init won't write roles/{file}.md through it\n    → remove the link, or run escadre init in an empty directory\n"
        ));
        assert_eq!(std::fs::read_dir(outside.path()).unwrap().count(), 0);
        assert!(!p.path("escadre.yaml").exists());
        assert!(tools.runs().is_empty(), "nothing detected");
    }
}

#[test]
fn names_a_link_to_nothing_it_cant_write_through() {
    let fix = "    → remove the link, or run escadre init in an empty directory\n";
    for (target, message) in [
        (
            "./missing",
            "roles is a link to nothing, so init can't write roles/assistant.md through it",
        ),
        (
            "/nonexistent-escadre-test/roles",
            "roles leads outside this project, so init won't write roles/assistant.md through it",
        ),
        (
            "../../elsewhere",
            "roles leads outside this project, so init won't write roles/assistant.md through it",
        ),
    ] {
        let (p, tools) = machine(1);
        std::os::unix::fs::symlink(target, p.path("roles")).unwrap();
        p.escadre_with(&tools)
            .arg("init")
            .assert()
            .code(1)
            .stdout("")
            .stderr(format!("  ✕ {message}\n{fix}"));
        assert!(!p.path("escadre.yaml").exists(), "{target}");
        assert!(tools.runs().is_empty(), "nothing detected");
    }
}
