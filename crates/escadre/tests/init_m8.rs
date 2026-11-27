//! `escadre init` with M8's tools (M8 spec §3.5, §10, §13): the `opencode`, `pi` and
//! `grok-build` starters alone and next to M7's four, and `init/no-starter` for `gemini-cli`,
//! `cursor` and `kimi`, which have none. Every fake tool only ever runs `--version`.

mod common;

use common::{Project, Tools, empty_project, write_files};
use serde_json::{Value, json};

const ROLE: &str = "You are a careful assistant.\n\nBefore you change anything, say what you're about to do and why. Keep changes small, and ask when a request is unclear.\n";
const WROTE: &str =
    "\n  Wrote escadre.yaml and roles/assistant.md. Run escadre plan to see what they set up.\n";
const NONE: &str = "  ! no agent tool ready on this machine, so escadre.yaml uses claude-code\n    → install Claude Code, or change provider in escadre.yaml\n";

/// M7 §6.4's `claude-code` starter alone: what `init/none-detected` falls back to.
const CLAUDE_CODE_ALONE: &str = "version: 1\n\nagents:\n  assistant:\n    provider: claude-code\n    workspace: ./agents/assistant\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read]\n      ask: [files.write, shell, web.fetch]\n";

/// M7's four starter entries, then §3.5's three, `NAME` standing for the agent name.
const M7_ENTRIES: [&str; 4] = [
    "  NAME:\n    provider: claude-code\n    workspace: ./agents/NAME\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read]\n      ask: [files.write, shell, web.fetch]\n",
    "  NAME:\n    provider: codex\n    workspace: ./agents/NAME\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read, shell]\n      ask: [files.write]\n",
    "  NAME:\n    provider: openclaw\n    workspace: ./agents/NAME\n    role: ./roles/assistant.md\n",
    "  NAME:\n    provider: hermes\n    role: ./roles/assistant.md\n",
];
const M7_ROWS: [(&str, &str); 4] = [
    ("claude-code", "2.1.322"),
    ("codex", "0.167.0"),
    ("openclaw", "2026.11.2"),
    ("hermes", "0.23.1"),
];

/// `opencode`, `pi` and `grok-build`: binary, version `init` prints, starter entry.
const NEW: [(&str, &str, &str, &str); 3] = [
    (
        "opencode",
        "opencode",
        "1.1.53",
        "  NAME:\n    provider: opencode\n    workspace: ./agents/NAME\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read]\n      ask: [files.write, shell, web.fetch]\n",
    ),
    (
        "pi",
        "pi",
        "1.5.1",
        "  NAME:\n    provider: pi\n    workspace: ./agents/NAME\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read, files.write, shell]\n",
    ),
    (
        "grok-build",
        "grok",
        "1.0.77",
        "  NAME:\n    provider: grok-build\n    workspace: ./agents/NAME\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read, web.search]\n",
    ),
];

/// `init/no-starter` for `provider`.
fn no_starter(provider: &str) -> String {
    format!(
        "  ! {provider} is installed, but no starter agent for it passes plan without a warning yet\n    → add one by hand: escadre plan tells you which rights {provider} can enforce\n"
    )
}

/// M7's four tools on `PATH`, with OpenClaw's config set to explicit ownership and Hermes's home
/// set up, so each starter is ready.
fn m7_four(p: &Project, tools: &Tools) {
    for tool in ["claude", "codex", "openclaw", "hermes"] {
        tools.add(tool);
    }
    write_files(
        p.home.path(),
        &[
            (
                ".openclaw/openclaw.json",
                "{\"agents\": {\"ownership\": \"explicit\"}}\n",
            ),
            (".hermes/config.yaml", "model:\n  default: x\n"),
        ],
    );
}

