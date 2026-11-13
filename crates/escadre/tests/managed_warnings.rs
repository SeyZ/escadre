//! Where account warnings show: after the change they follow, and at the agent in
//! `escadre.yaml` (M6 spec §3.7, §5.9, §10).

mod common;

use std::collections::BTreeMap;
use std::io::Read;

use common::{Project, project_with};
use escadre_claude_managed_agents::testing::{FakeAccount, FakeServer, serve};
use escadre_provider::http::Method;
use serde_json::{Value, json};

const CONFIG: &str = "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./researcher.md\n    skills: [./skills/cite-sources]\n";
const SKILL_MD: &str =
    "---\nname: cite-sources\ndescription: Cite every claim with a link to its source.\n---\n";
const EXPERIMENTAL: &str = "  ! researcher: claude-managed-agents support for custom skills is experimental  escadre.yaml:6:5\n    → after apply, check that researcher lists cite-sources in the account\n";
/// The canary key: no output may show it.
const KEY: &str = "sk-ant-canary-5e1b7c";

fn project() -> Project {
    let p = project_with(CONFIG);
    std::fs::write(p.path("researcher.md"), "Research.\n").unwrap();
    std::fs::create_dir_all(p.path("skills/cite-sources")).unwrap();
    std::fs::write(p.path("skills/cite-sources/SKILL.md"), SKILL_MD).unwrap();
    p
}

/// `escadre <args>` with the key, against `server`: exit code, stdout and stderr.
fn run(p: &Project, server: &FakeServer, args: &[&str]) -> (Option<i32>, String, String) {
    let out = p
        .escadre()
        .env("ANTHROPIC_API_KEY", KEY)
        .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
        .args(args)
        .output()
        .unwrap();
    let (stdout, stderr) = (
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    );
    assert!(
        !format!("{stdout}{stderr}").contains(KEY),
        "{args:?} shows the key"
    );
    (out.status.code(), stdout, stderr)
}

/// `run`, with stdout and stderr in one pipe, so the output shows in the order it's written.
fn run_merged(p: &Project, server: &FakeServer, args: &[&str]) -> (Option<i32>, String) {
    // The harness's command, environment included, with both streams on one pipe.
    let built = p.escadre();
    let mut cmd = std::process::Command::new(built.get_program());
    cmd.env_clear().current_dir(p.dir.path());
    for (name, value) in built.get_envs() {
        if let Some(value) = value {
            cmd.env(name, value);
        }
    }
    let (mut reader, writer) = std::io::pipe().unwrap();
    cmd.env("ANTHROPIC_API_KEY", KEY)
        .env("ESCADRE_ANTHROPIC_BASE_URL", server.url())
        .args(args)
        .stdout(writer.try_clone().unwrap())
        .stderr(writer);
    let mut child = cmd.spawn().unwrap();
    // This side's copies of the pipe go with `cmd`, so the read ends with the child.
    drop(cmd);
    let mut output = String::new();
    reader.read_to_string(&mut output).unwrap();
    let code = child.wait().unwrap().code();
    assert!(!output.contains(KEY), "{args:?} shows the key");
    (code, output)
}

/// Two agents, the first with two skills: lines 2 and 7 are the agents, 6 and 11 their skills.
const TWO_AGENTS: &str = "agents:\n  researcher:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./researcher.md\n    skills: [./skills/cite-sources, ./skills/summarize]\n  writer:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./writer.md\n    skills: [./skills/cite-sources]\n";
const SUMMARIZE_MD: &str =
    "---\nname: summarize\ndescription: Sum up each source in one line.\n---\n";

/// `TWO_AGENTS` applied, and the label of each skill it uploaded, by id.
fn two_agents() -> (Project, FakeServer, BTreeMap<String, String>) {
    let p = project_with(TWO_AGENTS);
    std::fs::write(p.path("researcher.md"), "Research.\n").unwrap();
    std::fs::write(p.path("writer.md"), "Write.\n").unwrap();
    for (skill, content) in [("cite-sources", SKILL_MD), ("summarize", SUMMARIZE_MD)] {
        std::fs::create_dir_all(p.path(&format!("skills/{skill}"))).unwrap();
        std::fs::write(p.path(&format!("skills/{skill}/SKILL.md")), content).unwrap();
    }
    let server = serve(FakeAccount::new());
    assert_eq!(run(&p, &server, &["apply", "--yes"]).0, Some(0));
    let labels: BTreeMap<String, String> = server
        .account()
        .skills()
        .iter()
        .map(|s| {
            let text = |key: &str| s[key].as_str().unwrap().to_string();
            (text("id"), text("display_name"))
        })
        .collect();
    assert_eq!(labels.len(), 3);
    (p, server, labels)
}

