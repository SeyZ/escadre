//! `plan --offline` end to end (M9 spec §6.2, §6.3, §9): §10's example after its first apply,
//! planned for §6.2's pull request with an `ssh` that fails on any call, API requests that can
//! reach only a closed port, no variable set and a `.env` that can't be parsed.

mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{Project, TOOLS, empty_project, project_with, temp_dir};
use escadre_claude_code::ClaudeCode;
use escadre_claude_managed_agents::ClaudeManagedAgents;
use escadre_core::{
    ApiAuth, ApiService, ProviderResolver, Registry, Render, inputs, load_config,
    resolve_config_with,
};
use escadre_openclaw::OpenClaw;
use escadre_provider::{HostInfo, Provider};
use serde_json::{Value, json};
use tempfile::TempDir;

/// §10's `escadre.yaml`, with the local backend.
const EXAMPLE: &str = r#"targets:
  ops:
    hosts: [agents-1.internal]
    user: deploy

channels:
  support:
    type: slack
    token: ${SLACK_BOT_TOKEN}
    app_token: ${SLACK_APP_TOKEN}

agents:
  support:
    provider: openclaw
    owner: "@acme/support"
    on: ops
    workspace: ~/agents/support
    model: anthropic/claude-opus-4-6
    role: ./roles/support.md
    listens: [support]

  reviewer:
    provider: claude-code
    owner: "@alice"
    audience: private
    on: ops
    workspace: ~/agents/reviewer
    role: ./roles/reviewer.md
    rights:
      allow: [files.read]
      deny: [shell]

  researcher:
    provider: claude-managed-agents
    owner: "@acme/research"
    model: claude-opus-5-5
    role: ./roles/researcher.md
    rights:
      allow: [web.search, web.fetch]
      deny: [shell, files.write]
"#;

const TRIAGER: &str = r#"
  triager:
    provider: claude-code
    owner: bob@acme.com
    on: ops
    workspace: ~/agents/triager
    role: ./roles/triager.md
    rights:
      deny: [shell]
"#;

/// §6.2's pull request: `reviewer` shared, `files.read` for `researcher`, and `triager`. Its
/// rewrite of `roles/reviewer.md` is `pull_request`'s.
fn pull_request() -> String {
    let config = EXAMPLE.replace("    audience: private\n", "").replace(
        "allow: [web.search, web.fetch]",
        "allow: [web.search, web.fetch, files.read]",
    );
    format!("{config}{TRIAGER}")
}

/// §6.2's plan.
const PLAN: &str = "
  ~ reviewer    claude-code            update  on ops  owned by @alice
      ~ audience  shared  (was private)
      ~ role
  ~ researcher  claude-managed-agents  update  owned by @acme/research
      + allow  files.read
  + triager     claude-code            create  on ops  owned by bob@acme.com
      + deny   shell

  1 to create, 2 to update
  Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.
";

