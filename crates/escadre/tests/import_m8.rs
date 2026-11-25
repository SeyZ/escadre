//! `escadre import` with M8's tools (M8 spec §3.5, §13): `import/needs-path` for each installed
//! tool that keeps no list of its workspaces, and `--path` only with a provider whose `list`
//! takes paths. Every fake tool only ever runs `--version`.

mod common;

use assert_cmd::Command;
use common::{Fleet, Project, Tools, empty_project, write_files};
use serde_json::{Value, json};

const NOTHING: &str = "\n  No agents to import on this machine.\n";

/// The six M8 providers in built-in order, each with the binary its `detect` looks for.
const SIX: [(&str, &str); 6] = [
    ("gemini-cli", "gemini"),
    ("cursor", "agent"),
    ("opencode", "opencode"),
    ("pi", "pi"),
    ("kimi", "kimi"),
    ("grok-build", "grok"),
];

fn needs_path_message(provider: &str) -> String {
    format!("{provider} keeps no list of its workspaces, so import can't find them on its own")
}

fn needs_path_fix(provider: &str) -> String {
    format!("run escadre import --provider {provider} --path <workspace>")
}

/// `import/needs-path` for `provider`, as stderr prints it.
fn needs_path(provider: &str) -> String {
    format!(
        "  ! {}\n    → {}\n",
        needs_path_message(provider),
        needs_path_fix(provider)
    )
}

/// The fake `binary` where its `detect` runs it: `agent` in `~/.local/bin` (§5.9), the others
/// in the tools' `bin`.
fn install(p: &Project, tools: &Tools, binary: &str) {
    if binary == "agent" {
        tools.install_local_bin(p.home.path(), binary);
    } else {
        tools.add(binary);
    }
}

/// `escadre import <args>` with `~/.local/bin`, then `tools`, on `PATH`.
fn import(p: &Project, tools: &Tools, args: &[&str]) -> Command {
    let mut cmd = p.escadre_with_local_bin(tools);
    cmd.arg("import").args(args);
    cmd
}

fn ran(tools: &Tools) -> Vec<String> {
    tools.runs().into_iter().map(|run| run.name).collect()
}

#[test]
fn says_import_needs_a_path_for_each_installed_tool_that_keeps_no_list() {
    for (provider, binary) in SIX {
        let p = empty_project();
        let tools = Tools::new(&[]);
        install(&p, &tools, binary);
        import(&p, &tools, &[])
            .assert()
            .code(0)
            .stdout(NOTHING)
            .stderr(needs_path(provider));
        assert_eq!(
            std::fs::read_dir(p.dir.path()).unwrap().count(),
            0,
            "the preview writes nothing"
        );
        assert_eq!(ran(&tools), [binary], "{provider}");
        tools.assert_only_version();
    }
}

#[test]
fn says_it_once_per_tool_in_built_in_order_before_the_preview() {
    let p = empty_project();
    let tools = Tools::new(&["claude"]);
    for (_, binary) in SIX {
        install(&p, &tools, binary);
    }
    // A workspace `claude-code` lists on its own.
    let w = p.home.path().join("agents/reviewer");
    std::fs::write(
        p.home.path().join(".claude.json"),
        json!({ "projects": { w.to_string_lossy(): {} } }).to_string(),
    )
    .unwrap();
    write_files(
        &w,
        &[
            (
                "CLAUDE.md",
                "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nReview pull requests.\n",
            ),
            (
                ".claude/settings.json",
                "{\n  \"permissions\": {\n    \"defaultMode\": \"default\",\n    \"allow\": [\n      \"Read\"\n    ]\n  }\n}\n",
            ),
        ],
    );
    let all: String = SIX
        .iter()
        .map(|(provider, _)| needs_path(provider))
        .collect();
    import(&p, &tools, &[])
        .assert()
        .code(0)
        .stdout("\n  + reviewer  claude-code  ~/agents/reviewer\n      + allow  files.read\n      + roles/reviewer.md\n\n  1 to import\n  Run escadre import --yes to bring it under management.\n")
        .stderr(all.clone());
    import(&p, &tools, &["reviewer"])
        .assert()
        .code(0)
        .stderr(all);
    let out = import(&p, &tools, &["--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    let warnings: Vec<Value> = SIX
        .iter()
        .map(|(provider, _)| {
            json!({
                "severity": "warning",
                "code": "import/needs-path",
                "message": needs_path_message(provider),
                "fix": needs_path_fix(provider)
            })
        })
        .collect();
    assert_eq!(document["diagnostics"], Value::Array(warnings));
    assert_eq!(ran(&tools).len(), 3 * 7, "each of the seven, once a run");
    tools.assert_only_version();
}

#[test]
fn says_it_for_a_provider_you_name_without_a_path_and_never_with_one() {
    let p = empty_project();
    let tools = Tools::new(&[]);
    for (provider, _) in SIX {
        import(&p, &tools, &["--provider", provider])
            .assert()
            .code(0)
            .stdout(NOTHING)
            .stderr(needs_path(provider));
    }
    std::fs::create_dir_all(p.home.path().join("agents/empty")).unwrap();
    for (provider, _) in SIX {
        import(&p, &tools, &["--provider", provider, "--path"])
            .arg(p.home.path().join("agents/empty"))
            .assert()
            .code(0)
            .stdout(NOTHING)
            .stderr("");
    }
    import(&p, &tools, &["--provider", "claude-code"])
        .assert()
        .code(0)
        .stdout(NOTHING)
        .stderr("");
    assert_eq!(
        ran(&tools),
        Vec::<String>::new(),
        "--provider runs no detect"
    );
}

#[test]
fn says_it_for_the_tools_on_the_host_it_imports_from() {
    let f = Fleet::new("targets:\n  ci:\n    hosts: [ci-1.internal]\nagents: {}\n");
    let tools = Tools::new(&[]);
    tools.install(&f.root.path().join("ci-1.internal/bin"), "opencode");
    f.escadre()
        .args(["import", "--on", "ci"])
        .assert()
        .code(0)
        .stdout("\n  No agents to import on ci-1.internal.\n")
        .stderr(format!(
            "  ! ci-1.internal: {}\n    → {}\n",
            needs_path_message("opencode"),
            needs_path_fix("opencode")
        ));
    assert_eq!(ran(&tools), ["opencode"]);
    tools.assert_only_version();
}

#[test]
fn takes_path_only_with_a_provider_whose_list_takes_paths() {
    let p = empty_project();
    let tools = Tools::new(&[]);
    std::fs::create_dir_all(p.path("ws")).unwrap();
    let needs = "  ✕ --path needs --provider set to claude-code, codex, gemini-cli, cursor, opencode, pi, kimi or grok-build\n";
    for args in [
        &["--path", "./ws"][..],
        &["--provider", "openclaw", "--path", "./ws"],
        &["--provider", "hermes", "--path", "./ws"],
        &["--provider", "claude-managed-agents", "--path", "./ws"],
    ] {
        import(&p, &tools, args)
            .assert()
            .code(1)
            .stdout("")
            .stderr(needs);
    }
    for (provider, _) in SIX {
        import(&p, &tools, &["--provider", provider, "--path", "./ws"])
            .assert()
            .code(0)
            .stdout(NOTHING)
            .stderr("");
    }
    assert_eq!(ran(&tools), Vec::<String>::new());
}