/// The next `n` skill deletes fail.
fn fail_deletes(server: &FakeServer, n: usize) {
    for _ in 0..n {
        server
            .account()
            .fail(Method::Delete, "/v1/skills/", 500, "internal error");
    }
}

/// `two_agents`, then every skill changed, with the next three skill deletes failing: the next
/// apply updates both agents and can't delete any of the three old skills.
fn two_agents_left_with_old_skills() -> (Project, FakeServer, BTreeMap<String, String>) {
    let (p, server, labels) = two_agents();
    for (skill, content) in [("cite-sources", SKILL_MD), ("summarize", SUMMARIZE_MD)] {
        let changed = format!("{content}\nChanged.\n");
        std::fs::write(p.path(&format!("skills/{skill}/SKILL.md")), changed).unwrap();
    }
    fail_deletes(&server, 3);
    (p, server, labels)
}

/// The `cleanup` warning for the old skill `id` of `agent`, pointing at the agent's skills on
/// `line` when it has a place in `escadre.yaml`.
fn cleanup(
    agent: &str,
    id: &str,
    labels: &BTreeMap<String, String>,
    line: Option<usize>,
) -> String {
    let at = line
        .map(|line| format!("  escadre.yaml:{line}:5"))
        .unwrap_or_default();
    format!(
        "  ! {agent}: couldn't delete the old skill {} ({id}): the Claude API answered 500 api_error: internal error (request req_test500){at}\n    → delete it in the account; the next apply tries again\n",
        labels[id]
    )
}

#[test]
fn shows_a_cleanup_warning_after_the_change_it_follows() {
    let p = project();
    let server = serve(FakeAccount::new());
    assert_eq!(run(&p, &server, &["apply", "--yes"]).0, Some(0));
    let label = server.account().skills()[0]["display_name"]
        .as_str()
        .unwrap()
        .to_string();
    std::fs::write(
        p.path("skills/cite-sources/SKILL.md"),
        format!("{SKILL_MD}\nChanged.\n"),
    )
    .unwrap();
    server
        .account()
        .fail(Method::Delete, "/v1/skills/", 500, "internal error");
    let (code, stdout, stderr) = run(&p, &server, &["apply", "--yes"]);
    assert_eq!(code, Some(0), "the agent is right, so apply succeeds");
    assert!(stdout.ends_with("\n  ✓ researcher  claude-managed-agents  updated\n      → agent_test0001 (version 2)\n\n  Done. 1 updated.\n"), "{stdout}");
    assert_eq!(
        stderr,
        format!(
            "{EXPERIMENTAL}  ! researcher: couldn't delete the old skill {label} (skill_test0001): the Claude API answered 500 api_error: internal error (request req_test500)  escadre.yaml:6:5\n    → delete it in the account; the next apply tries again\n"
        )
    );
    let (code, stdout, _) = run(&p, &server, &["apply", "--yes", "--json"]);
    assert_eq!(code, Some(0));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&stdout).unwrap()["applied"],
        serde_json::Value::Null,
        "nothing left to change"
    );
    // An apply that writes the agent tries again, even when nothing else differs.
    std::fs::write(p.path("researcher.md"), "Research more.\n").unwrap();
    let (code, _, stderr) = run(&p, &server, &["apply", "--yes"]);
    assert_eq!((code, stderr.as_str()), (Some(0), EXPERIMENTAL));
    assert_eq!(server.account().skills().len(), 1, "the old skill is gone");
}

#[test]
fn locates_account_warnings_at_the_agent() {
    let p = project();
    let server = serve(FakeAccount::new());
    assert_eq!(run(&p, &server, &["apply", "--yes"]).0, Some(0));
    server.account().edit_agent("agent_test0001", |config| {
        let configs = config["tools"][0]["configs"].as_array_mut().unwrap();
        let web_fetch = configs
            .iter_mut()
            .find(|c| c["name"] == "web_fetch")
            .unwrap();
        web_fetch["allowed_domains"] = json!(["docs.example.com"]);
    });
    let (code, stdout, stderr) = run(&p, &server, &["plan"]);
    assert_eq!(
        (code, stdout.as_str()),
        (Some(0), "\n  No changes. Your agents match escadre.yaml.\n")
    );
    assert_eq!(
        stderr,
        format!(
            "{EXPERIMENTAL}  ! researcher: researcher's web_fetch has settings escadre.yaml doesn't describe: allowed_domains  escadre.yaml:2:3\n    → the next apply that changes researcher's tools drops them\n"
        )
    );
}

