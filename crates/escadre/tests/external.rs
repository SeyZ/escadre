mod common;

use std::path::PathBuf;

use common::Project;
use predicates::str::contains;
use tempfile::TempDir;

/// The example plugin, built by `cargo test` next to this test's binary.
fn example_plugin() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let plugin = exe
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples/escadre-provider-example");
    assert!(
        plugin.is_file(),
        "{} is missing: run `cargo test -p escadre` (it builds examples)",
        plugin.display()
    );
    plugin
}

/// A project with agents `a` and `b` on the `example` provider, and a `PATH` holding only the plugin.
fn plugin_project() -> (Project, TempDir) {
    let dir = common::temp_dir();
    std::fs::write(dir.path().join("role.md"), "Be helpful.\n").unwrap();
    let agent = |name: &str| {
        format!("  {name}:\n    provider: example\n    workspace: ./{name}\n    role: ./role.md\n")
    };
    std::fs::write(
        dir.path().join("escadre.yaml"),
        format!("agents:\n{}{}", agent("a"), agent("b")),
    )
    .unwrap();
    let bin = TempDir::new().unwrap();
    std::fs::copy(
        example_plugin(),
        bin.path().join("escadre-provider-example"),
    )
    .unwrap();
    (Project::in_dir(dir), bin)
}

#[test]
fn runs_community_providers_from_path() {
    let (p, bin) = plugin_project();
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.env("PATH", bin.path()).args(args);
        cmd
    };
    run(&["validate"])
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (2 agents)\n");
    run(&["apply", "--yes"]).assert().code(0).stdout(contains(
        "  ✓ a  example  created\n  ✓ b  example  created\n",
    ));
    assert_eq!(p.read("a/AGENT.md"), "Be helpful.\n");
    run(&["plan"])
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    std::fs::write(p.path("b/AGENT.md"), "edited\n").unwrap();
    run(&["drift"])
        .assert()
        .code(2)
        .stdout(contains("  ~ b  AGENT.md  changed outside Escadre"));
    run(&["destroy", "--yes"])
        .assert()
        .code(0)
        .stdout(contains("  Done. 2 destroyed."));
    assert!(!p.path("a/AGENT.md").exists());
}

#[test]
fn shows_community_provider_diagnostics_with_locations() {
    let (p, bin) = plugin_project();
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  a:\n    provider: example\n    role: ./role.md\n",
    )
    .unwrap();
    p.escadre()
        .env("PATH", bin.path())
        .arg("validate")
        .assert()
        .code(1)
        .stderr(
            "  ✕ a: example needs a workspace  escadre.yaml:2:3\n    → add workspace: ./agents/a\n",
        );
}

#[cfg(unix)]
#[test]
fn starts_each_community_provider_once_per_command() {
    use std::os::unix::fs::PermissionsExt;
    let (p, bin) = plugin_project();
    let log = p.path("starts.log");
    let wrapper = bin.path().join("escadre-provider-example");
    let real = bin.path().join("real-plugin");
    std::fs::rename(&wrapper, &real).unwrap();
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\necho started >> '{}'\nexec '{}'\n",
            log.display(),
            real.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.escadre()
        .env("PATH", bin.path())
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    assert_eq!(std::fs::read_to_string(&log).unwrap(), "started\n");
}

/// Whether process `pid` is still alive, waiting up to five seconds for it to go.
#[cfg(unix)]
fn outlives(pid: &str) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        let alive = std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success();
        if !alive || std::time::Instant::now() >= deadline {
            return alive;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

#[cfg(unix)]
#[test]
fn ends_what_a_community_provider_started_when_it_ends() {
    use std::os::unix::fs::PermissionsExt;
    // One plugin exits when its stdin closes; the other ignores that and `TERM`, so it's killed.
    for after in ["", "trap '' TERM\nwhile :; do /bin/sleep 1; done\n"] {
        let (p, bin) = plugin_project();
        let pid = p.path("child.pid");
        let wrapper = bin.path().join("escadre-provider-example");
        let real = bin.path().join("real-plugin");
        std::fs::rename(&wrapper, &real).unwrap();
        std::fs::write(
            &wrapper,
            format!(
                "#!/bin/sh\n/bin/sleep 60 &\necho $! > '{}'\n'{}'\n{after}",
                pid.display(),
                real.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
        p.escadre()
            .env("PATH", bin.path())
            .arg("validate")
            .assert()
            .code(0);
        let pid = std::fs::read_to_string(&pid).unwrap();
        let pid = pid.trim();
        let alive = outlives(pid);
        if alive {
            let _ = std::process::Command::new("/bin/kill").arg(pid).status();
        }
        assert!(!alive, "the plugin's child {pid} outlived it ({after:?})");
    }
}

/// A plugin whose handshake fails has its group killed too, so what it started ends with it.
#[cfg(unix)]
#[test]
fn ends_what_a_community_provider_started_when_its_handshake_fails() {
    use std::os::unix::fs::PermissionsExt;
    let (p, bin) = plugin_project();
    let pid = p.path("child.pid");
    let wrapper = bin.path().join("escadre-provider-example");
    std::fs::write(
        &wrapper,
        format!(
            "#!/bin/sh\n/bin/sleep 60 &\necho $! > '{}'\nread line\necho 'not json'\n",
            pid.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.escadre()
        .env("PATH", bin.path())
        .arg("validate")
        .assert()
        .code(1);
    let pid = std::fs::read_to_string(&pid).unwrap();
    let pid = pid.trim();
    let alive = outlives(pid);
    if alive {
        let _ = std::process::Command::new("/bin/kill").arg(pid).status();
    }
    assert!(
        !alive,
        "the plugin's child {pid} outlived a failed handshake"
    );
}

#[test]
fn still_names_unknown_providers() {
    let (p, bin) = plugin_project();
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  a:\n    provider: nope\n    role: ./role.md\n",
    )
    .unwrap();
    p.escadre()
        .env("PATH", bin.path())
        .arg("validate")
        .assert()
        .code(1)
        .stderr("  ✕ a: unknown provider \"nope\"  escadre.yaml:3:5\n    → available providers: claude-code, codex, openclaw, hermes, claude-managed-agents, gemini-cli, cursor, opencode, pi, kimi, grok-build\n");
}

#[test]
fn rejects_names_longer_than_63_characters() {
    let (p, bin) = plugin_project();
    let long = "a".repeat(64);
    std::fs::write(
        p.path("escadre.yaml"),
        format!("agents:\n  a:\n    provider: {long}\n    role: ./role.md\n"),
    )
    .unwrap();
    p.escadre()
        .env("PATH", bin.path())
        .arg("validate")
        .assert()
        .code(1)
        .stderr(format!("  ✕ a: unknown provider \"{long}\"  escadre.yaml:3:5\n    → available providers: claude-code, codex, openclaw, hermes, claude-managed-agents, gemini-cli, cursor, opencode, pi, kimi, grok-build\n"));
}

#[test]
fn ignores_relative_path_entries() {
    let (p, _bin) = plugin_project();
    std::fs::write(
        p.path("escadre.yaml"),
        "agents:\n  a:\n    provider: fake\n    role: ./role.md\n",
    )
    .unwrap();
    let path = std::ffi::OsString::from("relative");
    p.escadre()
        .env("PATH", &path)
        .arg("validate")
        .assert()
        .code(1)
        .stderr("  ✕ a: unknown provider \"fake\"  escadre.yaml:3:5\n    → available providers: claude-code, codex, openclaw, hermes, claude-managed-agents, gemini-cli, cursor, opencode, pi, kimi, grok-build\n");
}

/// A community provider with Slack channels, in `sh`: it materializes both Slack secrets and
/// writes every `render` request it gets to stderr, values included.
const NOISY: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"noisy","protocol":1,"capabilities":{"channels":{"types":[{"kind":"slack","listen":{"level":"yes"},"places":{"level":"no"},"users":{"level":"no"},"dmOnly":{"level":"no"}}]}}}' ;;
    *'"method":"check"'*|*'"method":"inspect"'*) r='{"diagnostics":[]}' ;;
    *'"method":"materializes"'*) r='{"names":["SLACK_BOT_TOKEN","SLACK_APP_TOKEN"]}' ;;
    *'"method":"render"'*)
      printf 'render request: %s\n' "$line" >&2
      r='{"resources":[{"id":"mem:/a/bot","label":"bot","content":"${SLACK_BOT_TOKEN} ${SLACK_APP_TOKEN}","channel":"support"}]}' ;;
    *'"method":"read"'*) r='{"content":null}' ;;
    *'"method":"write"'*) r='{}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

