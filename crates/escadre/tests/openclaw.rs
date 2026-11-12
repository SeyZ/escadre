//! `provider: openclaw` end to end (M4 spec §6.5, §7.3, §9), locally and through the fake `ssh`,
//! and no secret value anywhere, on `openclaw` and on a community provider.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use common::{Fleet, Project, project_with};

/// The §7.3 example.
const CONFIG: &str = "channels:\n  support:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n\nagents:\n  support:\n    provider: openclaw\n    workspace: ~/agents/support\n    model: anthropic/claude-opus-4-6\n    role: ./roles/support.md\n    listens: [support, alerts]\n";
const ROLE: &str = "Answer support questions.\n";
const BEFORE: &str = "{\n  \"gateway\": {\n    \"port\": 18789\n  },\n  \"agents\": {\n    \"ownership\": \"explicit\",\n    \"entries\": {\n      \"main\": {\n        \"workspace\": \"/home/me/openclaw-main\"\n      }\n    }\n  }\n}\n";
const VALUES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
    ("ALERTS_BOT_TOKEN", "123456:example-token"),
];

/// §7.3's file after apply, with `home` for `/home/me`.
fn after(home: &str) -> String {
    format!(
        "{{\n  \"gateway\": {{\n    \"port\": 18789\n  }},\n  \"agents\": {{\n    \"ownership\": \"explicit\",\n    \"entries\": {{\n      \"main\": {{\n        \"workspace\": \"/home/me/openclaw-main\"\n      }},\n      \"support\": {{\n        \"contextInjection\": \"always\",\n        \"model\": \"anthropic/claude-opus-4-6\",\n        \"workspace\": \"{home}/agents/support\"\n      }}\n    }}\n  }},\n  \"channels\": {{\n    \"slack\": {{\n      \"accounts\": {{\n        \"support\": {{\n          \"appToken\": \"xapp-1-example\",\n          \"botToken\": \"xoxb-1-example\"\n        }}\n      }}\n    }},\n    \"telegram\": {{\n      \"accounts\": {{\n        \"alerts\": {{\n          \"botToken\": \"123456:example-token\"\n        }}\n      }}\n    }}\n  }},\n  \"bindings\": [\n    {{\n      \"agentId\": \"support\",\n      \"comment\": \"escadre:alerts\",\n      \"match\": {{\n        \"accountId\": \"alerts\",\n        \"channel\": \"telegram\"\n      }}\n    }},\n    {{\n      \"agentId\": \"support\",\n      \"comment\": \"escadre:support\",\n      \"match\": {{\n        \"accountId\": \"support\",\n        \"channel\": \"slack\"\n      }}\n    }}\n  ]\n}}\n"
    )
}