/// §6.5's lines for `(provider, version)` rows, padded to the longest name and provider.
fn wrote(rows: &[(&str, &str)]) -> String {
    let name = |provider: &str| match rows.len() {
        1 => "assistant".to_string(),
        _ => format!("{provider}-assistant"),
    };
    let aw = rows.iter().map(|(p, _)| name(p).len()).max().unwrap();
    let pw = rows.iter().map(|(p, _)| p.len()).max().unwrap();
    let mut out = String::from("\n");
    for (provider, version) in rows {
        let line = format!("  ✓ {:<aw$}  {provider:<pw$}  {version}", name(provider));
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out.push_str(WROTE);
    out
}

/// `validate` with no diagnostic, then a `plan` that passes.
fn valid(p: &Project, tools: &Tools, agents: &str) {
    p.escadre_with(tools)
        .arg("validate")
        .assert()
        .code(0)
        .stdout(format!("\n  ✓ escadre.yaml is valid ({agents})\n"))
        .stderr("");
    p.escadre_with(tools).arg("plan").assert().code(0);
}

/// The names of the fake tools that ran, in order.
fn ran(tools: &Tools) -> Vec<String> {
    tools.runs().into_iter().map(|run| run.name).collect()
}

#[test]
fn writes_the_opencode_pi_and_grok_build_starters_each_alone() {
    for (provider, binary, version, entry) in NEW {
        let p = empty_project();
        let tools = Tools::new(&[binary]);
        p.escadre_with(&tools)
            .arg("init")
            .assert()
            .code(0)
            .stdout(format!("\n  ✓ assistant  {provider}  {version}\n{WROTE}"))
            .stderr("");
        assert_eq!(
            p.read("escadre.yaml"),
            format!(
                "version: 1\n\nagents:\n{}",
                entry.replace("NAME", "assistant")
            )
        );
        assert_eq!(p.read("roles/assistant.md"), ROLE);
        valid(&p, &tools, "1 agent");
        assert_eq!(ran(&tools), [binary], "{provider}");
        tools.assert_only_version();
    }
}

#[test]
fn writes_each_new_starter_after_m7_s_four() {
    for (provider, binary, version, entry) in NEW {
        let p = empty_project();
        let tools = Tools::new(&[]);
        m7_four(&p, &tools);
        tools.add(binary);
        let mut rows = M7_ROWS.to_vec();
        rows.push((provider, version));
        p.escadre_with(&tools)
            .arg("init")
            .assert()
            .code(0)
            .stdout(wrote(&rows))
            .stderr("");
        let mut config = String::from("version: 1\n\nagents:\n");
        for (entry, (provider, _)) in M7_ENTRIES.iter().chain([&entry]).zip(&rows) {
            config.push_str(&entry.replace("NAME", &format!("{provider}-assistant")));
        }
        assert_eq!(p.read("escadre.yaml"), config, "{provider}");
        valid(&p, &tools, "5 agents");
        assert_eq!(
            ran(&tools),
            ["claude", "codex", "openclaw", "hermes", binary]
        );
        tools.assert_only_version();
    }
}

#[test]
fn writes_all_seven_starters_in_built_in_order() {
    let p = empty_project();
    let tools = Tools::new(&[]);
    m7_four(&p, &tools);
    for tool in ["opencode", "pi", "grok"] {
        tools.add(tool);
    }
    p.escadre_with(&tools)
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!(
            "\n  ✓ claude-code-assistant  claude-code  2.1.322\n  ✓ codex-assistant        codex        0.167.0\n  ✓ openclaw-assistant     openclaw     2026.11.2\n  ✓ hermes-assistant       hermes       0.23.1\n  ✓ opencode-assistant     opencode     1.1.53\n  ✓ pi-assistant           pi           1.5.1\n  ✓ grok-build-assistant   grok-build   1.0.77\n{WROTE}"
        ))
        .stderr("");
    assert_eq!(
        p.read("escadre.yaml"),
        "version: 1\n\nagents:\n  claude-code-assistant:\n    provider: claude-code\n    workspace: ./agents/claude-code-assistant\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read]\n      ask: [files.write, shell, web.fetch]\n  codex-assistant:\n    provider: codex\n    workspace: ./agents/codex-assistant\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read, shell]\n      ask: [files.write]\n  openclaw-assistant:\n    provider: openclaw\n    workspace: ./agents/openclaw-assistant\n    role: ./roles/assistant.md\n  hermes-assistant:\n    provider: hermes\n    role: ./roles/assistant.md\n  opencode-assistant:\n    provider: opencode\n    workspace: ./agents/opencode-assistant\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read]\n      ask: [files.write, shell, web.fetch]\n  pi-assistant:\n    provider: pi\n    workspace: ./agents/pi-assistant\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read, files.write, shell]\n  grok-build-assistant:\n    provider: grok-build\n    workspace: ./agents/grok-build-assistant\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read, web.search]\n"
    );
    assert_eq!(p.read("roles/assistant.md"), ROLE);
    valid(&p, &tools, "7 agents");
    assert_eq!(
        ran(&tools),
        [
            "claude", "codex", "openclaw", "hermes", "opencode", "pi", "grok"
        ]
    );
    tools.assert_only_version();
}