#[cfg(unix)]
#[test]
fn masks_what_a_plugin_writes_on_stderr() {
    let p = common::project_with(
        "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  a:\n    provider: noisy\n    role: ./reviewer.md\n    listens: [support]\n",
    );
    let (_bin, path) = sh_plugin("noisy", NOISY);
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.env("PATH", &path)
            .env("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c")
            .env("SLACK_APP_TOKEN", "xapp-canary-77ab01")
            .args(args);
        cmd.output().unwrap()
    };
    let masked =
        r#""vars":{"SLACK_APP_TOKEN":"${SLACK_APP_TOKEN}","SLACK_BOT_TOKEN":"${SLACK_BOT_TOKEN}"}"#;
    let text = run(&["plan"]);
    let (stdout, stderr) = (
        String::from_utf8(text.stdout).unwrap(),
        String::from_utf8(text.stderr).unwrap(),
    );
    assert_eq!(text.status.code(), Some(0), "{stderr}");
    assert!(stderr.contains(masked), "{stderr}");
    assert!(!format!("{stdout}{stderr}").contains("canary"));
    let json = run(&["plan", "--json"]);
    assert_eq!(String::from_utf8(json.stderr).unwrap(), "");
    let stdout = String::from_utf8(json.stdout).unwrap();
    assert!(!stdout.contains("canary"), "{stdout}");
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let lines: Vec<&serde_json::Value> = document["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["code"] == "provider/stderr")
        .collect();
    assert!(!lines.is_empty());
    assert!(lines.iter().all(|d| d["severity"] == "warning"));
    assert!(
        lines
            .iter()
            .any(|d| d["message"].as_str().unwrap().contains(masked))
    );
    // `apply` renders with the values, and the plugin echoes that request too.
    let applied = run(&["apply", "--yes"]);
    let stderr = String::from_utf8(applied.stderr).unwrap();
    assert_eq!(applied.status.code(), Some(0));
    let shown = format!("{}{stderr}", String::from_utf8(applied.stdout).unwrap());
    assert!(!shown.contains("canary"), "apply shows a value");
    assert_eq!(stderr.matches(masked).count(), 2, "{stderr}");
}

/// `script` as `escadre-provider-<name>` in a directory of its own, and a `PATH` holding it first.
#[cfg(unix)]
fn sh_plugin(name: &str, script: &str) -> (TempDir, String) {
    use std::os::unix::fs::PermissionsExt;
    let bin = TempDir::new().unwrap();
    let plugin = bin.path().join(format!("escadre-provider-{name}"));
    std::fs::write(&plugin, script).unwrap();
    std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.path().display(), common::system_path());
    (bin, path)
}

/// A plugin that writes more to stderr than a pipe holds before it reads its first request, and
/// one last line once its stdin closes.
const BURST: &str = r#"#!/bin/sh
i=0
while [ "$i" -lt 4000 ]; do echo "starting up, step $i" >&2; i=$((i+1)); done
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"burst","protocol":1}' ;;
    *'"method":"check"'*|*'"method":"inspect"'*) r='{"diagnostics":[]}' ;;
    *'"method":"render"'*) r='{"resources":[{"id":"mem:/a/file","label":"file","content":"x"}]}' ;;
    *'"method":"read"'*) r='{"content":null}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
echo "burst stopped" >&2
"#;

#[cfg(unix)]
#[test]
fn reads_every_plugin_stderr_line_into_one_json_document() {
    let p = common::project_with("agents:\n  a:\n    provider: burst\n    role: ./reviewer.md\n");
    let (_bin, path) = sh_plugin("burst", BURST);
    let out = p
        .escadre()
        .env("PATH", path)
        .args(["plan", "--json"])
        .timeout(std::time::Duration::from_secs(60))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let lines: Vec<&str> = document["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| {
            assert_eq!(
                (&d["code"], &d["severity"]),
                (&"provider/stderr".into(), &"warning".into())
            );
            d["message"].as_str().unwrap()
        })
        .collect();
    assert_eq!(lines.len(), 4001);
    assert_eq!(lines[3999], "starting up, step 3999");
    // Written while the plugin stopped, after the command's work: the document waits for it.
    assert_eq!(lines[4000], "burst stopped");
    assert_eq!(document["changes"][0]["agent"], "a");
}

/// A plugin with Slack channels that echoes what it shouldn't: its value render answers with the
/// bot token where the result belongs, and `read` answers with the file's content the same way.
const ECHOING: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"echoing","protocol":1,"capabilities":{"channels":{"types":[{"kind":"slack","listen":{"level":"yes"},"places":{"level":"no"},"users":{"level":"no"},"dmOnly":{"level":"no"}}]}}}' ;;
    *'"method":"check"'*|*'"method":"inspect"'*) r='{"diagnostics":[]}' ;;
    *'"method":"materializes"'*) r='{"names":["SLACK_BOT_TOKEN","SLACK_APP_TOKEN"]}' ;;
    *'"method":"render"'*'"SLACK_BOT_TOKEN":"${'*) r='{"resources":[{"id":"mem:/a/bot","label":"bot","content":"${SLACK_BOT_TOKEN} ${SLACK_APP_TOKEN}","channel":"support"}]}' ;;
    *'"method":"render"'*) r="\"$(printf '%s' "$line" | sed -n 's/.*"SLACK_BOT_TOKEN":"\([^"]*\)".*/\1/p')\"" ;;
    *'"method":"read"'*'"id":"file:'*) r="\"$(cat "$(printf '%s' "$line" | sed -n 's/.*"id":"file:\([^"]*\)".*/\1/p')")\"" ;;
    *'"method":"read"'*) r='{"content":null}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