fn openclaw_project(config: &str) -> Project {
    let p = project_with(config);
    std::fs::create_dir_all(p.path("roles")).unwrap();
    std::fs::write(p.path("roles/support.md"), ROLE).unwrap();
    std::fs::create_dir_all(p.home.path().join(".openclaw")).unwrap();
    std::fs::write(p.home.path().join(".openclaw/openclaw.json"), BEFORE).unwrap();
    p
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

const PLAINTEXT: &str = "  ! support: ~/.openclaw/openclaw.json stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN, ALERTS_BOT_TOKEN  escadre.yaml:11:3\n    → keep it readable only by you (Escadre writes it with mode 600)\n";

#[test]
fn applies_the_openclaw_example_end_to_end() {
    let p = openclaw_project(CONFIG);
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.envs(VALUES.iter().copied()).args(args);
        cmd
    };
    run(&["validate"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    run(&["plan"])
        .assert()
        .code(0)
        .stderr(PLAINTEXT)
        .stdout("\n  + support  openclaw  create\n      + listens  support\n      + listens  alerts\n\n  1 to create\n");
    let out = run(&["apply", "--yes"]).output().unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        stdout.ends_with("\n  ✓ support  openclaw  created\n      → restart the OpenClaw gateway so it loads the changes\n\n  Done. 1 created.\n"),
        "{stdout}"
    );
    let home = p.home.path().to_string_lossy().into_owned();
    let config = p.home.path().join(".openclaw/openclaw.json");
    assert_eq!(std::fs::read_to_string(&config).unwrap(), after(&home));
    assert_eq!(mode(&config), 0o600);
    assert_eq!(
        std::fs::read_to_string(p.home.path().join("agents/support/AGENTS.md")).unwrap(),
        format!("<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n{ROLE}")
    );
    // State hashes the placeholder render: the accounts hold `${NAME}` there.
    let state = p.read(".escadre/state.json");
    for (_, value) in VALUES {
        assert!(!state.contains(value));
    }
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    let account = &state["agents"]["support"]["resources"]
        [format!("file:{home}/.openclaw/openclaw.json#/channels/slack/accounts/support")];
    let placeholder =
        "{\n  \"appToken\": \"${SLACK_APP_TOKEN}\",\n  \"botToken\": \"${SLACK_BOT_TOKEN}\"\n}";
    assert_eq!(account["hash"], escadre_core::hash_content(placeholder));
    assert_eq!(account["bot"], "SLACK_BOT_TOKEN");
    assert_eq!(
        account["vars"],
        serde_json::json!(["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"])
    );
    run(&["plan"])
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    run(&["drift"])
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
    let out = run(&["destroy", "--yes"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8(out.stdout).unwrap().ends_with(
        "  ✓ support  openclaw  destroyed\n      → restart the OpenClaw gateway so it loads the changes\n\n  Done. 1 destroyed.\n"
    ));
    assert_eq!(std::fs::read_to_string(&config).unwrap(), BEFORE);
    assert!(!p.home.path().join("agents/support/AGENTS.md").exists());
}

/// The example on target `ops` (`ops-1.internal`), whose home has §7.3's "before" file.
fn example_on_a_host() -> Fleet {
    let remote = CONFIG
        .replace(
            "channels:\n",
            "targets:\n  ops:\n    hosts: [ops-1.internal]\nchannels:\n",
        )
        .replace(
            "    provider: openclaw\n",
            "    provider: openclaw\n    on: ops\n",
        );
    let f = Fleet::new(&remote);
    std::fs::create_dir_all(f.project.path("roles")).unwrap();
    std::fs::write(f.project.path("roles/support.md"), ROLE).unwrap();
    let config = f.home("ops-1.internal").join(".openclaw/openclaw.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, BEFORE).unwrap();
    f
}

#[test]
fn applies_the_openclaw_example_on_a_host() {
    let f = example_on_a_host();
    let config = f.home("ops-1.internal").join(".openclaw/openclaw.json");
    let run = |args: &[&str]| {
        let mut cmd = f.escadre();
        cmd.envs(VALUES.iter().copied()).args(args);
        cmd
    };
    run(&["plan"])
        .assert()
        .code(0)
        .stderr("  ! support on ops-1.internal: ~/.openclaw/openclaw.json stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN, ALERTS_BOT_TOKEN  escadre.yaml:14:3\n    → keep it readable only by you (Escadre writes it with mode 600)\n")
        .stdout("\n  + support  openclaw  create  on ops\n      + listens  support\n      + listens  alerts\n\n  1 to create\n");
    let out = run(&["apply", "--yes"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(String::from_utf8(out.stdout).unwrap().ends_with(
        "\n  ✓ support  openclaw  created  on ops\n      → on ops-1.internal: restart the OpenClaw gateway so it loads the changes\n\n  Done. 1 created.\n"
    ));
    let host_home = f.home("ops-1.internal").to_string_lossy().into_owned();
    assert_eq!(std::fs::read_to_string(&config).unwrap(), after(&host_home));
    assert_eq!(mode(&config), 0o600);
    assert!(!f.project.home.path().join(".openclaw").exists());
    run(&["drift"])
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
}

/// §1's channels, then `support` and `oncall` on openclaw listening as given.
fn two_agents(support: &str, oncall: &str) -> String {
    let agent = |name: &str, listens: &str| {
        format!(
            "  {name}:\n    provider: openclaw\n    workspace: ~/agents/{name}\n    role: ./roles/support.md\n    listens: [{listens}]\n"
        )
    };
    format!(
        "channels:\n  support:\n    type: slack\n    token: ${{SLACK_BOT_TOKEN}}\n    app_token: ${{SLACK_APP_TOKEN}}\n  alerts:\n    type: telegram\n    token: ${{ALERTS_BOT_TOKEN}}\n\nagents:\n{}{}",
        agent("support", support),
        agent("oncall", oncall)
    )
}

#[test]
fn moves_a_bot_to_another_agent_only_with_handover() {
    let p = openclaw_project(&two_agents("support, alerts", ""));
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.envs(VALUES.iter().copied()).args(args);
        cmd.output().unwrap()
    };
    assert_eq!(run(&["apply", "--yes"]).status.code(), Some(0));
    std::fs::write(p.path("escadre.yaml"), two_agents("support", "alerts")).unwrap();
    let handover = "  ! the bot behind alerts (ALERTS_BOT_TOKEN) is held by support on openclaw  escadre.yaml:6:3\n    → stop the OpenClaw gateway, then run escadre apply --handover\n";
    let plan = run(&["plan"]);
    assert_eq!(plan.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(plan.stdout).unwrap(),
        "\n  ~ support  openclaw  update\n      - listens  alerts\n      - ~/.openclaw/openclaw.json (channels.telegram.accounts.alerts)\n      - ~/.openclaw/openclaw.json (bindings: alerts)\n  ~ oncall   openclaw  update\n      + listens  alerts  (handover from support on openclaw)\n      + ~/.openclaw/openclaw.json (channels.telegram.accounts.alerts)\n      + ~/.openclaw/openclaw.json (bindings: alerts)\n\n  2 to update\n"
    );
    let stderr = String::from_utf8(plan.stderr).unwrap();
    let inspected = "  ! support: ~/.openclaw/openclaw.json stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN  escadre.yaml:11:3\n    → keep it readable only by you (Escadre writes it with mode 600)\n  ! oncall: ~/.openclaw/openclaw.json stores secrets in plaintext: ALERTS_BOT_TOKEN  escadre.yaml:16:3\n    → keep it readable only by you (Escadre writes it with mode 600)\n";
    assert_eq!(stderr, format!("{handover}{inspected}"));

    let config = p.home.path().join(".openclaw/openclaw.json");
    let (file, state) = (
        std::fs::read_to_string(&config).unwrap(),
        p.read(".escadre/state.json"),
    );
    let refused = run(&["apply", "--yes"]);
    assert_eq!(refused.status.code(), Some(1));
    assert_eq!(String::from_utf8(refused.stdout).unwrap(), "");
    assert_eq!(
        String::from_utf8(refused.stderr).unwrap(),
        format!(
            "{}{inspected}",
            handover.replace("  ! the bot", "  ✕ the bot")
        )
    );
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        file,
        "nothing written"
    );
    assert_eq!(p.read(".escadre/state.json"), state);

    let done = run(&["apply", "--yes", "--handover"]);
    assert_eq!(done.status.code(), Some(0));
    assert!(String::from_utf8(done.stdout).unwrap().ends_with(
        "\n  ✓ support  openclaw  updated\n      → restart the OpenClaw gateway so it loads the changes\n  ✓ oncall   openclaw  updated\n      → restart the OpenClaw gateway so it loads the changes\n\n  Done. 2 updated.\n"
    ));
    let written: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&config).unwrap()).unwrap();
    let alerts: Vec<&serde_json::Value> = written["bindings"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["comment"] == "escadre:alerts")
        .collect();
    assert_eq!(alerts.len(), 1);
    assert_eq!(alerts[0]["agentId"], "oncall");
    assert_eq!(
        written["channels"]["telegram"]["accounts"]["alerts"]["botToken"],
        "123456:example-token"
    );
    let state: serde_json::Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    assert!(state.get("released").is_none());
    assert_eq!(
        state["agents"]["oncall"]["listens"],
        serde_json::json!(["alerts"])
    );
    let json = run(&["plan", "--json"]);
    let document: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(document["changes"], serde_json::json!([]));
}

#[test]
fn needs_handover_with_json_too() {
    let p = openclaw_project(&two_agents("support, alerts", ""));
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.envs(VALUES.iter().copied()).args(args);
        cmd.output().unwrap()
    };
    assert_eq!(run(&["apply", "--yes"]).status.code(), Some(0));
    std::fs::write(p.path("escadre.yaml"), two_agents("support", "alerts")).unwrap();
    let plan: serde_json::Value = serde_json::from_slice(&run(&["plan", "--json"]).stdout).unwrap();
    assert_eq!(
        plan["changes"][1]["listens"],
        serde_json::json!([{ "sign": "+", "channel": "alerts", "handover": { "agent": "support", "provider": "openclaw", "released": false } }])
    );
    assert_eq!(plan["changes"][1]["resources"][0]["channel"], "alerts");
    let refused = run(&["apply", "--json", "--yes"]);
    assert_eq!(refused.status.code(), Some(1));
    let document: serde_json::Value = serde_json::from_slice(&refused.stdout).unwrap();
    assert_eq!(document["ok"], false);
    assert_eq!(document["diagnostics"][0]["code"], "channel/handover");
    assert_eq!(document["diagnostics"][0]["severity"], "error");
    let done = run(&["apply", "--json", "--yes", "--handover"]);
    let document: serde_json::Value = serde_json::from_slice(&done.stdout).unwrap();
    assert_eq!(document["ok"], true);
    assert_eq!(
        document["applied"][1],
        serde_json::json!({ "agent": "oncall", "provider": "openclaw", "action": "update", "hint": "restart the OpenClaw gateway so it loads the changes" })
    );
}