#[test]
fn prints_every_account_warning_right_after_its_change() {
    let (p, server, labels) = two_agents_left_with_old_skills();
    let (code, output) = run_merged(&p, &server, &["apply", "--yes"]);
    assert_eq!(code, Some(0), "{output}");
    let expected = [
        "\n  ✓ researcher  claude-managed-agents  updated\n      → agent_test0001 (version 2)\n",
        &cleanup("researcher", "skill_test0001", &labels, Some(6)),
        &cleanup("researcher", "skill_test0002", &labels, Some(6)),
        "  ✓ writer      claude-managed-agents  updated\n      → agent_test0002 (version 2)\n",
        &cleanup("writer", "skill_test0003", &labels, Some(11)),
        "\n  Done. 2 updated.\n",
    ]
    .concat();
    assert!(output.ends_with(&expected), "{output}");
    assert_eq!(
        server.account().skills().len(),
        6,
        "every old skill is still there"
    );
}

#[test]
fn puts_account_warnings_at_their_agent_in_json() {
    let (p, server, labels) = two_agents_left_with_old_skills();
    let (code, stdout, stderr) = run(&p, &server, &["apply", "--yes", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    let document: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["ok"], true, "warnings only");
    assert_eq!(
        document["applied"],
        json!([
            { "agent": "researcher", "provider": "claude-managed-agents", "action": "update", "note": "agent_test0001 (version 2)" },
            { "agent": "writer", "provider": "claude-managed-agents", "action": "update", "note": "agent_test0002 (version 2)" }
        ])
    );
    let diagnostics = document["diagnostics"].as_array().unwrap();
    let codes: Vec<&str> = diagnostics
        .iter()
        .map(|d| d["code"].as_str().unwrap())
        .collect();
    assert_eq!(
        codes,
        [
            "claude-managed-agents/experimental",
            "claude-managed-agents/experimental",
            "claude-managed-agents/cleanup",
            "claude-managed-agents/cleanup",
            "claude-managed-agents/cleanup"
        ],
        "check's warnings, then each change's"
    );
    let warning = |agent: &str, id: &str, line: usize| {
        json!({
            "severity": "warning",
            "code": "claude-managed-agents/cleanup",
            "message": format!("couldn't delete the old skill {} ({id}): the Claude API answered 500 api_error: internal error (request req_test500)", labels[id]),
            "fix": "delete it in the account; the next apply tries again",
            "agent": agent,
            "path": ["agents", agent, "skills"],
            "location": { "file": "escadre.yaml", "line": line, "col": 5 }
        })
    };
    assert_eq!(
        diagnostics[2..],
        [
            warning("researcher", "skill_test0001", 6),
            warning("researcher", "skill_test0002", 6),
            warning("writer", "skill_test0003", 11)
        ]
    );
}

#[test]
fn locates_warnings_only_for_agents_still_in_escadre_yaml() {
    let (p, server, labels) = two_agents();
    let experimental = "  ! writer: claude-managed-agents support for custom skills is experimental  escadre.yaml:6:5\n    → after apply, check that writer lists cite-sources in the account\n";
    // researcher leaves escadre.yaml, so apply archives it and deletes its two skills.
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  writer:\n    provider: claude-managed-agents\n    model: claude-opus-5-5\n    role: ./writer.md\n    skills: [./skills/cite-sources]\n",
    )
    .unwrap();
    fail_deletes(&server, 2);
    let (code, _, stderr) = run(&p, &server, &["apply", "--yes"]);
    assert_eq!(code, Some(0));
    assert_eq!(
        stderr,
        [
            experimental,
            &cleanup("researcher", "skill_test0001", &labels, None),
            &cleanup("researcher", "skill_test0002", &labels, None),
        ]
        .concat(),
        "researcher has no place in escadre.yaml anymore"
    );
    // writer is still there, so its warning points at its skills.
    fail_deletes(&server, 1);
    let (code, _, stderr) = run(&p, &server, &["destroy", "--yes"]);
    assert_eq!(code, Some(0));
    assert_eq!(
        stderr,
        format!(
            "{experimental}{}",
            cleanup("writer", "skill_test0003", &labels, Some(6))
        )
    );
}