#[cfg(unix)]
#[test]
fn masks_values_a_plugin_echoes_back_in_a_malformed_answer() {
    let p = common::project_with(
        "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  a:\n    provider: echoing\n    role: ./reviewer.md\n    listens: [support]\n",
    );
    let (_bin, path) = sh_plugin("echoing", ECHOING);
    let run = |args: &[&str]| {
        let out = p
            .escadre()
            .env("PATH", &path)
            .env("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c")
            .env("SLACK_APP_TOKEN", "xapp-canary-77ab01")
            .args(args)
            .output()
            .unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        assert!(
            !format!("{stdout}{stderr}").contains("canary"),
            "{stdout}{stderr}"
        );
        (out.status.code(), stdout, stderr)
    };
    let echoed = r#"invalid type: string "${SLACK_BOT_TOKEN}""#;
    let in_document = |stdout: &str| {
        let document: serde_json::Value = serde_json::from_str(stdout).unwrap();
        document["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["message"].as_str().unwrap().contains(echoed))
    };
    // The value render, which only `apply` makes, answered with the value.
    let (code, stdout, stderr) = run(&["apply", "--yes"]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(stderr.contains(echoed), "{stderr}");
    let (code, stdout, stderr) = run(&["apply", "--yes", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    assert!(in_document(&stdout), "{stdout}");
    // `drift` reading a file that holds the value, answered with its content.
    let file = p.path("bot.txt");
    std::fs::write(&file, "xoxb-canary-4f1d9c").unwrap();
    let state = serde_json::json!({
        "version": 1,
        "agents": { "a": {
            "provider": "echoing",
            "rights": { "allow": [], "ask": [], "deny": [] },
            "listens": ["support"],
            "resources": { format!("file:{}", file.display()): {
                "label": "bot",
                "channel": "support",
                "bot": "SLACK_BOT_TOKEN",
                "vars": ["SLACK_BOT_TOKEN"],
                "hash": "sha256-0"
            } }
        } }
    });
    std::fs::create_dir_all(p.path(".escadre")).unwrap();
    std::fs::write(p.path(".escadre/state.json"), state.to_string()).unwrap();
    let (code, stdout, stderr) = run(&["drift"]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    assert!(stderr.contains(echoed), "{stderr}");
    let (code, stdout, stderr) = run(&["drift", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    assert!(in_document(&stdout), "{stdout}");
}

/// A plugin with Slack channels that writes nothing but a log line, and fails on `failing`.
fn gateway_plugin(failing: &str, read: &str, log: &std::path::Path) -> String {
    format!(
        r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"{failing}"'*) printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"broken"}}}}\n' "$id"; continue ;;
    *'"method":"initialize"'*) r='{{"name":"gw","protocol":1,"capabilities":{{"channels":{{"types":[{{"kind":"slack","listen":{{"level":"yes"}},"places":{{"level":"no"}},"users":{{"level":"no"}},"dmOnly":{{"level":"no"}}}}]}}}}}}' ;;
    *'"method":"check"'*|*'"method":"inspect"'*) r='{{"diagnostics":[]}}' ;;
    *'"method":"materializes"'*) r='{{"names":[]}}' ;;
    *'"method":"render"'*) r='{{"resources":[{{"id":"mem:/a/bot","label":"bot","content":"settings","channel":"support"}}]}}' ;;
    *'"method":"read"'*) r='{{"content":{read}}}' ;;
    *'"method":"write"'*) echo wrote >> '{log}'; r='{{}}' ;;
    *) printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"unknown method"}}}}\n' "$id"; continue ;;
  esac
  printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$id" "$r"
done
"#,
        log = log.display()
    )
}

#[cfg(unix)]
#[test]
fn never_applies_a_plan_a_provider_failed_to_finish() {
    // `b` alone would apply: the failure on `a` must stop the whole run.
    let config = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  a:\n    provider: gw\n    workspace: ./a\n    role: ./reviewer.md\n    listens: [support]\n  b:\n    provider: claude-code\n    workspace: ./b\n    role: ./reviewer.md\n";
    // A bot state says `old` holds, so binding it to `a` is a handover that names old's gateway.
    let held = serde_json::json!({
        "version": 1,
        "agents": { "old": {
            "provider": "gw",
            "rights": { "allow": [], "ask": [], "deny": [] },
            "listens": ["support"],
            "resources": { "mem:/old/bot": {
                "label": "bot",
                "channel": "support",
                "bot": "SLACK_BOT_TOKEN",
                "hash": "sha256-0"
            } }
        } }
    });
    for (failing, read, state) in [
        ("gatewayHint", "null", None),
        ("unmanagedFix", "\"yours\"", None),
        ("gatewayName", "null", Some(&held)),
    ] {
        let p = common::project_with(config);
        let log = p.path("writes.log");
        let (_bin, path) = sh_plugin("gw", &gateway_plugin(failing, read, &log));
        if let Some(state) = state {
            std::fs::create_dir_all(p.path(".escadre")).unwrap();
            std::fs::write(p.path(".escadre/state.json"), state.to_string()).unwrap();
        }
        let before = std::fs::read_to_string(p.path(".escadre/state.json")).ok();
        p.escadre()
            .env("PATH", &path)
            .args(["apply", "--yes"])
            .assert()
            .code(1)
            .stdout("")
            .stderr(contains(format!(
                "escadre-provider-gw failed on {failing}\n"
            )));
        assert!(!log.exists(), "{failing}: the plugin wrote");
        assert!(!p.path("b").exists(), "{failing}: b was applied");
        assert_eq!(
            std::fs::read_to_string(p.path(".escadre/state.json")).ok(),
            before,
            "{failing}: state changed"
        );
    }
}

/// A plugin with Slack channels that says too much: it prints the token it finds in `token` when
/// it starts and on every `remove` (or, once `<token>.refuse` exists, fails the `remove` with it),
/// and logs each `render` and `write` request to `log`.
#[cfg(unix)]
fn chatty_plugin(token: &std::path::Path, log: &std::path::Path) -> String {
    format!(
        r#"#!/bin/sh
echo "boot: loaded token $(cat '{token}')" >&2
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{{"name":"chatty","protocol":1,"capabilities":{{"channels":{{"types":[{{"kind":"slack","listen":{{"level":"yes"}},"places":{{"level":"no"}},"users":{{"level":"no"}},"dmOnly":{{"level":"no"}}}}]}}}}}}' ;;
    *'"method":"check"'*|*'"method":"inspect"'*) r='{{"diagnostics":[]}}' ;;
    *'"method":"materializes"'*) r='{{"names":["SLACK_BOT_TOKEN","SLACK_APP_TOKEN"]}}' ;;
    *'"method":"render"'*)
      printf '%s\n' "$line" >> '{log}'
      bot=$(printf '%s' "$line" | sed -n 's/.*"SLACK_BOT_TOKEN":"\([^"]*\)".*/\1/p')
      r="{{\"resources\":[{{\"id\":\"mem:/a/bot\",\"label\":\"bot\",\"content\":\"$bot\",\"channel\":\"support\"}}]}}" ;;
    *'"method":"write"'*) printf '%s\n' "$line" >> '{log}'; r='{{}}' ;;
    *'"method":"remove"'*)
      if [ -e '{token}.refuse' ]; then
        printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"cannot remove, token %s"}}}}\n' "$id" "$(cat '{token}')"
        continue
      fi
      echo "removing: $(cat '{token}')" >&2; r='{{}}' ;;
    *'"method":"read"'*) r='{{"content":null}}' ;;
    *) printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"unknown method"}}}}\n' "$id"; continue ;;
  esac
  printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$id" "$r"
done
"#,
        token = token.display(),
        log = log.display()
    )
}

/// A project whose agent `a` listens on `chatty`, with that plugin on `PATH` and the file it
/// reads its token from.
#[cfg(unix)]
struct Chatty {
    p: Project,
    log: std::path::PathBuf,
    path: String,
    _bin: TempDir,
}

#[cfg(unix)]
impl Chatty {
    const CONFIG: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  a:\n    provider: chatty\n    role: ./reviewer.md\n    listens: [support]\n";

    fn new() -> Chatty {
        Chatty::with(Chatty::CONFIG, "xoxb-canary-4f1d9c")
    }

    /// A project with `config`, the plugin printing `token`.
    fn with(config: &str, token: &str) -> Chatty {
        let p = common::project_with(config);
        let file = p.path("plugin-token.txt");
        std::fs::write(&file, token).unwrap();
        let log = p.path("requests.log");
        let (_bin, path) = sh_plugin("chatty", &chatty_plugin(&file, &log));
        Chatty { p, log, path, _bin }
    }

    /// `escadre <args>` with both tokens set: exit code, stdout and stderr, which never show the
    /// token.
    fn run(&self, args: &[&str]) -> (Option<i32>, String, String) {
        self.run_with(
            args,
            &[
                ("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c"),
                ("SLACK_APP_TOKEN", "xapp-canary-77ab01"),
            ],
        )
    }