/// What `validate` says of the example too: M6's warning about `researcher`'s rights, written at
/// `line` (38 in `EXAMPLE`, 37 in the pull request).
fn rights_warning(line: usize) -> String {
    format!("  ! researcher: claude-managed-agents support for rights, which a session can override, is experimental  escadre.yaml:{line}:5
    → start sessions with the agent's id and no agent_with_overrides, so they use its latest version
")
}

const NO_CHANGES: &str = "\n  No changes. escadre.yaml matches the recorded state.\n  Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.\n";

/// The built-ins the example uses, with `claude-managed-agents`'s API, as the CLI registers them.
struct Builtins(Vec<Arc<dyn Provider>>, Registry);

fn builtins() -> Builtins {
    let mut registry = Registry::new();
    registry.register_api(ApiService {
        provider: "claude-managed-agents",
        base_url: "https://api.anthropic.com",
        base_url_env: "ESCADRE_ANTHROPIC_BASE_URL",
        key_env: "ANTHROPIC_API_KEY",
        auth: ApiAuth::Bearer,
        routes: &["/v1/agents", "/v1/skills"],
    });
    Builtins(
        vec![
            Arc::new(ClaudeCode),
            Arc::new(OpenClaw),
            Arc::new(ClaudeManagedAgents::default()),
        ],
        registry,
    )
}

impl ProviderResolver for Builtins {
    fn builtins(&self) -> Vec<String> {
        self.0.iter().map(|p| p.name().to_string()).collect()
    }
    fn resolve(&self, name: &str) -> escadre_provider::Result<Option<Arc<dyn Provider>>> {
        Ok(self.0.iter().find(|p| p.name() == name).cloned())
    }
    fn api_service(&self, provider: &str) -> Option<ApiService> {
        self.1.service(provider)
    }
}

/// The records an apply of `p`'s config would leave, by hand: each agent's provider, target,
/// owner, audience, rights, `listens` and the digests `inputs` gives for that config. Offline
/// reads no resource; `support`'s Slack account is there so its bot has a holder.
fn recorded(p: &Project) -> Value {
    let path = p.path("escadre.yaml");
    let config = load_config(&path, "escadre.yaml").config.unwrap();
    let home = HostInfo {
        home: p.home.path().display().to_string(),
        env: Default::default(),
    };
    let resolution = resolve_config_with(&config, &builtins(), &home, Render::No);
    let mut agents = serde_json::Map::new();
    for agent in &resolution.agents {
        let mut record = json!({ "provider": agent.spec.provider });
        if let Some(target) = &agent.target {
            record["target"] = json!(target.name);
        }
        if let Some(owner) = &agent.owner {
            record["owner"] = json!(owner);
        }
        if !agent.audience.is_shared() {
            record["audience"] = json!(agent.audience.as_str());
        }
        record["rights"] =
            serde_json::to_value(escadre_core::RightsState::from_rights(&agent.spec.rights))
                .unwrap();
        let listens: Vec<&str> = agent.spec.channels.iter().map(|c| c.name()).collect();
        if !listens.is_empty() {
            record["listens"] = json!(listens);
        }
        record["inputs"] = json!(inputs(agent, &config, &builtins()));
        record["resources"] = json!({});
        agents.insert(agent.spec.name.clone(), record);
    }
    agents["support"]["resources"] = json!({
        "ssh://agents-1.internal/file:/home/deploy/.openclaw/openclaw.json#/channels/slack/accounts/support": {
            "label": "~/.openclaw/openclaw.json (slack account support)",
            "host": "agents-1.internal",
            "user": "deploy",
            "channel": "support",
            "bot": "SLACK_BOT_TOKEN",
            "vars": ["SLACK_BOT_TOKEN", "SLACK_APP_TOKEN"],
            "hash": escadre_core::hash_content("account")
        }
    });
    json!({ "version": 1, "agents": agents })
}

/// A checkout of the example after its first apply: its roles, `.escadre/state.json` as that
/// apply left it, a `.env` that can't be parsed, and an `ssh` on `PATH` that fails on any call.
struct Checkout {
    project: Project,
    bin: TempDir,
}

/// The fake `ssh`: logs its arguments to `$OFFLINE_SSH_LOG` and fails, as an unreachable host
/// would.
const FAILING_SSH: &str = "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$OFFLINE_SSH_LOG\"\necho \"ssh: connect to host: Connection refused\" >&2\nexit 255\n";

impl Checkout {
    fn new() -> Checkout {
        let project = project_with(EXAMPLE);
        for (role, text) in [
            (
                "support",
                "You help the support team with incoming questions. Answer in the thread, link the page of the docs that covers it, and say plainly when a question needs a person.\n",
            ),
            (
                "reviewer",
                "You review pull requests for correctness and clarity. Read the diff and the files it touches, then list concrete problems with their file and line.\n",
            ),
            (
                "researcher",
                "You research questions for the team. Search the web, read the sources, and answer with links to what you used.\n",
            ),
            (
                "triager",
                "You triage new issues. Label each one and ask for what's missing.\n",
            ),
        ] {
            std::fs::create_dir_all(project.path("roles")).unwrap();
            std::fs::write(project.path(&format!("roles/{role}.md")), text).unwrap();
        }
        let state = serde_json::to_string_pretty(&recorded(&project)).unwrap() + "\n";
        std::fs::create_dir_all(project.path(".escadre")).unwrap();
        std::fs::write(project.path(".escadre/state.json"), state).unwrap();
        // Read, it would be `dotenv/syntax`; its value would be the canary.
        std::fs::write(
            project.path(".env"),
            "SLACK_BOT_TOKEN=xoxb-canary-0c1d\nnot a line\n",
        )
        .unwrap();
        let bin = temp_dir();
        let ssh = bin.path().join("ssh");
        std::fs::write(&ssh, FAILING_SSH).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        Checkout { project, bin }
    }

    /// Applies §6.2's pull request to the checkout.
    fn pull_request(&self) {
        std::fs::write(self.project.path("escadre.yaml"), pull_request()).unwrap();
        std::fs::write(
            self.project.path("roles/reviewer.md"),
            "You review pull requests for correctness, clarity and tests.\n",
        )
        .unwrap();
    }

    fn ssh_log(&self) -> PathBuf {
        self.bin.path().join("ssh.log")
    }

    /// `escadre <args>` with the failing `ssh` first on `PATH` and no variable a config uses.
    fn escadre(&self, args: &[&str]) -> assert_cmd::Command {
        let path = format!("{}:{}", self.bin.path().display(), common::system_path());
        let mut cmd = self.project.escadre();
        cmd.env("PATH", path)
            .env("OFFLINE_SSH_LOG", self.ssh_log())
            .env_remove("GITHUB_TOKEN")
            .args(args);
        cmd
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_default()
}

#[test]
fn plans_a_pull_request_offline_without_reaching_a_host_an_account_or_env() {
    let c = Checkout::new();
    c.pull_request();
    let state = c.project.read(".escadre/state.json");
    c.escadre(&["plan", "--offline"])
        .assert()
        .code(0)
        .stdout(PLAN)
        .stderr(rights_warning(37));
    assert_eq!(read(&c.ssh_log()), "", "plan --offline ran ssh");
    assert_eq!(c.project.read(".escadre/state.json"), state);
    assert!(!c.project.path(".escadre/state.lock").exists());

    // With the account's key set, it still asks nothing of the account.
    let key = ("ANTHROPIC_API_KEY", "sk-ant-canary-6a2e");
    c.escadre(&["plan", "--offline"])
        .env(key.0, key.1)
        .assert()
        .code(0)
        .stdout(PLAN)
        .stderr(rights_warning(37));
    assert_eq!(read(&c.ssh_log()), "", "plan --offline ran ssh");

    // Online, the same checkout reads `.env`, runs `ssh` and asks the account.
    let out = c.escadre(&["plan"]).env(key.0, key.1).output().unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains(".env line 2: expected NAME=value"),
        "{stderr}"
    );
    assert!(
        stderr.contains("can't reach http://127.0.0.1:9"),
        "{stderr}"
    );
    assert_ne!(read(&c.ssh_log()), "");
    assert!(!stderr.contains("xoxb-canary-0c1d"), "{stderr}");
}

/// §6.2's plan as `plan --offline --json` prints it.
const DOCUMENT: &str = r#"{
  "version": 1,
  "command": "plan",
  "offline": true,
  "ok": true,
  "diagnostics": [
    {
      "severity": "warning",
      "code": "claude-managed-agents/experimental",
      "message": "claude-managed-agents support for rights, which a session can override, is experimental",
      "fix": "start sessions with the agent's id and no agent_with_overrides, so they use its latest version",
      "agent": "researcher",
      "path": [
        "agents",
        "researcher",
        "rights"
      ],
      "location": {
        "file": "escadre.yaml",
        "line": 37,
        "col": 5
      }
    }
  ],
  "changes": [
    {
      "agent": "reviewer",
      "provider": "claude-code",
      "target": "ops",
      "owner": "@alice",
      "audience": "shared",
      "action": "update",
      "afterCreate": false,
      "ownership": [
        {
          "sign": "~",
          "key": "audience",
          "value": "shared",
          "was": "private"
        }
      ],
      "inputs": [
        "role"
      ],
      "rights": [],
      "resources": []
    },
    {
      "agent": "researcher",
      "provider": "claude-managed-agents",
      "owner": "@acme/research",
      "audience": "shared",
      "action": "update",
      "afterCreate": false,
      "rights": [
        {
          "sign": "+",
          "level": "allow",
          "right": "files.read"
        }
      ],
      "resources": []
    },
    {
      "agent": "triager",
      "provider": "claude-code",
      "target": "ops",
      "owner": "bob@acme.com",
      "audience": "shared",
      "action": "create",
      "afterCreate": false,
      "rights": [
        {
          "sign": "+",
          "level": "deny",
          "right": "shell"
        }
      ],
      "resources": []
    }
  ],
  "summary": {
    "create": 1,
    "update": 2,
    "destroy": 0
  }
}
"#;