const CANARIES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c"),
    ("SLACK_APP_TOKEN", "xapp-canary-77ab01"),
    ("ALERTS_BOT_TOKEN", "1234:canary-telegram-9e2"),
];

fn assert_no_canary(what: &str, text: &str) {
    for (_, value) in CANARIES {
        assert!(!text.contains(value), "{what} shows {value}:\n{text}");
    }
}

/// A community provider with both channel types, in `sh`. Each channel's tokens go to a file of
/// their own, `~/.relay/<channel>.json`, written, read and removed through Escadre's file system
/// (so over `ssh` for a host), and every line it reads, values included, goes to its stderr.
const RELAY: &str = r##"#!/bin/sh
# Asks Escadre for `$1` with params `$2`, and answers request `$id` with Escadre's reply.
relay() {
  printf '{"jsonrpc":"2.0","id":9000,"method":"%s","params":%s}\n' "$1" "$2"
  IFS= read -r reply
  printf 'reply: %s\n' "$reply" >&2
  printf '%s\n' "$reply" | sed "s/^{\"jsonrpc\":\"2.0\",\"id\":9000,/{\"jsonrpc\":\"2.0\",\"id\":$id,/"
}
# What the request's `vars` give `$1`.
var() { printf '%s' "$line" | sed -n "s/.*\"$1\":\"\([^\"]*\)\".*/\1/p"; }
q='\"'
while IFS= read -r line; do
  printf 'request: %s\n' "$line" >&2
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  path=$(printf '%s' "$line" | sed -n 's/.*"id":"file:\([^"]*\)".*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"relay","protocol":1,"capabilities":{"channels":{"types":[{"kind":"slack","listen":{"level":"yes"},"places":{"level":"no"},"users":{"level":"no"},"dmOnly":{"level":"no"}},{"kind":"telegram","listen":{"level":"yes"},"places":{"level":"no"},"users":{"level":"no"},"dmOnly":{"level":"no"}}]}}}' ;;
    *'"method":"check"'*|*'"method":"inspect"'*) r='{"diagnostics":[]}' ;;
    *'"method":"materializes"'*) r='{"names":["SLACK_BOT_TOKEN","SLACK_APP_TOKEN","ALERTS_BOT_TOKEN"]}' ;;
    *'"method":"render"'*)
      home=$(printf '%s' "$line" | sed -n 's/.*"home":"\([^"]*\)".*/\1/p')
      support="{${q}botToken${q}:${q}$(var SLACK_BOT_TOKEN)${q},${q}appToken${q}:${q}$(var SLACK_APP_TOKEN)${q}}"
      alerts="{${q}botToken${q}:${q}$(var ALERTS_BOT_TOKEN)${q}}"
      r="{\"resources\":[{\"id\":\"file:$home/.relay/support.json\",\"label\":\"~/.relay/support.json\",\"content\":\"$support\",\"channel\":\"support\"},{\"id\":\"file:$home/.relay/alerts.json\",\"label\":\"~/.relay/alerts.json\",\"content\":\"$alerts\",\"channel\":\"alerts\"}]}" ;;
    *'"method":"read"'*) relay fs/read "{\"path\":\"$path\"}"; continue ;;
    *'"method":"write"'*)
      content=$(printf '%s' "$line" | sed -E 's/.*"content":"(([^"\\]|\\.)*)".*/\1/')
      relay fs/writePrivate "{\"path\":\"$path\",\"content\":\"$content\"}"; continue ;;
    *'"method":"remove"'*) relay fs/remove "{\"path\":\"$path\"}"; continue ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"##;

/// The §7.3 example with §9's canaries, on `openclaw` or on `relay`, on this machine or on target
/// `ops` (`ops-1.internal`, next to target `echo` on `echo.internal`).
struct Sweep {
    f: Fleet,
    /// What `f` started with.
    config: String,
    plugin: bool,
    remote: bool,
    /// The canaries come from `.env`, not from the environment.
    through_dotenv: bool,
}