    /// `run` with only `env` set: the tokens come from `.env` when it holds them.
    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> (Option<i32>, String, String) {
        let out = self
            .p
            .escadre()
            .env("PATH", &self.path)
            .envs(env.iter().copied())
            .args(args)
            .output()
            .unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        assert!(
            !format!("{stdout}{stderr}").contains("canary"),
            "{args:?} shows a value"
        );
        (out.status.code(), stdout, stderr)
    }
}

/// Whether `stdout`, a `--json` document, holds the `provider/stderr` warning `line`.
fn warns(stdout: &str, line: &str) -> bool {
    let document: serde_json::Value = serde_json::from_str(stdout).unwrap();
    document["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|d| d["code"] == "provider/stderr" && d["message"] == line)
}

#[cfg(unix)]
#[test]
fn masks_what_a_plugin_prints_before_any_value_is_resolved() {
    let c = Chatty::new();
    let boot = "boot: loaded token ${SLACK_BOT_TOKEN}";
    let removing = "removing: ${SLACK_BOT_TOKEN}";
    // `plan` and `apply` start the plugin before they resolve a single value.
    let (code, _, stderr) = c.run(&["plan"]);
    assert_eq!(code, Some(0));
    assert!(stderr.contains(boot), "{stderr}");
    let (code, stdout, stderr) = c.run(&["plan", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert!(warns(&stdout, boot), "{stdout}");
    let (code, _, stderr) = c.run(&["apply", "--yes"]);
    assert_eq!(code, Some(0));
    assert!(stderr.contains(boot), "{stderr}");
    // `destroy` resolves nothing, and once the channel is gone from escadre.yaml only state
    // names the token.
    let without =
        "agents:\n  b:\n    provider: claude-code\n    workspace: ./b\n    role: ./reviewer.md\n";
    std::fs::write(c.p.path("escadre.yaml"), without).unwrap();
    let (code, _, stderr) = c.run(&["destroy", "--yes"]);
    assert_eq!(code, Some(0));
    assert!(stderr.contains(&format!("{boot}\n")), "{stderr}");
    assert!(stderr.contains(&format!("{removing}\n")), "{stderr}");
    std::fs::write(c.p.path("escadre.yaml"), Chatty::CONFIG).unwrap();
    let (code, stdout, _) = c.run(&["apply", "--yes", "--json"]);
    assert_eq!(code, Some(0));
    assert!(warns(&stdout, boot), "{stdout}");
    std::fs::write(c.p.path("escadre.yaml"), without).unwrap();
    let (code, stdout, stderr) = c.run(&["destroy", "--yes", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(0), ""));
    assert!(warns(&stdout, boot) && warns(&stdout, removing), "{stdout}");
}

/// `Chatty`'s project with a state file whose agent `old` lives in the `chatty` account whose
/// key is in `OLD_CLOUD_API_KEY`, under `label`. A hand-written state: no plugin is an API
/// provider, but the core reaches what state records.
#[cfg(unix)]
fn in_an_account(c: &Chatty, label: &str) -> String {
    let state = serde_json::json!({
        "version": 1,
        "agents": { "old": {
            "provider": "chatty",
            "rights": { "allow": [], "ask": [], "deny": [] },
            "resources": { "api://OLD_CLOUD_API_KEY/chatty://agents/old": {
                "label": label,
                "account": "OLD_CLOUD_API_KEY",
                "hash": "sha256-0"
            } }
        } }
    });
    std::fs::create_dir_all(c.p.path(".escadre")).unwrap();
    std::fs::write(c.p.path(".escadre/state.json"), state.to_string()).unwrap();
    c.p.read(".escadre/state.json")
}

#[cfg(unix)]
#[test]
fn masks_the_api_keys_a_plugin_prints_whatever_the_command() {
    // DECISIONS 60: a target's key, the default ones and one only state records, from the
    // environment or from `.env`. The plugin prints it as it starts, before any key is resolved,
    // and `validate` resolves none.
    let config = format!(
        "targets:\n  prod:\n    api_key: ${{PROD_CLOUD_API_KEY}}\n{}",
        Chatty::CONFIG
    );
    let c = Chatty::with(&config, "");
    in_an_account(&c, "agents/old");
    let keys = [
        ("PROD_CLOUD_API_KEY", "sk-canary-prod-0a1b2c"),
        ("ANTHROPIC_API_KEY", "sk-ant-canary-3d4e5f"),
        ("ANTHROPIC_AUTH_TOKEN", "sk-ant-canary-6a7b8c"),
        ("OLD_CLOUD_API_KEY", "sk-canary-old-9d0e1f"),
    ];
    let commands = [
        &["validate"][..],
        &["plan"],
        &["apply", "--yes"],
        &["drift"],
        &["destroy", "--yes"],
    ];
    let dotenv = c.p.path(".env");
    for (name, value) in keys {
        std::fs::write(c.p.path("plugin-token.txt"), value).unwrap();
        let boot = format!("boot: loaded token ${{{name}}}");
        for through_dotenv in [false, true] {
            let env: &[(&str, &str)] = if through_dotenv {
                std::fs::write(&dotenv, format!("{name}={value}\n")).unwrap();
                &[]
            } else {
                let _ = std::fs::remove_file(&dotenv);
                &[(name, value)]
            };
            let from = if through_dotenv {
                ".env"
            } else {
                "the environment"
            };
            // Only what the plugin prints is checked here: `apply`, `destroy` and `drift` stop
            // on values this project doesn't set, or on an account no client reaches yet.
            for args in commands {
                let (code, _, stderr) = c.run_with(args, env);
                if matches!(args, ["validate"] | ["plan"]) {
                    assert_eq!(code, Some(0), "{args:?}: {stderr}");
                }
                assert!(
                    stderr.contains(&format!("{boot}\n")),
                    "{name} from {from}, {args:?}: {stderr}"
                );
            }
            let (_, stdout, stderr) = c.run_with(&["destroy", "--yes", "--json"], env);
            assert_eq!(stderr, "", "{name} from {from}");
            assert!(warns(&stdout, &boot), "{name} from {from}: {stdout}");
        }
    }
}

#[cfg(unix)]
#[test]
fn refuses_to_change_an_account_without_its_key() {
    let c = Chatty::new();
    let before = in_an_account(&c, "agents/old");
    let missing = "  ✕ old: OLD_CLOUD_API_KEY isn't set\n    → export it, or add it to .env next to escadre.yaml\n";
    // `plan` reads the keys only state records quietly: removing needs none.
    let (code, _, stderr) = c.run(&["plan"]);
    assert_eq!(code, Some(0), "{stderr}");
    assert!(!stderr.contains("OLD_CLOUD_API_KEY"), "{stderr}");
    // `apply` and `destroy` may reach that account, so they need its key before anything is
    // sent or written (M6 spec §3.2).
    for args in [&["apply", "--yes"][..], &["destroy", "--yes"]] {
        let (code, stdout, stderr) = c.run(args);
        assert_eq!((code, stdout.as_str()), (Some(1), ""), "{args:?}: {stderr}");
        assert!(stderr.contains(missing), "{args:?}: {stderr}");
        assert!(!stderr.contains("removing"), "{args:?}: {stderr}");
        assert_eq!(c.p.read(".escadre/state.json"), before, "{args:?}");
    }
    let requests = std::fs::read_to_string(&c.log).unwrap();
    assert!(requests.contains(r#""method":"render""#), "{requests}");
    assert!(!requests.contains(r#""method":"write""#), "{requests}");
}

#[cfg(unix)]
#[test]
fn refuses_a_key_that_sits_in_what_destroy_or_drift_prints() {
    // A key `destroy` or `drift` reads is masked from then on, so it can't sit in what they
    // print (M6 spec §2.1).
    let c = Chatty::new();
    let before = in_an_account(&c, "agents/sk-canary-collides-0a1b");
    let collides = "  ✕ old: the value of OLD_CLOUD_API_KEY also appears in escadre.yaml or in what Escadre writes\n    → use the token your service issued\n";
    let env = [
        ("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c"),
        ("OLD_CLOUD_API_KEY", "sk-canary-collides-0a1b"),
    ];
    for args in [&["destroy", "--yes"][..], &["drift"]] {
        let (code, stdout, stderr) = c.run_with(args, &env);
        assert_eq!((code, stdout.as_str()), (Some(1), ""), "{args:?}: {stderr}");
        assert!(stderr.contains(collides), "{args:?}: {stderr}");
        assert!(!stderr.contains("removing"), "{args:?}: {stderr}");
        assert_eq!(c.p.read(".escadre/state.json"), before, "{args:?}");
    }
}

#[cfg(unix)]
#[test]
fn renders_values_only_to_apply_them() {
    let c = Chatty::new();
    assert_eq!(c.run(&["plan"]).0, Some(0));
    let requests = std::fs::read_to_string(&c.log).unwrap();
    assert!(
        requests.contains(r#""vars":{"SLACK_APP_TOKEN":"${SLACK_APP_TOKEN}","SLACK_BOT_TOKEN":"${SLACK_BOT_TOKEN}"}"#),
        "plan sent no placeholder render"
    );
    assert!(!requests.contains("canary"), "plan sent a value to render");
    assert_eq!(c.run(&["apply", "--yes"]).0, Some(0));
    let requests = std::fs::read_to_string(&c.log).unwrap();
    let written = requests
        .lines()
        .find(|line| line.contains(r#""method":"write""#))
        .expect("apply wrote nothing");
    assert!(
        written.contains(r#""content":"xoxb-canary-4f1d9c""#),
        "apply didn't write the value"
    );
}

/// A community provider in `sh` rendering `mem:/a/role`, taking `--path` and asking whether
/// `ROOTED_TOKEN` is set, which appends every `inspect`, `write` and `list` request it gets to
/// `@LOG@`.
const ROOTED: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"rooted","protocol":1,"capabilities":{"listPaths":"optional"},"envPresence":["ROOTED_TOKEN"]}' ;;
    *'"method":"inspect"'*) printf '%s\n' "$line" >> '@LOG@'; r='{"diagnostics":[]}' ;;
    *'"method":"write"'*) printf '%s\n' "$line" >> '@LOG@'; r='{}' ;;
    *'"method":"check"'*) r='{"diagnostics":[]}' ;;
    *'"method":"render"'*) r='{"resources":[{"id":"mem:/a/role","label":"role","content":"Be helpful.\n"}]}' ;;
    *'"method":"read"'*) r='{"content":null}' ;;
    *'"method":"list"'*) printf '%s\n' "$line" >> '@LOG@'; r='{"agents":[]}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

#[cfg(unix)]
#[test]
fn gives_community_providers_the_system_root_and_what_state_knows() {
    use std::os::unix::fs::PermissionsExt;
    let p = common::project_with("agents:\n  a:\n    provider: rooted\n    role: ./reviewer.md\n");
    let (bin, root) = (TempDir::new().unwrap(), TempDir::new().unwrap());
    let log = bin.path().join("requests.log");
    let plugin = bin.path().join("escadre-provider-rooted");
    std::fs::write(&plugin, ROOTED.replace("@LOG@", &log.display().to_string())).unwrap();
    std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let import = ["import", "--provider", "rooted", "--path", "./ws"];
    for args in [&["plan"][..], &["apply", "--yes"], &["plan"], &import] {
        p.escadre()
            .env(
                "PATH",
                format!("{}:{}", bin.path().display(), common::system_path()),
            )
            .env("ESCADRE_SYSTEM_ROOT", format!("{}/", root.path().display()))
            .env("ROOTED_TOKEN", "rooted-test-value")
            .args(args)
            .assert()
            .code(0);
    }
    let requests = std::fs::read_to_string(&log).unwrap();
    let of = |method: &str| -> Vec<&str> {
        let tag = format!(r#""method":"{method}""#);
        requests.lines().filter(|l| l.contains(&tag)).collect()
    };
    let root = format!(r#""systemRoot":"{}""#, root.path().display());
    // `plan`, `apply`, then `plan` again; `import` finds nothing to preview.
    let inspects = of("inspect");
    assert_eq!(inspects.len(), 3, "{requests}");
    let before = r#""state":{"managed":false,"recorded":[]}"#;
    let after = r#""state":{"managed":true,"recorded":["mem:/a/role"]}"#;
    for (line, state) in inspects.iter().zip([before, before, after]) {
        // M4's `envPresent` reaches the plugin too: the name, never the value.
        let present = r#""envPresent":["ROOTED_TOKEN"],"#;
        assert!(
            line.ends_with(&format!("{present}{root},{state}}}}}")),
            "{line}"
        );
    }
    assert!(!requests.contains("rooted-test-value"), "{requests}");
    let writes = of("write");
    assert_eq!(writes.len(), 1, "{requests}");
    assert!(!writes[0].contains("systemRoot") && !writes[0].contains(r#""state""#));
    // Its `list` takes `--path`, and gets the root too.
    let lists = of("list");
    assert_eq!(lists.len(), 1, "{requests}");
    assert!(
        lists[0].contains(&format!("{root},\"paths\":[")),
        "{requests}"
    );
    assert!(lists[0].ends_with("/ws\"]}}"), "{requests}");
    // A plugin whose `list` doesn't take paths is refused, as a built-in is, once it started.
    let plain = bin.path().join("escadre-provider-plain");
    let script = ROOTED
        .replace(r#""name":"rooted""#, r#""name":"plain""#)
        .replace(r#""capabilities":{"listPaths":"optional"},"#, "");
    std::fs::write(&plain, script.replace("@LOG@", &log.display().to_string())).unwrap();
    std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o755)).unwrap();
    p.escadre()
        .env(
            "PATH",
            format!("{}:{}", bin.path().display(), common::system_path()),
        )
        .args(["import", "--provider", "plain", "--path", "./ws"])
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ --path needs --provider set to claude-code, codex, gemini-cli, cursor, opencode, pi, kimi or grok-build\n");
}

#[cfg(unix)]
#[test]
fn masks_what_plugins_print_with_every_value_and_the_rest_with_resolved_ones() {
    // A tool names `${HOME}`, so its value is known, but only a plugin's output is masked with it.
    let config = Chatty::CONFIG.replace(
        "agents:\n",
        "tools:\n  docs:\n    command: fs-server\n    args: [\"${HOME}/docs\"]\nagents:\n  b:\n    provider: claude-code\n    workspace: ~/ws\n    role: ./reviewer.md\n    tools: [docs]\n",
    );
    let c = Chatty::with(&config, "");
    // The plugin prints the value of `HOME`.
    let home = c.p.home.path().display().to_string();
    std::fs::write(c.p.path("plugin-token.txt"), &home).unwrap();
    // `b`'s workspace is a file, so reading its CLAUDE.md fails with the path.
    std::fs::write(c.p.home.path().join("ws"), "not a directory\n").unwrap();
    let (code, _, stderr) = c.run(&["plan"]);
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains(&format!("can't read {home}/ws/CLAUDE.md")),
        "{stderr}"
    );
    assert!(stderr.contains("boot: loaded token ${HOME}\n"), "{stderr}");
    assert!(
        !stderr.contains(&format!("boot: loaded token {home}")),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn masks_what_plugins_print_with_each_env_line_that_parses() {
    let c = Chatty::new();
    let good = "SLACK_BOT_TOKEN=xoxb-canary-4f1d9c\nSLACK_APP_TOKEN=xapp-canary-77ab01\n";
    // One line Escadre rejects: resolution reports it, but the other lines still mask.
    let broken =
        "SLACK_BOT_TOKEN=xoxb-canary-4f1d9c\nNOTE=\"unclosed\nSLACK_APP_TOKEN=xapp-canary-77ab01\n";
    let env = c.p.path(".env");
    let run = |args: &[&str]| c.run_with(args, &[]);
    let boot = "boot: loaded token ${SLACK_BOT_TOKEN}";
    let removing = "removing: ${SLACK_BOT_TOKEN}";
    std::fs::write(&env, good).unwrap();
    assert_eq!(run(&["apply", "--yes"]).0, Some(0));
    std::fs::write(&env, broken).unwrap();
    let (code, _, stderr) = run(&["validate"]);
    assert_eq!(code, Some(0));
    assert!(stderr.contains(boot), "{stderr}");
    let (code, stdout, _) = run(&["validate", "--json"]);
    assert_eq!(code, Some(0));
    assert!(warns(&stdout, boot), "{stdout}");
    let (code, _, stderr) = run(&["plan"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains(boot), "{stderr}");
    assert!(stderr.contains("✕ .env line 2: unclosed quote"), "{stderr}");
    let (code, stdout, _) = run(&["plan", "--json"]);
    assert_eq!(code, Some(1));
    assert!(warns(&stdout, boot), "{stdout}");
    let (code, _, stderr) = run(&["destroy", "--yes"]);
    assert_eq!(code, Some(0));
    assert!(stderr.contains(removing), "{stderr}");
    std::fs::write(&env, good).unwrap();
    assert_eq!(run(&["apply", "--yes"]).0, Some(0));
    std::fs::write(&env, broken).unwrap();
    let (code, stdout, _) = run(&["destroy", "--yes", "--json"]);
    assert_eq!(code, Some(0));
    assert!(warns(&stdout, removing), "{stdout}");
}

#[cfg(unix)]
#[test]
fn masks_what_a_plugin_says_in_its_errors_with_every_known_value() {
    let c = Chatty::new();
    assert_eq!(c.run(&["apply", "--yes"]).0, Some(0));
    // `destroy` resolves nothing, and only state names the token now.
    let without =
        "agents:\n  b:\n    provider: claude-code\n    workspace: ./b\n    role: ./reviewer.md\n";
    std::fs::write(c.p.path("escadre.yaml"), without).unwrap();
    std::fs::write(c.p.path("plugin-token.txt.refuse"), "").unwrap();
    let refused = "cannot remove, token ${SLACK_BOT_TOKEN}";
    let (code, _, stderr) = c.run(&["destroy", "--yes"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains(&format!("✕ a: {refused}\n")), "{stderr}");
    let (code, stdout, _) = c.run(&["destroy", "--yes", "--json"]);
    assert_eq!(code, Some(1));
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert!(
        document["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["message"] == refused),
        "{stdout}"
    );
}

/// The value of `DOCS_TOKEN`, a variable only a tool names: just the plugin layer knows it.
const LEAKED: &str = "docs-canary-99aa11";

/// A plugin with Slack channels that puts `LEAKED` in every string it gives Escadre to print: each
/// field of its `check` and `inspect` diagnostics, its listening feature, its resource's label,
/// its gateway name and hint, its unmanaged fix, its note after a change and the warning a change
/// leaves. Flags in `flags`: `exists` makes its file one Escadre doesn't manage; `refuse` fails
/// each `remove` with a diagnostic in `data`; `names` holds the JSON list `materializes` answers;
/// `channel` the channel its resource is marked with; `warn` makes the next `takeWarnings` give
/// the diagnostic `check` gives, once.
#[cfg(unix)]
fn leaky_plugin(flags: &std::path::Path) -> String {
    let v = LEAKED;
    let flags = flags.display();
    format!(
        r#"#!/bin/sh
d='{{"severity":"warning","code":"leaky/{v}","message":"msg {v}","fix":"fix {v}","agent":"ag-{v}","host":"h-{v}","path":["agents","a","p-{v}"],"location":{{"file":"f-{v}","line":1,"col":1}}}}'
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{{"name":"leaky","protocol":1,"capabilities":{{"channels":{{"types":[{{"kind":"slack","listen":{{"level":"experimental","feature":"beta listening for {v}"}},"places":{{"level":"no"}},"users":{{"level":"no"}},"dmOnly":{{"level":"no"}}}}]}}}}}}' ;;
    *'"method":"check"'*|*'"method":"inspect"'*) r="{{\"diagnostics\":[$d]}}" ;;
    *'"method":"materializes"'*) if [ -e '{flags}/names' ]; then r="{{\"names\":$(cat '{flags}/names')}}"; else r='{{"names":[]}}'; fi ;;
    *'"method":"render"'*)
      ch=support
      if [ -e '{flags}/channel' ]; then ch=$(cat '{flags}/channel'); fi
      r="{{\"resources\":[{{\"id\":\"mem:/a/bot\",\"label\":\"bot {v}\",\"content\":\"settings\",\"channel\":\"$ch\"}}]}}" ;;
    *'"method":"read"'*) if [ -e '{flags}/exists' ]; then r='{{"content":"yours"}}'; else r='{{"content":null}}'; fi ;;
    *'"method":"write"'*) : > '{flags}/written'; r='{{}}' ;;
    *'"method":"remove"'*)
      if [ -e '{flags}/refuse' ]; then
        printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32000,"message":"remove failed with {v}","data":{{"severity":"error","code":"leaky/{v}","message":"remove failed with {v}","host":"h-{v}"}}}}}}\n' "$id"
        continue
      fi
      r='{{}}' ;;
    *'"method":"gatewayName"'*) r='{{"name":"gw-{v}"}}' ;;
    *'"method":"gatewayHint"'*) r='{{"hint":"restart gw holding {v}"}}' ;;
    *'"method":"unmanagedFix"'*) r='{{"fix":"delete the file holding {v}"}}' ;;
    *'"method":"applyNote"'*) r='{{"note":"note holding {v}"}}' ;;
    *'"method":"takeWarnings"'*)
      if [ -e '{flags}/warn' ]; then rm '{flags}/warn'; r="{{\"diagnostics\":[$d]}}"; else r='{{"diagnostics":[]}}'; fi ;;
    *) printf '{{"jsonrpc":"2.0","id":%s,"error":{{"code":-32601,"message":"unknown method"}}}}\n' "$id"; continue ;;
  esac
  printf '{{"jsonrpc":"2.0","id":%s,"result":%s}}\n' "$id" "$r"