#[test]
fn says_offline_true_right_after_command_in_json() {
    let c = Checkout::new();
    c.pull_request();
    c.escadre(&["plan", "--offline", "--json"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(DOCUMENT);
    assert_eq!(read(&c.ssh_log()), "");

    // Only `plan --offline` documents say it, a failed one too.
    let out = c.escadre(&["plan", "--json"]).output().unwrap();
    let document: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert!(document.get("offline").is_none());
    std::fs::write(c.project.path("escadre.yaml"), "agents: [\n").unwrap();
    let out = c
        .escadre(&["plan", "--offline", "--json"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(
        stdout.starts_with("{\n  \"version\": 1,\n  \"command\": \"plan\",\n  \"offline\": true,\n  \"ok\": false,\n"),
        "{stdout}"
    );
}

#[test]
fn says_nothing_changed_once_the_config_matches_the_recorded_state() {
    let c = Checkout::new();
    c.escadre(&["plan", "--offline"])
        .assert()
        .code(0)
        .stdout(NO_CHANGES)
        .stderr(rights_warning(38));
    assert_eq!(read(&c.ssh_log()), "");
}

#[test]
fn reads_the_inputs_a_real_apply_recorded_and_asks_for_them_without_team_features() {
    let owned = "agents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    workspace: ./ws\n    role: ./reviewer.md\n";
    let p = project_with(owned);
    p.escadre().args(["apply", "--yes"]).assert().success();
    p.escadre()
        .args(["plan", "--offline"])
        .assert()
        .code(0)
        .stderr("")
        .stdout(NO_CHANGES);
    std::fs::write(p.path("reviewer.md"), "Review pull requests twice.\n").unwrap();
    p.escadre()
        .args(["plan", "--offline"])
        .assert()
        .code(0)
        .stdout("\n  ~ reviewer  claude-code  update  owned by @alice\n      ~ role\n\n  1 to update\n  Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.\n");

    // An M8 state: no owner, so no inputs.
    let p = project_with(&owned.replace("    owner: \"@alice\"\n", ""));
    p.escadre().args(["apply", "--yes"]).assert().success();
    p.escadre()
        .args(["plan", "--offline"])
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  ~ reviewer  claude-code  update\n      ? inputs  (not recorded by the last apply)\n\n  1 to update\n  Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.\n");
}

#[test]
fn colors_the_offline_line_with_force_color() {
    let c = Checkout::new();
    c.escadre(&["plan", "--offline"])
        .env_remove("NO_COLOR")
        .env("FORCE_COLOR", "1")
        .assert()
        .code(0)
        .stdout("\n  No changes. escadre.yaml matches the recorded state.\n  \x1b[2mOffline: compared escadre.yaml with the recorded state only. No host, account or file was read.\x1b[22m\n");
}

#[test]
fn accepts_offline_on_plan_only() {
    let p = empty_project();
    std::fs::write(p.path("escadre.yaml"), "agents: {}\n").unwrap();
    p.escadre()
        .args(["plan", "--help"])
        .assert()
        .code(0)
        .stdout(predicates::str::contains(
            "      --offline        Compare with the recorded state only, without reaching any host or account\n",
        ));
    for command in ["drift", "apply", "destroy", "validate", "status", "doctor"] {
        p.escadre()
            .args([command, "--offline"])
            .assert()
            .code(1)
            .stdout("")
            .stderr(predicates::str::contains("unexpected argument '--offline'"));
    }
}

/// The example plugin at `{real}` behind a filter that logs every request Escadre sends it to
/// `{log}` and stops it, failing the request, at the first `inspect`, `render` or `read`. It
/// prints the values of `GITHUB_TOKEN` (set in the environment) and of `NOTES_TOKEN` (set only in
/// `.env`) as it starts. Plugins start with no environment but `PATH`, so the paths are written in.
const SEALED_PLUGIN: &str = r#"#!/bin/sh
echo "boot: ghp-env-canary-41aa notes-canary-5b2e" >&2
awk -v out="{log}" '{ print >> out; fflush(out) } /"method":"(inspect|render|read)"/ { exit 1 } { print; fflush() }' | "{real}"
"#;

#[test]
fn never_asks_a_community_provider_to_inspect_render_or_read() {
    let notes = "  notes:\n    command: npx\n    env:\n      NOTES_TOKEN: ${NOTES_TOKEN}\n";
    let p = project_with(&format!(
        "{TOOLS}{notes}agents:\n  a:\n    provider: example\n    owner: \"@alice\"\n    workspace: ./a\n    role: ./reviewer.md\n"
    ));
    std::fs::write(p.path(".env"), "NOTES_TOKEN=notes-canary-5b2e\n").unwrap();
    let bin = temp_dir();
    let real = std::env::current_exe().unwrap();
    let real = real
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("examples/escadre-provider-example");
    assert!(
        real.is_file(),
        "{} is missing: run `cargo test -p escadre`",
        real.display()
    );
    let log = bin.path().join("requests.log");
    let plugin = bin.path().join("escadre-provider-example");
    let script = SEALED_PLUGIN
        .replace("{log}", &log.display().to_string())
        .replace("{real}", &real.display().to_string());
    std::fs::write(&plugin, script).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&plugin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let run = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.env(
            "PATH",
            format!("{}:{}", bin.path().display(), common::system_path()),
        )
        .env("GITHUB_TOKEN", "ghp-env-canary-41aa")
        .args(args);
        cmd
    };
    // Offline masks with the environment's values only: `.env` is never opened (DECISIONS 129
    // R1), so its value isn't known to be one.
    run(&["plan", "--offline"])
        .assert()
        .code(0)
        .stderr("boot: ${GITHUB_TOKEN} notes-canary-5b2e\n")
        .stdout("\n  + a  example  create  owned by @alice\n\n  1 to create\n  Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.\n");
    let methods: Vec<String> = read(&log)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter_map(|request| request["method"].as_str().map(str::to_string))
        .collect();
    assert_eq!(methods, ["initialize", "check", "materializes"]);

    // `plan` reads `.env` and masks its value too, then renders the agent, which the filter
    // refuses.
    let out = run(&["plan"]).output().unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.starts_with("boot: ${GITHUB_TOKEN} ${NOTES_TOKEN}\n"),
        "{stderr}"
    );
    assert!(read(&log).contains("\"method\":\"render\""));
}

/// `plan --offline --json` when the recorded state names a provider that isn't installed: no
/// `changes`.
const UNAVAILABLE: &str = r#"{
  "version": 1,
  "command": "plan",
  "offline": true,
  "ok": false,
  "diagnostics": [
    {
      "severity": "error",
      "code": "provider/unavailable",
      "message": "provider \"nonexistent\" isn't available for ghost",
      "fix": "install escadre-provider-nonexistent, or remove ghost from .escadre/state.json",
      "agent": "ghost"
    }
  ]
}
"#;

/// Exit codes as `plan`'s: an error offline finds prints no plan and exits 1, so a pull
/// request's check fails.
#[test]
fn fails_like_plan_when_offline_finds_an_error() {
    let p = project_with(
        "agents:\n  reviewer:\n    provider: claude-code\n    owner: \"@alice\"\n    workspace: ./ws\n    role: ./reviewer.md\n",
    );
    p.escadre().args(["apply", "--yes"]).assert().success();
    // A record of a provider that isn't installed here.
    let mut state: Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    let rights = state["agents"]["reviewer"]["rights"].clone();
    state["agents"]["ghost"] =
        json!({ "provider": "nonexistent", "rights": rights, "resources": {} });
    std::fs::write(
        p.path(".escadre/state.json"),
        serde_json::to_string_pretty(&state).unwrap(),
    )
    .unwrap();
    p.escadre()
        .args(["plan", "--offline"])
        .assert()
        .code(1)
        .stdout("")
        .stderr("  ✕ ghost: provider \"nonexistent\" isn't available for ghost\n    → install escadre-provider-nonexistent, or remove ghost from .escadre/state.json\n");
    p.escadre()
        .args(["plan", "--offline", "--json"])
        .assert()
        .code(1)
        .stderr("")
        .stdout(UNAVAILABLE);
}

/// Offline keeps the config's channel warnings and `owner/missing`, in `plan`'s order.
#[test]
fn keeps_the_configs_channel_warnings_and_owner_missing_offline() {
    let p = project_with(
        "people: {}\nchannels:\n  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n    users: [123456789]\nagents:\n  support:\n    provider: hermes\n    role: ./reviewer.md\n    listens: [alerts]\n",
    );
    p.escadre()
        .args(["plan", "--offline"])
        .assert()
        .code(0)
        .stdout("\n  + support  hermes  create\n      + listens  alerts\n\n  1 to create\n  Offline: compared escadre.yaml with the recorded state only. No host, account or file was read.\n")
        .stderr("  ! support: hermes support for channels through one gateway per profile is experimental  escadre.yaml:11:15\n    → test it after apply, or remove alerts from listens\n  ! support has no owner  escadre.yaml:8:3\n    → add owner: \"@you\" or owner: you@example.com to each agent\n");
}