impl Sweep {
    fn new(plugin: bool, remote: bool, through_dotenv: bool) -> Sweep {
        let mut config = CONFIG.to_string();
        if remote {
            config = format!(
                "targets:\n  ops:\n    hosts: [ops-1.internal]\n  echo:\n    hosts: [echo.internal]\n{}",
                config.replace(
                    "    provider: openclaw\n",
                    "    provider: openclaw\n    on: ops\n"
                )
            );
        }
        if plugin {
            config = config.replace("provider: openclaw", "provider: relay");
        }
        let s = Sweep {
            f: Fleet::new(&config),
            config,
            plugin,
            remote,
            through_dotenv,
        };
        std::fs::create_dir_all(s.f.project.path("roles")).unwrap();
        std::fs::write(s.f.project.path("roles/support.md"), ROLE).unwrap();
        if plugin {
            s.f.install("escadre-provider-relay", RELAY);
        } else {
            let homes = if remote {
                vec![s.f.home("ops-1.internal"), s.f.home("echo.internal")]
            } else {
                vec![s.f.project.home.path().to_path_buf()]
            };
            for home in homes {
                std::fs::create_dir_all(home.join(".openclaw")).unwrap();
                std::fs::write(home.join(".openclaw/openclaw.json"), BEFORE).unwrap();
            }
        }
        if through_dotenv {
            let lines: String = CANARIES.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
            std::fs::write(s.f.project.path(".env"), lines).unwrap();
        }
        s
    }

    /// `escadre <args>`: exit code, stdout and stderr, which show no canary. With `--json`,
    /// stdout is one document and stderr is empty.
    fn run(&self, args: &[&str]) -> Outcome {
        let mut cmd = self.f.escadre();
        if !self.through_dotenv {
            cmd.envs(CANARIES.iter().copied());
        }
        let out = cmd.args(args).output().unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        assert_no_canary(&format!("{args:?} stdout"), &stdout);
        assert_no_canary(&format!("{args:?} stderr"), &stderr);
        if args.contains(&"--json") {
            assert_eq!(stderr, "", "{args:?}");
            serde_json::from_str::<serde_json::Value>(&stdout).unwrap();
        }
        (out.status.code(), stdout, stderr)
    }

    /// The file that holds the Slack tokens after an apply.
    fn written(&self) -> PathBuf {
        let home = if self.remote {
            self.f.home("ops-1.internal")
        } else {
            self.f.project.home.path().to_path_buf()
        };
        home.join(if self.plugin {
            ".relay/support.json"
        } else {
            ".openclaw/openclaw.json"
        })
    }

    /// `plan` and `drift` read the files that hold the values and find what apply wrote: `plan`
    /// with every value set, `drift` with every resource checked.
    fn match_the_last_apply(&self) {
        let (code, stdout, stderr) = self.run(&["plan"]);
        assert_eq!(code, Some(0));
        assert_eq!(stdout, "\n  No changes. Your agents match escadre.yaml.\n");
        assert!(!stderr.contains("isn't set"), "{stderr}");
        let (code, stdout, _) = self.run(&["plan", "--json"]);
        assert_eq!(code, Some(0));
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(document["changes"], serde_json::json!([]));
        assert!(!stdout.contains("secret/unresolved"), "{stdout}");
        let (code, stdout, _) = self.run(&["drift"]);
        assert_eq!(
            (code, stdout.as_str()),
            (
                Some(0),
                "\n  No drift. Everything matches the last apply.\n"
            )
        );
        let (code, stdout, _) = self.run(&["drift", "--json"]);
        assert_eq!(code, Some(0));
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(document["drift"], serde_json::json!([]));
    }

    /// The file holds the values, mode 600, and state still holds none.
    fn assert_values_written(&self) {
        let written = self.written();
        assert!(
            std::fs::read_to_string(&written)
                .unwrap()
                .contains("xoxb-canary-4f1d9c")
        );
        assert_eq!(mode(&written), 0o600);
        assert_no_canary("state.json", &self.f.project.read(".escadre/state.json"));
    }

    /// A destroy on `ops-1.internal` while it answers a write holding a token with its content:
    /// destroy resolves no value, and the error still shows every token masked.
    fn fail_to_destroy_on_an_echoing_host(&self) {
        self.f.echo_writes("ops-1.internal");
        assert_destroy_shows_every_token_masked(&|args| self.run(args));
        self.f.stop_echoing("ops-1.internal");
    }