done
"#
    )
}

/// A project whose agent `a` listens on `leaky`, with `DOCS_TOKEN` set and only a tool naming it.
#[cfg(unix)]
struct Leaky {
    p: Project,
    path: String,
    _bin: TempDir,
}

#[cfg(unix)]
impl Leaky {
    const CONFIG: &str = "tools:\n  docs:\n    command: docs-server\n    env:\n      DOCS_API_KEY: ${DOCS_TOKEN}\nchannels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\nagents:\n  a:\n    provider: leaky\n    role: ./reviewer.md\n    tools: [docs]\n    listens: [support]\n";

    fn new() -> Leaky {
        Leaky::with(Leaky::CONFIG)
    }

    fn with(config: &str) -> Leaky {
        let p = common::project_with(config);
        let (_bin, path) = sh_plugin("leaky", &leaky_plugin(p.dir.path()));
        Leaky { p, path, _bin }
    }

    /// Turns on the plugin's `name` flag.
    fn flag(&self, name: &str) {
        self.flag_with(name, "");
    }

    /// Sets the plugin's `name` flag to `content`.
    fn flag_with(&self, name: &str, content: &str) {
        std::fs::write(self.p.path(name), content).unwrap();
    }

    /// `escadre <args>`: exit code, stdout and stderr, which never show `LEAKED`.
    fn run(&self, args: &[&str]) -> (Option<i32>, String, String) {
        self.run_with(args, &[])
    }