#[test]
fn warns_that_gemini_cli_cursor_and_kimi_have_no_starter_and_falls_back_to_claude_code() {
    for (provider, binary) in [
        ("gemini-cli", "gemini"),
        ("cursor", "agent"),
        ("kimi", "kimi"),
    ] {
        let p = empty_project();
        let tools = Tools::new(&[]);
        // Cursor's `agent --version` runs only from `~/.local/bin` (§5.9).
        let mut init = match binary {
            "agent" => {
                tools.install_local_bin(p.home.path(), binary);
                p.escadre_with_local_bin(&tools)
            }
            _ => {
                tools.add(binary);
                p.escadre_with(&tools)
            }
        };
        init.arg("init")
            .assert()
            .code(0)
            .stdout(format!("\n  ✓ assistant  claude-code\n{WROTE}"))
            .stderr(format!("{}{NONE}", no_starter(provider)));
        assert_eq!(p.read("escadre.yaml"), CLAUDE_CODE_ALONE, "{provider}");
        assert_eq!(p.read("roles/assistant.md"), ROLE);
        valid(&p, &tools, "1 agent");
        assert_eq!(ran(&tools), [binary], "{provider}");
        tools.assert_only_version();
    }
}

#[test]
fn counts_an_agent_elsewhere_on_path_as_cursor_only_next_to_its_directory() {
    let p = empty_project();
    let tools = Tools::new(&["agent"]);
    p.escadre_with(&tools)
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!("\n  ✓ assistant  claude-code\n{WROTE}"))
        .stderr(NONE);
    let p = empty_project();
    write_files(p.home.path(), &[(".cursor/cli-config.json", "{}\n")]);
    p.escadre_with(&tools)
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!("\n  ✓ assistant  claude-code\n{WROTE}"))
        .stderr(format!("{}{NONE}", no_starter("cursor")));
    assert_eq!(ran(&tools), Vec::<String>::new(), "that agent never ran");
}

#[test]
fn warns_for_each_tool_without_a_starter_in_built_in_order_after_m7_s_warnings() {
    let p = empty_project();
    let tools = Tools::new(&["openclaw", "gemini", "kimi"]);
    tools.install_local_bin(p.home.path(), "agent");
    tools.mode("kimi", "silent");
    // No `agents.ownership`, so the openclaw starter isn't ready.
    write_files(p.home.path(), &[(".openclaw/openclaw.json", "{}\n")]);
    p.escadre_with_local_bin(&tools)
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!("\n  ✓ assistant  claude-code\n{WROTE}"))
        .stderr(format!(
            "  ! kimi --version gave no version (it printed none)\n    → if a version manager installed it, its shim may need your home directory; Escadre runs it without one\n  ! left openclaw out: OpenClaw needs agents.ownership set to \"explicit\" before Escadre adds agents to ~/.openclaw/openclaw.json\n    → add \"ownership\": \"explicit\" under agents, or mark your main agent \"default\": true\n{}{}{}{NONE}",
            no_starter("gemini-cli"),
            no_starter("cursor"),
            no_starter("kimi")
        ));
    assert_eq!(p.read("escadre.yaml"), CLAUDE_CODE_ALONE);
    assert_eq!(ran(&tools), ["openclaw", "gemini", "agent", "kimi"]);
    tools.assert_only_version();
}