    /// Moves the agent to `echo.internal`, which answers a write holding a token with its
    /// content: the error shows it masked. The last destroy left both bots' tombstones, so this
    /// apply hands them over.
    fn fail_on_echo(&self) {
        self.f
            .configure(&self.config.replace("on: ops", "on: echo"));
        let masked: &[&str] = if self.plugin {
            &[r#"{"botToken":"${SLACK_BOT_TOKEN}","appToken":"${SLACK_APP_TOKEN}"}"#]
        } else {
            &[
                "\"appToken\": \"${SLACK_APP_TOKEN}\",",
                "\"botToken\": \"${SLACK_BOT_TOKEN}\"",
            ]
        };
        let (code, _, stderr) = self.run(&["apply", "--yes", "--handover"]);
        assert_eq!(code, Some(1));
        assert!(
            stderr.contains("  ✕ support on echo.internal: command failed on echo.internal: {"),
            "{stderr}"
        );
        for masked in masked {
            assert!(stderr.contains(masked), "{stderr}");
        }
        let (code, stdout, _) = self.run(&["apply", "--yes", "--handover", "--json"]);
        assert_eq!(code, Some(1));
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let failed = errors(&document);
        assert_eq!(failed.len(), 1, "{stdout}");
        assert!(
            failed[0].starts_with("command failed on echo.internal: {"),
            "{stdout}"
        );
        for masked in masked {
            assert!(failed[0].contains(masked), "{stdout}");
        }
        assert!(self.f.args_log().contains("echo.internal"));
    }

    /// Neither state nor what `ssh` got holds a canary.
    fn assert_nothing_kept(&self) {
        assert_no_canary("state.json", &self.f.project.read(".escadre/state.json"));
        assert_no_canary("args.log", &self.f.args_log());
        assert_no_canary("env.log", &self.f.env_log());
        if self.remote {
            assert!(self.f.args_log().contains("ops-1.internal"));
            assert!(self.f.ssh_env().iter().any(|name| name == "HOME"));
        } else {
            assert_eq!(self.f.calls(), Vec::<String>::new());
        }
    }
}

/// The messages of a `--json` document's errors.
fn errors(document: &serde_json::Value) -> Vec<&str> {
    document["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|d| d["severity"] == "error")
        .map(|d| d["message"].as_str().unwrap())
        .collect()
}

/// What a destroy's first write holds once masked: phase 2 removes the Telegram binding first,
/// so every account is still in the file.
const DESTROY_MASKED: [&str; 3] = [
    "\"appToken\": \"${SLACK_APP_TOKEN}\",",
    "\"botToken\": \"${SLACK_BOT_TOKEN}\"",
    "\"botToken\": \"${ALERTS_BOT_TOKEN}\"",
];

/// A command's exit code, stdout and stderr.
type Outcome = (Option<i32>, String, String);

/// `run`'s destroy on `ops-1.internal`, which answers a write holding a token with its content,
/// fails in text and `--json` with that content, every token masked.
fn assert_destroy_shows_every_token_masked(run: &dyn Fn(&[&str]) -> Outcome) {
    let (code, _, stderr) = run(&["destroy", "--yes"]);
    assert_eq!(code, Some(1));
    assert!(
        stderr.contains("  ✕ support on ops-1.internal: command failed on ops-1.internal: {"),
        "{stderr}"
    );
    for masked in DESTROY_MASKED {
        assert!(stderr.contains(masked), "{stderr}");
    }
    let (code, stdout, _) = run(&["destroy", "--yes", "--json"]);
    assert_eq!(code, Some(1));
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    let failed = errors(&document);
    assert_eq!(failed.len(), 1, "{stdout}");
    assert!(
        failed[0].starts_with("command failed on ops-1.internal: {"),
        "{stdout}"
    );
    for masked in DESTROY_MASKED {
        assert!(failed[0].contains(masked), "{stdout}");
    }
}

/// §9's canary, from the environment then from `.env`, through `validate`, `plan`, `apply`,
/// `drift` and `destroy` (on `ops-1.internal`, a destroy whose failed write shows its content
/// too), then handovers `apply` refuses, and makes with `--handover`, each in text and `--json`,
/// and for a host, a failing apply to `echo.internal`.
fn sweep(plugin: bool, remote: bool) {
    for through_dotenv in [false, true] {
        let s = Sweep::new(plugin, remote, through_dotenv);
        for args in [
            &["validate"][..],
            &["validate", "--json"],
            &["plan"],
            &["plan", "--json"],
        ] {
            assert_eq!(s.run(args).0, Some(0), "{args:?}");
        }
        assert_eq!(s.run(&["apply", "--yes"]).0, Some(0));
        s.assert_values_written();
        s.match_the_last_apply();
        if remote && !plugin {
            s.fail_to_destroy_on_an_echoing_host();
        }
        assert_eq!(s.run(&["destroy", "--yes"]).0, Some(0));
        // The destroy left both bots' tombstones: giving them to another agent is a handover.
        s.f.configure(
            &s.config
                .replace("agents:\n  support:", "agents:\n  helpdesk:"),
        );
        assert_eq!(s.run(&["plan"]).0, Some(0));
        let (code, stdout, _) = s.run(&["plan", "--json"]);
        assert_eq!(code, Some(0));
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(
            document["changes"][0]["listens"][0]["handover"]["agent"],
            "support"
        );
        let (code, _, stderr) = s.run(&["apply", "--yes"]);
        assert_eq!(code, Some(1));
        assert!(
            stderr.contains("  ✕ the bot behind support (SLACK_BOT_TOKEN) is held by support on "),
            "{stderr}"
        );
        let (code, stdout, _) = s.run(&["apply", "--yes", "--json"]);
        assert_eq!(code, Some(1));
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(document["diagnostics"][0]["code"], "channel/handover");
        let (code, stdout, _) = s.run(&["apply", "--yes", "--handover"]);
        assert_eq!(code, Some(0));
        assert!(stdout.ends_with("\n  Done. 1 created.\n"), "{stdout}");
        s.assert_values_written();
        assert_eq!(s.run(&["destroy", "--yes", "--json"]).0, Some(0));
        // Once more, to another agent, with `--json`.
        s.f.configure(
            &s.config
                .replace("agents:\n  support:", "agents:\n  oncall:"),
        );
        assert_eq!(
            s.run(&["apply", "--yes", "--handover", "--json"]).0,
            Some(0)
        );
        s.assert_values_written();
        assert_eq!(s.run(&["destroy", "--yes", "--json"]).0, Some(0));
        if remote {
            s.fail_on_echo();
        }
        s.assert_nothing_kept();
    }
}

#[test]
fn never_shows_a_secret_value() {
    sweep(false, true);
}

#[test]
fn never_shows_a_secret_value_on_this_machine() {
    sweep(false, false);
}

#[test]
fn never_shows_a_secret_value_a_plugin_writes() {
    sweep(true, true);
}

#[test]
fn never_shows_a_secret_value_a_plugin_writes_on_this_machine() {
    sweep(true, false);
}

#[test]
fn plans_and_checks_drift_without_any_secret_set() {
    let p = openclaw_project(CONFIG);
    let with_values = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.envs(VALUES.iter().copied()).args(args);
        cmd.output().unwrap()
    };
    let without = |args: &[&str]| {
        let out = p.escadre().args(args).output().unwrap();
        (
            out.status.code(),
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        )
    };
    assert_eq!(with_values(&["apply", "--yes"]).status.code(), Some(0));
    let unresolved = |name: &str, at: &str| {
        format!(
            "  ! support: {name} isn't set, so plan skips the checks that need its value  escadre.yaml:{at}\n    → set it for a full plan; apply needs it\n"
        )
    };
    let warnings = format!(
        "{}{}{}{PLAINTEXT}",
        unresolved("SLACK_BOT_TOKEN", "4:5"),
        unresolved("SLACK_APP_TOKEN", "5:5"),
        unresolved("ALERTS_BOT_TOKEN", "8:5")
    );
    assert_eq!(
        without(&["plan"]),
        (
            Some(0),
            "\n  No changes. Your agents match escadre.yaml.\n".into(),
            warnings
        )
    );
    let renamed = CONFIG.replace("${SLACK_APP_TOKEN}", "${SUPPORT_APP_TOKEN}");
    std::fs::write(p.path("escadre.yaml"), &renamed).unwrap();
    let (code, stdout, _) = without(&["plan"]);
    assert_eq!(code, Some(0));
    assert_eq!(
        stdout,
        "\n  ~ support  openclaw  update\n      ~ ~/.openclaw/openclaw.json (channels.slack.accounts.support)  (not checked: SLACK_BOT_TOKEN, SUPPORT_APP_TOKEN aren't set)\n\n  1 to update\n"
    );
    let (code, stdout, _) = without(&["drift"]);
    assert_eq!(code, Some(0));
    assert_eq!(
        stdout,
        "\n  ? support  ~/.openclaw/openclaw.json (channels.slack.accounts.support)    not checked, SLACK_BOT_TOKEN, SLACK_APP_TOKEN aren't set\n  ? support  ~/.openclaw/openclaw.json (channels.telegram.accounts.alerts)  not checked, ALERTS_BOT_TOKEN isn't set\n\n  No drift in what Escadre could check. 2 resources weren't checked.\n"
    );
    let config = p.home.path().join(".openclaw/openclaw.json");
    let before = std::fs::read_to_string(&config).unwrap();
    let (code, stdout, stderr) = without(&["apply", "--yes"]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    for (name, at) in [
        ("SLACK_BOT_TOKEN", "4:5"),
        ("SUPPORT_APP_TOKEN", "5:5"),
        ("ALERTS_BOT_TOKEN", "8:5"),
    ] {
        assert!(
            stderr.contains(&format!("  ✕ support: {name} isn't set  escadre.yaml:{at}\n    → export it, or add it to .env next to escadre.yaml\n")),
            "{stderr}"
        );
    }
    assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
}

#[test]
fn leaves_what_holds_an_unset_value_unchecked_on_a_host() {
    let f = example_on_a_host();
    f.escadre()
        .envs(VALUES.iter().copied())
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    f.escadre()
        .arg("drift")
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ? support  ops-1.internal:~/.openclaw/openclaw.json (channels.slack.accounts.support)    not checked, SLACK_BOT_TOKEN, SLACK_APP_TOKEN aren't set\n  ? support  ops-1.internal:~/.openclaw/openclaw.json (channels.telegram.accounts.alerts)  not checked, ALERTS_BOT_TOKEN isn't set\n\n  No drift in what Escadre could check. 2 resources weren't checked.\n");
    let out = f.escadre().args(["drift", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(0));
    let document: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        document["drift"],
        serde_json::json!([
            {
                "agent": "support",
                "host": "ops-1.internal",
                "label": "~/.openclaw/openclaw.json (channels.slack.accounts.support)",
                "kind": "unchecked",
                "unset": ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"]
            },
            {
                "agent": "support",
                "host": "ops-1.internal",
                "label": "~/.openclaw/openclaw.json (channels.telegram.accounts.alerts)",
                "kind": "unchecked",
                "unset": ["ALERTS_BOT_TOKEN"]
            }
        ])
    );
}

#[test]
fn shows_a_secret_changed_by_hand_next_to_one_it_couldnt_check() {
    let p = openclaw_project(CONFIG);
    p.escadre()
        .envs(VALUES.iter().copied())
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    // Another Telegram bot, by hand.
    let config = p.home.path().join(".openclaw/openclaw.json");
    let edited = std::fs::read_to_string(&config)
        .unwrap()
        .replace("123456:example-token", "654321:hand-edited-token");
    std::fs::write(&config, edited).unwrap();
    let drift = |args: &[&str]| {
        let out = p
            .escadre()
            .env("ALERTS_BOT_TOKEN", "123456:example-token")
            .args(args)
            .output()
            .unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        for value in ["123456:example-token", "654321:hand-edited-token"] {
            assert!(!format!("{stdout}{stderr}").contains(value), "{args:?}");
        }
        (out.status.code(), stdout, stderr)
    };
    assert_eq!(
        drift(&["drift"]),
        (
            Some(2),
            "\n  ? support  ~/.openclaw/openclaw.json (channels.slack.accounts.support)    not checked, SLACK_BOT_TOKEN, SLACK_APP_TOKEN aren't set\n  ~ support  ~/.openclaw/openclaw.json (channels.telegram.accounts.alerts)  changed outside Escadre\n\n  1 resource changed outside Escadre. Run escadre apply to restore it. 1 resource wasn't checked.\n".into(),
            String::new()
        )
    );
    let (code, stdout, stderr) = drift(&["drift", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(2), ""));
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["drift"],
        serde_json::json!([
            {
                "agent": "support",
                "label": "~/.openclaw/openclaw.json (channels.slack.accounts.support)",
                "kind": "unchecked",
                "unset": ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"]
            },
            {
                "agent": "support",
                "label": "~/.openclaw/openclaw.json (channels.telegram.accounts.alerts)",
                "kind": "changed"
            }
        ])
    );
}

#[test]
fn reports_a_broken_env_file_in_drifts_one_json_document() {
    let p = openclaw_project(CONFIG);
    p.escadre()
        .envs(VALUES.iter().copied())
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    // The values are there, but line 2 lacks its `=`.
    std::fs::write(
        p.path(".env"),
        "SLACK_BOT_TOKEN=xoxb-1-example\nSLACK_APP_TOKEN xapp-1-example\nALERTS_BOT_TOKEN=123456:example-token\n",
    )
    .unwrap();
    let out = p.escadre().args(["drift", "--json"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
    let stdout = String::from_utf8(out.stdout).unwrap();
    for (_, value) in VALUES {
        assert!(!stdout.contains(value), "drift --json shows a value");
    }
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document,
        serde_json::json!({
            "version": 1,
            "command": "drift",
            "ok": false,
            "diagnostics": [{
                "severity": "error",
                "code": "dotenv/syntax",
                "message": ".env line 2: expected NAME=value",
                "location": { "file": ".env", "line": 2, "col": 17 }
            }]
        })
    );
}

#[test]
fn masks_what_a_host_echoes_with_each_env_line_that_parses() {
    let f = example_on_a_host();
    f.escadre()
        .envs(CANARIES.iter().copied())
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    // Only `.env` holds the values now, around a line that can't be read.
    let lines: Vec<String> = CANARIES.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
    std::fs::write(
        f.project.path(".env"),
        format!("{}NOT A LINE\n{}", lines[0], lines[1..].concat()),
    )
    .unwrap();
    f.echo_writes("ops-1.internal");
    let destroy = |args: &[&str]| {
        let out = f.escadre().args(args).output().unwrap();
        let (stdout, stderr) = (
            String::from_utf8(out.stdout).unwrap(),
            String::from_utf8(out.stderr).unwrap(),
        );
        assert_no_canary(&format!("{args:?} stdout"), &stdout);
        assert_no_canary(&format!("{args:?} stderr"), &stderr);
        (out.status.code(), stdout, stderr)
    };
    assert_destroy_shows_every_token_masked(&destroy);
}

#[test]
fn reads_no_env_file_for_what_a_host_prints_until_it_prints_something() {
    let f = example_on_a_host();
    f.escadre()
        .envs(CANARIES.iter().copied())
        .args(["apply", "--yes"])
        .assert()
        .code(0);
    // Reading this `.env` would wait forever for a writer.
    let made = std::process::Command::new("/usr/bin/mkfifo")
        .arg(f.project.path(".env"))
        .status()
        .unwrap();
    assert!(made.success());
    let out = f
        .escadre()
        .args(["destroy", "--yes"])
        .timeout(std::time::Duration::from_secs(20))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    assert!(
        String::from_utf8(out.stdout)
            .unwrap()
            .ends_with("\n  Done. 1 destroyed.\n")
    );
}

#[test]
fn releases_the_bot_on_a_host_before_binding_it_to_its_new_agent() {
    let on_ops = |config: String| {
        format!(
            "targets:\n  ops:\n    hosts: [ops-1.internal]\n{}",
            config.replace(
                "    provider: openclaw\n",
                "    provider: openclaw\n    on: ops\n"
            )
        )
    };
    let f = Fleet::new(&on_ops(two_agents("support, alerts", "")));
    std::fs::create_dir_all(f.project.path("roles")).unwrap();
    std::fs::write(f.project.path("roles/support.md"), ROLE).unwrap();
    let config = f.home("ops-1.internal").join(".openclaw/openclaw.json");
    std::fs::create_dir_all(config.parent().unwrap()).unwrap();
    std::fs::write(&config, BEFORE).unwrap();
    let apply = |args: &[&str]| {
        f.escadre()
            .envs(VALUES.iter().copied())
            .args(args)
            .assert()
            .code(0);
    };
    apply(&["apply", "--yes"]);
    f.configure(&on_ops(two_agents("support", "alerts")));
    f.record_writes("ops-1.internal");
    apply(&["apply", "--yes", "--handover"]);
    // Each `openclaw.json` the apply wrote: the agents its `alerts` bindings route to, and whether
    // the `alerts` account is there. Released (binding, then account), then bound (account, then
    // binding): never two agents.
    let steps: Vec<(Vec<String>, bool)> = f
        .writes("ops-1.internal")
        .iter()
        .map(|text| {
            let file: serde_json::Value = serde_json::from_str(text).unwrap();
            let bound = file["bindings"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| b["comment"] == "escadre:alerts")
                .map(|b| b["agentId"].as_str().unwrap().to_string())
                .collect();
            let account = !file["channels"]["telegram"]["accounts"]["alerts"].is_null();
            (bound, account)
        })
        .collect();
    assert_eq!(
        steps,
        [
            (vec![], true),
            (vec![], false),
            (vec![], true),
            (vec!["oncall".to_string()], true)
        ]
    );
}

/// The agents `text`'s bindings route to that `agents.entries` lacks.
fn agentless_bindings(text: &str) -> Vec<String> {
    let file: serde_json::Value = serde_json::from_str(text).unwrap();
    let entries = &file["agents"]["entries"];
    file["bindings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|b| b["agentId"].as_str())
        .filter(|agent| entries.get(*agent).is_none())
        .map(str::to_string)
        .collect()
}

#[test]
fn keeps_an_agents_entry_until_its_bindings_are_gone_from_the_host_it_leaves() {
    let on = |target: &str| {
        format!(
            "targets:\n  a:\n    hosts: [ops-1.internal]\n  b:\n    hosts: [ops-2.internal]\nchannels:\n  support:\n    type: telegram\n    token: ${{SUPPORT_BOT_TOKEN}}\nagents:\n  support:\n    provider: openclaw\n    on: {target}\n    workspace: ~/agents/support\n    role: ./roles/support.md\n    listens: [support]\n"
        )
    };
    let f = Fleet::new(&on("a"));
    std::fs::create_dir_all(f.project.path("roles")).unwrap();
    std::fs::write(f.project.path("roles/support.md"), ROLE).unwrap();
    let config = |host: &str| f.home(host).join(".openclaw/openclaw.json");
    for host in ["ops-1.internal", "ops-2.internal"] {
        std::fs::create_dir_all(config(host).parent().unwrap()).unwrap();
        std::fs::write(
            config(host),
            "{\n  \"agents\": {\n    \"ownership\": \"explicit\"\n  }\n}\n",
        )
        .unwrap();
    }
    let run = |args: &[&str]| {
        f.escadre()
            .env("SUPPORT_BOT_TOKEN", "123456:example-token")
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(run(&["apply", "--yes"]).status.code(), Some(0));
    f.configure(&on("b"));
    // The second write to ops-1, whatever it is, fails.
    f.fail_write("ops-1.internal", 2);
    let failed = run(&["apply", "--yes", "--handover"]);
    assert_eq!(failed.status.code(), Some(1));
    assert!(
        String::from_utf8(failed.stderr)
            .unwrap()
            .contains("command failed on ops-1.internal: disk full")
    );
    let mut seen = f.writes("ops-1.internal");
    seen.push(std::fs::read_to_string(config("ops-1.internal")).unwrap());
    let agentless: Vec<Vec<String>> = seen.iter().map(|text| agentless_bindings(text)).collect();
    // Every file written to ops-1, then the one the failure left there.
    assert_eq!(agentless, vec![Vec::<String>::new(); seen.len()]);
    // The next run finishes the move.
    assert_eq!(
        run(&["apply", "--yes", "--handover"]).status.code(),
        Some(0)
    );
    let old: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(config("ops-1.internal")).unwrap()).unwrap();
    assert_eq!(
        old,
        serde_json::json!({ "agents": { "ownership": "explicit" } })
    );
    let new = std::fs::read_to_string(config("ops-2.internal")).unwrap();
    assert_eq!(agentless_bindings(&new), Vec::<String>::new());
    assert!(new.contains("\"agentId\": \"support\""));
}

#[test]
fn asks_for_a_handover_to_revert_a_move_that_failed_on_the_new_host() {
    let config = |support: &str, oncall: &str| {
        let agent = |name: &str, on: &str, listens: &str| {
            format!(
                "  {name}:\n    provider: openclaw\n    on: {on}\n    workspace: ~/agents/{name}\n    role: ./roles/support.md\n    listens: [{listens}]\n"
            )
        };
        format!(
            "targets:\n  a:\n    hosts: [ops-1.internal]\n  b:\n    hosts: [ops-2.internal]\nchannels:\n  s1:\n    type: telegram\n    token: ${{S1_TOKEN}}\n  s2:\n    type: telegram\n    token: ${{S2_TOKEN}}\nagents:\n{}{}",
            agent("support", "a", support),
            agent("oncall", "b", oncall)
        )
    };
    let f = Fleet::new(&config("s1, s2", ""));
    std::fs::create_dir_all(f.project.path("roles")).unwrap();
    std::fs::write(f.project.path("roles/support.md"), ROLE).unwrap();
    for host in ["ops-1.internal", "ops-2.internal"] {
        let file = f.home(host).join(".openclaw/openclaw.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(
            file,
            "{\n  \"agents\": {\n    \"ownership\": \"explicit\"\n  }\n}\n",
        )
        .unwrap();
    }
    let run = |args: &[&str]| {
        f.escadre()
            .env("S1_TOKEN", "111111:example-token")
            .env("S2_TOKEN", "222222:example-token")
            .args(args)
            .output()
            .unwrap()
    };
    assert_eq!(run(&["apply", "--yes"]).status.code(), Some(0));
    f.configure(&config("", "s1, s2"));
    // On ops-2: s1's account, s1's binding, s2's account, then s2's binding fails.
    f.fail_write("ops-2.internal", 4);
    assert_eq!(
        run(&["apply", "--yes", "--handover"]).status.code(),
        Some(1)
    );
    let on_ops_2 = f.read("ops-2.internal", ".openclaw/openclaw.json");
    assert!(on_ops_2.contains("\"comment\": \"escadre:s1\""));
    // Reverted: oncall's gateway on ops-2 may serve s1's bot, so that's a handover too.
    f.configure(&config("s1, s2", ""));
    let handover = |sign: &str, channel: &str, token: &str, line: u32| {
        format!(
            "  {sign} the bot behind {channel} ({token}) is held by oncall on openclaw at ops-2.internal  escadre.yaml:{line}:3\n    → stop the OpenClaw gateway on ops-2.internal, then run escadre apply --handover\n"
        )
    };
    let plan = run(&["plan"]);
    assert_eq!(plan.status.code(), Some(0));
    let stderr = String::from_utf8(plan.stderr).unwrap();
    assert!(
        stderr.starts_with(&format!(
            "{}{}",
            handover("!", "s1", "S1_TOKEN", 7),
            handover("!", "s2", "S2_TOKEN", 10)
        )),
        "{stderr}"
    );
    let stdout = String::from_utf8(plan.stdout).unwrap();
    assert!(
        stdout.contains(
            "      + listens  s1  (handover from oncall on openclaw at ops-2.internal)\n"
        ),
        "{stdout}"
    );
    let refused = run(&["apply", "--yes"]);
    assert_eq!(refused.status.code(), Some(1));
    assert!(
        String::from_utf8(refused.stderr)
            .unwrap()
            .starts_with(&handover("✕", "s1", "S1_TOKEN", 7))
    );
    assert_eq!(
        f.read("ops-2.internal", ".openclaw/openclaw.json"),
        on_ops_2,
        "nothing written"
    );
    assert_eq!(
        run(&["apply", "--yes", "--handover"]).status.code(),
        Some(0)
    );
    assert!(
        !f.read("ops-2.internal", ".openclaw/openclaw.json")
            .contains("escadre:s1")
    );
    assert!(
        f.read("ops-1.internal", ".openclaw/openclaw.json")
            .contains("\"comment\": \"escadre:s1\"")
    );
}

#[test]
fn refuses_one_value_for_a_slack_channels_two_tokens_before_writing_anything() {
    let p = openclaw_project(&CONFIG.replace("support, alerts", "support"));
    let run = |args: &[&str]| {
        p.escadre()
            .env("SLACK_BOT_TOKEN", "xoxb-1-example")
            .env("SLACK_APP_TOKEN", "xoxb-1-example")
            .args(args)
            .output()
            .unwrap()
    };
    let refused = "  ✕ channels.support uses one token twice (SLACK_BOT_TOKEN and SLACK_APP_TOKEN have the same value)  escadre.yaml:5:5\n    → set token to the bot token (xoxb-…) and app_token to the app-level token (xapp-…)\n";
    // Masked to one name, the file would never match its placeholder render: refused instead.
    for args in [&["plan"][..], &["apply", "--yes"]] {
        let out = run(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert_eq!(String::from_utf8(out.stdout).unwrap(), "", "{args:?}");
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains(refused), "{args:?}: {stderr}");
    }
    assert_eq!(
        std::fs::read_to_string(p.home.path().join(".openclaw/openclaw.json")).unwrap(),
        BEFORE
    );
    assert!(!p.path(".escadre/state.json").exists());
}