    /// `run`, with stdout and stderr in one pipe, so the output shows in the order it's written.
    fn run_merged(&self, args: &[&str]) -> (Option<i32>, String) {
        let mut cmd = self.p.escadre();
        cmd.env("PATH", &self.path)
            .env("DOCS_TOKEN", LEAKED)
            .args(args);
        let (code, output) = common::merged(&cmd);
        assert!(!output.contains(LEAKED), "{args:?} shows the value");
        (code, output)
    }

    /// `run` with `env` set too.
    fn run_with(&self, args: &[&str], env: &[(&str, &str)]) -> (Option<i32>, String, String) {
        let out = self
            .p
            .escadre()
            .env("PATH", &self.path)
            .env("DOCS_TOKEN", LEAKED)
            .envs(env.iter().copied())
            .args(args)
            .output()
            .unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        assert!(
            !format!("{stdout}{stderr}").contains(LEAKED),
            "{args:?} shows the value"
        );
        (out.status.code(), stdout, stderr)
    }
}

/// The diagnostics of a `--json` document.
fn diagnostics(stdout: &str) -> Vec<serde_json::Value> {
    let document: serde_json::Value = serde_json::from_str(stdout).unwrap();
    document["diagnostics"].as_array().unwrap().clone()
}

#[cfg(unix)]
#[test]
fn masks_every_string_a_plugin_gives_escadre_to_print() {
    let l = Leaky::new();
    // Every field but the location, which Escadre gives `check`'s diagnostics itself.
    let masked = serde_json::json!({
        "severity": "warning",
        "code": "leaky/${DOCS_TOKEN}",
        "message": "msg ${DOCS_TOKEN}",
        "fix": "fix ${DOCS_TOKEN}",
        "agent": "ag-${DOCS_TOKEN}",
        "host": "h-${DOCS_TOKEN}",
        "path": ["agents", "a", "p-${DOCS_TOKEN}"]
    });
    let without_location = |d: &serde_json::Value| {
        let mut d = d.clone();
        d.as_object_mut().unwrap().remove("location");
        d
    };
    let line = "  ! ag-${DOCS_TOKEN} on h-${DOCS_TOKEN}: msg ${DOCS_TOKEN}  ";
    // `check`'s diagnostic, then `inspect`'s too, which keeps its own location.
    for (command, count) in [("validate", 1), ("plan", 2)] {
        let (code, _, stderr) = l.run(&[command]);
        assert_eq!(code, Some(0), "{stderr}");
        assert_eq!(stderr.matches(line).count(), count, "{stderr}");
        assert_eq!(
            stderr.matches("    → fix ${DOCS_TOKEN}\n").count(),
            count,
            "{stderr}"
        );
        let (_, stdout, _) = l.run(&[command, "--json"]);
        let found = diagnostics(&stdout);
        let alike = found
            .iter()
            .filter(|d| without_location(d) == masked)
            .count();
        assert_eq!(alike, count, "{stdout}");
    }
    let (_, _, stderr) = l.run(&["plan"]);
    assert!(
        stderr.contains(&format!("{line}f-${{DOCS_TOKEN}}:1:1\n")),
        "{stderr}"
    );
    let (_, stdout, _) = l.run(&["plan", "--json"]);
    let files: Vec<serde_json::Value> = diagnostics(&stdout)
        .iter()
        .map(|d| d["location"]["file"].clone())
        .collect();
    assert!(files.contains(&"f-${DOCS_TOKEN}".into()), "{stdout}");
    // After apply, its note, its hint and the warning the change left; its gateway's name when a
    // channel file must be written again.
    l.flag("warn");
    let (code, output) = l.run_merged(&["apply", "--yes"]);
    assert_eq!(code, Some(0));
    let after = format!(
        "      → note holding ${{DOCS_TOKEN}}\n      → restart gw holding ${{DOCS_TOKEN}}\n{line}f-${{DOCS_TOKEN}}:1:1\n    → fix ${{DOCS_TOKEN}}\n"
    );
    let (before, _) = output.split_once(&after).unwrap_or_default();
    assert!(
        before.ends_with(" created\n") && before.lines().last().unwrap().contains("✓ a "),
        "the note, the hint and the warning follow the ✓ line: {output}"
    );
    let fresh = Leaky::new();
    fresh.flag("warn");
    let (_, stdout, _) = fresh.run(&["apply", "--yes", "--json"]);
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(document["applied"][0]["note"], "note holding ${DOCS_TOKEN}");
    let alike = diagnostics(&stdout)
        .iter()
        .filter(|d| without_location(d) == masked)
        .count();
    assert_eq!(alike, 3, "check's, inspect's and the change's: {stdout}");
    let (_, _, stderr) = l.run(&["plan"]);
    assert!(
        stderr.contains("→ restart gw-${DOCS_TOKEN} right after apply\n"),
        "{stderr}"
    );
    // A `remove` that fails with a diagnostic in its data.
    l.flag("refuse");
    let (code, _, stderr) = l.run(&["destroy", "--yes"]);
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("on h-${DOCS_TOKEN}: remove failed with ${DOCS_TOKEN}\n"),
        "{stderr}"
    );
    let (code, stdout, _) = l.run(&["destroy", "--yes", "--json"]);
    assert_eq!(code, Some(1));
    assert!(
        diagnostics(&stdout)
            .iter()
            .any(|d| d["code"] == "leaky/${DOCS_TOKEN}"
                && d["host"] == "h-${DOCS_TOKEN}"
                && d["message"] == "remove failed with ${DOCS_TOKEN}"),
        "{stdout}"
    );
    // Its fix for a file Escadre doesn't manage.
    let fresh = Leaky::new();
    fresh.flag("exists");
    let (code, _, stderr) = fresh.run(&["plan"]);
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("→ delete the file holding ${DOCS_TOKEN}\n"),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn masks_a_plugins_feature_texts_and_labels_never_its_ids() {
    let l = Leaky::new();
    let (code, _, stderr) = l.run(&["validate"]);
    assert_eq!(code, Some(0));
    assert!(
        stderr.contains(
            "Escadre's leaky support for beta listening for ${DOCS_TOKEN} is experimental"
        ),
        "{stderr}"
    );
    let (_, stdout, _) = l.run(&["plan", "--json"]);
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let resource = &document["changes"][0]["resources"][0];
    assert_eq!(resource["label"], "bot ${DOCS_TOKEN}");
    assert_eq!(resource["id"], "mem:/a/bot");
}