#[test]
fn names_the_one_starter_assistant_next_to_a_tool_without_one() {
    let p = empty_project();
    let tools = Tools::new(&["pi", "kimi"]);
    p.escadre_with(&tools)
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!("\n  ✓ assistant  pi  1.5.1\n{WROTE}"))
        .stderr(no_starter("kimi"));
    assert_eq!(
        p.read("escadre.yaml"),
        "version: 1\n\nagents:\n  assistant:\n    provider: pi\n    workspace: ./agents/assistant\n    role: ./roles/assistant.md\n    rights:\n      allow: [files.read, files.write, shell]\n"
    );
    valid(&p, &tools, "1 agent");
    assert_eq!(ran(&tools), ["pi", "kimi"]);
    tools.assert_only_version();
}

#[test]
fn never_counts_an_account_key_as_a_tool_without_a_starter() {
    let p = empty_project();
    p.escadre_with(&Tools::new(&[]))
        .env("ANTHROPIC_API_KEY", "sk-ant-canary-5e1b7c")
        .arg("init")
        .assert()
        .code(0)
        .stdout(format!("\n  ✓ assistant  claude-code\n{WROTE}"))
        .stderr(NONE);
}

#[test]
fn lists_only_the_tools_with_a_starter_as_detected_in_json() {
    let p = empty_project();
    let tools = Tools::new(&["gemini"]);
    let out = p
        .escadre_with(&tools)
        .args(["init", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(out.stderr.is_empty());
    let missing =
        |provider: &str| json!({ "provider": provider, "installed": false, "ready": false });
    assert_eq!(
        serde_json::from_slice::<Value>(&out.stdout).unwrap(),
        json!({
            "version": 1,
            "command": "init",
            "ok": true,
            "diagnostics": [
                {
                    "severity": "warning",
                    "code": "init/no-starter",
                    "message": "gemini-cli is installed, but no starter agent for it passes plan without a warning yet",
                    "fix": "add one by hand: escadre plan tells you which rights gemini-cli can enforce"
                },
                {
                    "severity": "warning",
                    "code": "init/none-detected",
                    "message": "no agent tool ready on this machine, so escadre.yaml uses claude-code",
                    "fix": "install Claude Code, or change provider in escadre.yaml"
                }
            ],
            "written": ["escadre.yaml", "roles/assistant.md"],
            "detected": [
                missing("claude-code"),
                missing("codex"),
                missing("openclaw"),
                missing("hermes"),
                missing("opencode"),
                missing("pi"),
                missing("grok-build")
            ]
        })
    );
    tools.assert_only_version();
}

/// DECISIONS 120 (a): kimi's, pi's, cursor's and opencode's not-on-path warnings name a home
/// whose path looks like a secret through the variable that locates it.
#[test]
fn names_secret_looking_homes_through_their_variables() {
    let token = "ghp_abcdefghijklmnopqrstuvwxyz0123456789";
    let tools = Tools::new(&[]);
    let p = empty_project();
    let base = p.home.path().join(format!("x-{token}"));
    let mut cmd = p.escadre_with(&tools);
    for (var, folder) in [
        ("KIMI_CODE_HOME", "kimi"),
        ("PI_CODING_AGENT_DIR", "pi"),
        ("CURSOR_CONFIG_DIR", "cursor"),
        ("XDG_CONFIG_HOME", "config"),
    ] {
        std::fs::create_dir_all(base.join(folder)).unwrap();
        cmd.env(var, base.join(folder));
    }
    std::fs::create_dir_all(base.join("config/opencode")).unwrap();
    let out = cmd.arg("init").output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    for text in [&stdout, &stderr] {
        assert!(!text.contains(token) && !text.contains("x-ghp"), "{text}");
    }
    assert_eq!(out.status.code(), Some(0));
    for (provider, var, binary) in [
        ("kimi", "KIMI_CODE_HOME", "kimi"),
        ("pi", "PI_CODING_AGENT_DIR", "pi"),
        ("cursor", "CURSOR_CONFIG_DIR", "agent"),
        ("opencode", "XDG_CONFIG_HOME", "opencode"),
    ] {
        let row = format!(
            "  ! left {provider} out: the folder {var} names exists, but {binary} isn't on PATH\n    → add its directory to PATH\n"
        );
        assert!(stderr.contains(&row), "{var}: {stderr}");
    }
}