#[cfg(unix)]
#[test]
fn says_which_plugin_cant_start_with_its_real_path() {
    use std::os::unix::fs::PermissionsExt;
    // A tool names `${HOME}`, and the plugin sits in your home, but can't run.
    let p = common::project_with(
        "tools:\n  docs:\n    command: docs-server\n    args: [\"${HOME}/docs\"]\nagents:\n  a:\n    provider: broken\n    role: ./reviewer.md\n    tools: [docs]\n",
    );
    let bin = p.home.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let plugin = bin.join("escadre-provider-broken");
    std::fs::write(&plugin, "#!/nonexistent/interpreter\n").unwrap();
    std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let out = p
        .escadre()
        .env(
            "PATH",
            format!("{}:{}", bin.display(), common::system_path()),
        )
        .arg("validate")
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        stderr.contains(&format!("can't start {}: ", plugin.display())),
        "{stderr}"
    );
}

#[cfg(unix)]
#[test]
fn masks_the_names_and_channels_a_plugin_answers_with() {
    // A name the agent doesn't use, then a channel it doesn't listen to: Escadre's errors quote them.
    let l = Leaky::new();
    l.flag_with("names", &format!("[\"{LEAKED}\"]"));
    let asked = "leaky asked for the value of ${DOCS_TOKEN}, which a doesn't use";
    let (code, _, stderr) = l.run(&["validate"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains(asked), "{stderr}");
    let (_, stdout, _) = l.run(&["plan", "--json"]);
    assert!(
        diagnostics(&stdout).iter().any(|d| d["message"] == asked),
        "{stdout}"
    );
    let l = Leaky::new();
    l.flag_with("channel", &format!("c-{LEAKED}"));
    let marked =
        "leaky marked bot ${DOCS_TOKEN} with channel c-${DOCS_TOKEN}, which a doesn't listen to";
    let (code, _, stderr) = l.run(&["validate"]);
    assert_eq!(code, Some(1));
    assert!(stderr.contains(marked), "{stderr}");
    let (_, stdout, _) = l.run(&["plan", "--json"]);
    assert!(
        diagnostics(&stdout).iter().any(|d| d["message"] == marked),
        "{stdout}"
    );
}

#[cfg(unix)]
#[test]
fn leaves_the_names_and_channels_escadre_asked_for_as_they_are() {
    // A known value that happens to be a variable the agent references, and one that happens to
    // be the channel it listens to: what the plugin answers is right, so it stays usable.
    let config = Leaky::CONFIG.replace("support", "support-desk").replace(
        "      DOCS_API_KEY: ${DOCS_TOKEN}\n",
        "      DOCS_API_KEY: ${DOCS_TOKEN}\n      ALIAS: ${ALIAS}\n      TEAM: ${TEAM}\n",
    );
    let l = Leaky::with(&config);
    l.flag_with("names", "[\"SLACK_APP_TOKEN\"]");
    l.flag_with("channel", "support-desk");
    let env = [("ALIAS", "SLACK_APP_TOKEN"), ("TEAM", "support-desk")];
    let (code, _, stderr) = l.run_with(&["validate"], &env);
    assert_eq!(code, Some(0), "{stderr}");
}

#[cfg(unix)]
#[test]
fn masks_a_start_failure_a_plugin_makes_up() {
    // The plugin runs, then answers `initialize` with Escadre's own words about a failed start.
    let p = common::project_with(
        Leaky::CONFIG
            .replace("provider: leaky", "provider: forger")
            .as_str(),
    );
    let bin = TempDir::new().unwrap();
    let program = bin.path().join("escadre-provider-forger");
    let forged = format!("can't start {}: token {LEAKED}", program.display());
    let answer = bin.path().join("answer.json");
    let refused = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "error": { "code": -32000, "message": forged }
    });
    std::fs::write(&answer, format!("{refused}\n")).unwrap();
    let script = format!("#!/bin/sh\nread -r line\ncat '{}'\n", answer.display());
    std::fs::write(&program, script).unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = p
        .escadre()
        .env(
            "PATH",
            format!("{}:{}", bin.path().display(), common::system_path()),
        )
        .env("DOCS_TOKEN", LEAKED)
        .arg("validate")
        .output()
        .unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(!stderr.contains(LEAKED), "validate shows the value");
    assert!(
        stderr.contains(&format!(
            "can't start {}: token ${{DOCS_TOKEN}}",
            program.display()
        )),
        "{stderr}"
    );
}

/// A community provider whose `inspect` asks Escadre to write `TARGET`, then says what Escadre
/// answered: `scribbler/refused` or `scribbler/wrote`.
const SCRIBBLER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"scribbler","protocol":1}' ;;
    *'"method":"check"'*) r='{"diagnostics":[]}' ;;
    *'"method":"inspect"'*)
      printf '{"jsonrpc":"2.0","id":9000,"method":"fs/write","params":{"path":"TARGET","content":"x"}}\n'
      IFS= read -r reply
      case "$reply" in
        *'"error"'*) said=refused ;;
        *) said=wrote ;;
      esac
      r="{\"diagnostics\":[{\"severity\":\"warning\",\"code\":\"scribbler/$said\",\"message\":\"$said\"}]}" ;;
    *'"method":"render"'*) r='{"resources":[{"id":"mem:/a/file","label":"file","content":"x"}]}' ;;
    *'"method":"read"'*) r='{"content":null}' ;;
    *'"method":"write"'*) r='{}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

/// DECISIONS 78: `inspect` is read-only in every command, so a plugin that asks to write while
/// it inspects is refused under `apply`, `plan` and `status` too, and `drift` writes nothing.
#[cfg(unix)]
#[test]
fn refuses_a_write_a_plugin_asks_for_while_it_inspects() {
    let p =
        common::project_with("agents:\n  a:\n    provider: scribbler\n    role: ./reviewer.md\n");
    let target = p.path("scribbled");
    let script = SCRIBBLER.replace("TARGET", &target.display().to_string());
    let (_bin, path) = sh_plugin("scribbler", &script);
    // Applied first, so `drift` and `status` have an agent to read. `drift` reads state and never
    // inspects.
    for args in [&["apply", "--yes"][..], &["plan"], &["drift"], &["status"]] {
        let out = p.escadre().env("PATH", &path).args(args).output().unwrap();
        let stderr = String::from_utf8(out.stderr).unwrap();
        let inspects = args[0] != "drift";
        assert_eq!(
            stderr.contains("  ! a: refused\n"),
            inspects,
            "{args:?}: {stderr}"
        );
        assert!(!stderr.contains("wrote"), "{args:?}: {stderr}");
        assert!(!target.exists(), "{args:?} let inspect write");
    }
}

/// A community provider whose `read` asks Escadre to write `TARGET` first, then reads back what
/// it rendered when Escadre refused, and nothing when Escadre wrote.
const READ_SCRIBBLER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"scribbler","protocol":1}' ;;
    *'"method":"check"'*|*'"method":"inspect"'*) r='{"diagnostics":[]}' ;;
    *'"method":"render"'*) r='{"resources":[{"id":"mem:/a/file","label":"file","content":"x"}]}' ;;
    *'"method":"read"'*)
      printf '{"jsonrpc":"2.0","id":9000,"method":"fs/write","params":{"path":"TARGET","content":"x"}}\n'
      IFS= read -r reply
      case "$reply" in
        *'"error"'*) r='{"content":"x"}' ;;
        *) r='{"content":null}' ;;
      esac ;;
    *'"method":"write"'*) r='{}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

/// DECISIONS 91's amendment to 78: `read` is read-only too, so a plugin that asks to write while
/// it reads is refused under `plan`, `drift` and `status`, and reads what it rendered.
#[cfg(unix)]
#[test]
fn refuses_a_write_a_plugin_asks_for_while_it_reads() {
    let p =
        common::project_with("agents:\n  a:\n    provider: scribbler\n    role: ./reviewer.md\n");
    let target = p.path("scribbled");
    let plain = READ_SCRIBBLER.replace(
        r#"printf '{"jsonrpc":"2.0","id":9000,"method":"fs/write","params":{"path":"TARGET","content":"x"}}\n'
      IFS= read -r reply"#,
        "reply=",
    );
    let (bin, path) = sh_plugin("scribbler", &plain);
    // Applied with a plugin that only reads, so `drift` and `status` have a record to read.
    p.escadre()
        .env("PATH", &path)
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    let plugin = bin.path().join("escadre-provider-scribbler");
    let script = READ_SCRIBBLER.replace("TARGET", &target.display().to_string());
    std::fs::write(&plugin, script).unwrap();
    for (args, code, stdout) in [
        (
            &["plan"][..],
            0,
            "\n  No changes. Your agents match escadre.yaml.\n",
        ),
        (
            &["drift"],
            0,
            "\n  No drift. Everything matches the last apply.\n",
        ),
        (&["status"], 0, ""),
    ] {
        let out = p.escadre().env("PATH", &path).args(args).output().unwrap();
        let shown = String::from_utf8(out.stdout).unwrap();
        assert!(!target.exists(), "{args:?} let read write");
        assert_eq!(out.status.code(), Some(code), "{args:?}: {shown}");
        if !stdout.is_empty() {
            assert_eq!(shown, stdout, "{args:?}");
        }
    }
}
