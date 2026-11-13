//! `provider: hermes` end to end (M5 spec §4.5, §10), locally and through the fake `ssh`.

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use common::{Fleet, Project, project_with, system_path};

/// The §4.5 example.
const CONFIG: &str = "tools:\n  github:\n    command: npx\n    args: [\"-y\", \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n\nchannels:\n  help:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n    users: [U024BE7LH, U0G9QF9C6]\n\nagents:\n  support:\n    provider: hermes\n    model: anthropic/claude-opus-4.6\n    role: ./roles/support.md\n    skills: [./skills/triage]\n    tools: [github]\n    rights:\n      deny: [shell]\n    listens: [help]\n";
const ROLE: &str = "Answer support questions.\n";
const SKILL: &str = "# Triage\n\nSort incoming requests.\n";
/// The user's line in the profile's `.env`.
const KEY_LINE: &str = "OPENROUTER_API_KEY=sk-or-example\n";
const VALUES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
    ("GITHUB_TOKEN", "ghp_example0000"),
];
const PROFILE: &str = ".hermes/profiles/support";

/// §4.5's `config.yaml` with `home` for `/home/me` and `token` as the tool's value.
fn config_yaml(home: &str, token: &str) -> String {
    let messaging = r#"["file", "web", "vision", "image_gen", "tts", "browser", "skills", "todo", "cronjob", "send_message"]"#;
    format!(
        "# BEGIN escadre:settings\nmodel:\n  default: \"anthropic/claude-opus-4.6\"\nskills:\n  external_dirs: [\"{home}/.hermes/profiles/support/escadre-skills\"]\nplatform_toolsets:\n  cli: [\"file\", \"web\", \"browser\", \"vision\", \"image_gen\", \"skills\", \"todo\", \"cronjob\"]\n  telegram: {messaging}\n  discord: {messaging}\n  whatsapp: {messaging}\n  slack: {messaging}\n  signal: {messaging}\nmcp_servers:\n  github:\n    command: \"npx\"\n    args: [\"-y\", \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: \"{token}\"\n# END escadre:settings\n"
    )
}

/// §4.5's `.env` after apply.
const ENV_AFTER: &str = "OPENROUTER_API_KEY=sk-or-example\n\n# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-1-example\nSLACK_APP_TOKEN=xapp-1-example\nSLACK_ALLOWED_USERS=U024BE7LH,U0G9QF9C6\n# END escadre:channels.help\n";

/// §4.5's stderr for `plan`.
const WARNINGS: &str = "  ! support: hermes support for channels through one gateway per profile is experimental  escadre.yaml:24:15
    → test it after apply, or remove help from listens
  ! support: hermes support for turning off toolsets is experimental  escadre.yaml:23:7
    → after apply, check that support still has the tools it needs, MCP tools included
  ! support: hermes support for sharing config.yaml with Hermes is experimental  escadre.yaml:16:3
    → after apply, check that hermes -p support starts and that escadre drift stays clean
  ! support: profile support stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN, GITHUB_TOKEN, OPENROUTER_API_KEY  escadre.yaml:16:3
    → keep ~/.hermes/profiles/support readable only by you (Escadre writes its files there with mode 600)
";
const PLAN: &str =
    "\n  + support  hermes  create\n      + deny   shell\n      + listens  help\n\n  1 to create\n";

/// Roles and skills of the project in `dir`.
fn sources(dir: &Path) {
    std::fs::create_dir_all(dir.join("roles")).unwrap();
    std::fs::write(dir.join("roles/support.md"), ROLE).unwrap();
    std::fs::create_dir_all(dir.join("skills/triage")).unwrap();
    std::fs::write(dir.join("skills/triage/SKILL.md"), SKILL).unwrap();
}

/// An existing profile in `home` whose `.env` holds your key, and no `config.yaml`.
fn existing_profile(home: &Path) {
    std::fs::create_dir_all(home.join(PROFILE)).unwrap();
    std::fs::write(home.join(PROFILE).join(".env"), KEY_LINE).unwrap();
}

fn hermes_project(config: &str) -> Project {
    let p = project_with(config);
    sources(p.dir.path());
    existing_profile(p.home.path());
    p
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

/// A command's exit code, stdout and stderr.
type Outcome = (Option<i32>, String, String);

fn run(cmd: &mut assert_cmd::Command) -> Outcome {
    let out = cmd.output().unwrap();
    (
        out.status.code(),
        String::from_utf8(out.stdout).unwrap(),
        String::from_utf8(out.stderr).unwrap(),
    )
}

/// A `hermes` that records each call in `called` and fails. First on `PATH`, it leaves no real
/// `hermes` reachable, and running it fails the test: Escadre must never run `hermes`.
fn tripwire(called: &Path) -> String {
    format!(
        "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 1\n",
        called.display()
    )
}

/// A directory holding only the tripwire `hermes`, the file it records calls in, and a `PATH`
/// with that directory ahead of the system's tools.
fn tripwire_path() -> (tempfile::TempDir, PathBuf, std::ffi::OsString) {
    let bin = tempfile::TempDir::new().unwrap();
    let called = bin.path().join("hermes.called");
    let hermes = bin.path().join("hermes");
    std::fs::write(&hermes, tripwire(&called)).unwrap();
    std::fs::set_permissions(&hermes, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut path = std::ffi::OsString::from(bin.path());
    path.push(":");
    path.push(system_path());
    (bin, called, path)
}

/// Puts the tripwire `hermes` next to `f`'s fake `ssh`, so neither this machine nor a host
/// reaches a real one, and returns the file it records calls in.
fn tripwire_on(f: &Fleet) -> PathBuf {
    let called = f.root.path().join("hermes.called");
    f.install("hermes", &tripwire(&called));
    called
}

#[test]
fn applies_the_hermes_example_end_to_end() {
    let p = hermes_project(CONFIG);
    let (_bin, called, path) = tripwire_path();
    let escadre = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.env("PATH", &path)
            .envs(VALUES.iter().copied())
            .args(args);
        cmd
    };
    escadre(&["validate"])
        .assert()
        .code(0)
        .stderr("  ! support: hermes support for channels through one gateway per profile is experimental  escadre.yaml:24:15\n    → test it after apply, or remove help from listens\n  ! support: hermes support for turning off toolsets is experimental  escadre.yaml:23:7\n    → after apply, check that support still has the tools it needs, MCP tools included\n")
        .stdout("\n  ✓ escadre.yaml is valid (1 agent)\n");
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(WARNINGS)
        .stdout(PLAN);
    let (code, stdout, _) = run(&mut escadre(&["apply", "--yes"]));
    assert_eq!(code, Some(0));
    assert!(
        stdout.ends_with("\n  ✓ support  hermes  created\n      → start its gateway with hermes -p support gateway\n\n  Done. 1 created.\n"),
        "{stdout}"
    );
    let home = p.home.path().to_string_lossy().into_owned();
    let profile = p.home.path().join(PROFILE);
    let read = |name: &str| std::fs::read_to_string(profile.join(name)).unwrap();
    assert_eq!(read("config.yaml"), config_yaml(&home, "ghp_example0000"));
    assert_eq!(read(".env"), ENV_AFTER);
    assert_eq!(
        read("SOUL.md"),
        format!("<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\n{ROLE}")
    );
    assert_eq!(read("escadre-skills/triage/SKILL.md"), SKILL);
    for file in [
        "config.yaml",
        ".env",
        "SOUL.md",
        "escadre-skills/triage/SKILL.md",
    ] {
        assert_eq!(mode(&profile.join(file)), 0o600, "{file}");
    }
    for dir in ["escadre-skills", "escadre-skills/triage"] {
        assert_eq!(mode(&profile.join(dir)), 0o700, "{dir}");
    }
    // State hashes the placeholder render and names the bot; it holds no value.
    let state = p.read(".escadre/state.json");
    for (_, value) in VALUES {
        assert!(!state.contains(value));
    }
    let state: serde_json::Value = serde_json::from_str(&state).unwrap();
    let resources = &state["agents"]["support"]["resources"];
    let settings = &resources[format!("file:{home}/{PROFILE}/config.yaml#escadre:settings")];
    let placeholder = config_yaml(&home, "${GITHUB_TOKEN}");
    let inner = placeholder
        .strip_prefix("# BEGIN escadre:settings\n")
        .and_then(|t| t.strip_suffix("# END escadre:settings\n"))
        .unwrap();
    assert_eq!(settings["hash"], escadre_core::hash_content(inner));
    assert_eq!(settings["vars"], serde_json::json!(["GITHUB_TOKEN"]));
    let channel = &resources[format!("file:{home}/{PROFILE}/.env#escadre:channels.help")];
    assert_eq!(channel["channel"], "help");
    assert_eq!(channel["bot"], "SLACK_BOT_TOKEN");
    assert_eq!(
        channel["hash"],
        escadre_core::hash_content(
            "SLACK_BOT_TOKEN=${SLACK_BOT_TOKEN}\nSLACK_APP_TOKEN=${SLACK_APP_TOKEN}\nSLACK_ALLOWED_USERS=U024BE7LH,U0G9QF9C6\n"
        )
    );
    escadre(&["plan"])
        .assert()
        .code(0)
        .stdout("\n  No changes. Your agents match escadre.yaml.\n");
    escadre(&["drift"])
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
    let (code, stdout, _) = run(&mut escadre(&["destroy", "--yes"]));
    assert_eq!(code, Some(0));
    assert!(
        stdout.ends_with("  ✓ support  hermes  destroyed\n      → stop the gateway you started with hermes -p support gateway\n\n  Done. 1 destroyed.\n"),
        "{stdout}"
    );
    // Your line is back; the profile and what Hermes keeps there stay.
    assert_eq!(read(".env"), KEY_LINE);
    for gone in ["config.yaml", "SOUL.md", "escadre-skills"] {
        assert!(!profile.join(gone).exists(), "{gone}");
    }
    let state: serde_json::Value = serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    assert_eq!(state["released"][0]["bot"], "SLACK_BOT_TOKEN");
    assert_eq!(state["released"][0]["provider"], "hermes");
    assert!(!called.exists(), "Escadre ran hermes");
}

#[test]
fn applies_the_hermes_example_on_a_host() {
    let remote = CONFIG
        .replace(
            "tools:\n",
            "targets:\n  ops:\n    hosts: [ops-1.internal]\ntools:\n",
        )
        .replace(
            "    provider: hermes\n",
            "    provider: hermes\n    on: ops\n",
        );
    let f = Fleet::new(&remote);
    let called = tripwire_on(&f);
    sources(f.project.dir.path());
    existing_profile(&f.home("ops-1.internal"));
    let escadre = |args: &[&str]| {
        let mut cmd = f.escadre();
        cmd.envs(VALUES.iter().copied()).args(args);
        cmd
    };
    escadre(&["plan"])
        .assert()
        .code(0)
        .stderr(
            WARNINGS
                .replace("escadre.yaml:24:15", "escadre.yaml:28:15")
                .replace("escadre.yaml:23:7", "escadre.yaml:27:7")
                .replace("escadre.yaml:16:3", "escadre.yaml:19:3")
                .replace(
                    "  ! support: hermes support for sharing",
                    "  ! support on ops-1.internal: hermes support for sharing",
                )
                .replace(
                    "  ! support: profile support",
                    "  ! support on ops-1.internal: profile support",
                ),
        )
        .stdout(PLAN.replace("hermes  create\n", "hermes  create  on ops\n"));
    let (code, stdout, _) = run(&mut escadre(&["apply", "--yes"]));
    assert_eq!(code, Some(0));
    assert!(
        stdout.ends_with("\n  ✓ support  hermes  created  on ops\n      → on ops-1.internal: start its gateway with hermes -p support gateway\n\n  Done. 1 created.\n"),
        "{stdout}"
    );
    let host_home = f.home("ops-1.internal").to_string_lossy().into_owned();
    assert_eq!(
        f.read("ops-1.internal", &format!("{PROFILE}/config.yaml")),
        config_yaml(&host_home, "ghp_example0000")
    );
    assert_eq!(
        f.read("ops-1.internal", &format!("{PROFILE}/.env")),
        ENV_AFTER
    );
    let profile = f.home("ops-1.internal").join(PROFILE);
    for file in [
        "config.yaml",
        ".env",
        "SOUL.md",
        "escadre-skills/triage/SKILL.md",
    ] {
        assert_eq!(mode(&profile.join(file)), 0o600, "{file}");
    }
    assert_eq!(mode(&profile.join("escadre-skills/triage")), 0o700);
    assert!(
        !f.project
            .home
            .path()
            .join(".hermes/profiles/support/SOUL.md")
            .exists()
    );
    escadre(&["drift"])
        .assert()
        .code(0)
        .stdout("\n  No drift. Everything matches the last apply.\n");
    let (code, _, _) = run(&mut escadre(&["destroy", "--yes"]));
    assert_eq!(code, Some(0));
    assert_eq!(
        f.read("ops-1.internal", &format!("{PROFILE}/.env")),
        KEY_LINE
    );
    assert!(!called.exists(), "Escadre ran hermes");
}

/// A hermes agent with only a role, at line 3 of its config.
const BARE: &str = "agents:\n  support:\n    provider: hermes\n    role: ./roles/support.md\n";

#[test]
fn writes_the_profile_where_hermes_home_says() {
    let p = project_with(BARE);
    sources(p.dir.path());
    let root = tempfile::TempDir::new().unwrap();
    let root_path = root.path().to_string_lossy().into_owned();
    let escadre = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.env("HERMES_HOME", &root_path).args(args);
        cmd
    };
    let (code, stdout, stderr) = run(&mut escadre(&["plan"]));
    assert_eq!(
        (code, stdout.as_str()),
        (Some(0), "\n  + support  hermes  create\n\n  1 to create\n")
    );
    // A profile Escadre creates, a config it shares, and no key yet: warnings, unlocated (no channels).
    assert_eq!(
        stderr,
        format!(
            "  ! support: hermes support for profiles created without hermes profile create is experimental\n    → after apply, run hermes -p support once to check that it starts\n  ! support: hermes support for sharing config.yaml with Hermes is experimental\n    → after apply, check that hermes -p support starts and that escadre drift stays clean\n  ! support: profile support has no model API key or sign-in yet\n    → add your API key to {root_path}/profiles/support/.env, outside Escadre's block\n"
        )
    );
    assert_eq!(run(&mut escadre(&["apply", "--yes"])).0, Some(0));
    let profile = root.path().join("profiles/support");
    assert!(profile.join("SOUL.md").is_file());
    assert_eq!(mode(&profile), 0o700, "Escadre created the profile");
    assert_eq!(mode(&root.path().join("profiles")), 0o700);
    assert!(!p.home.path().join(".hermes").exists());
}

#[test]
fn refuses_a_relative_hermes_home_or_a_profile_as_hermes_home() {
    let p = project_with(BARE);
    sources(p.dir.path());
    let profile = p.home.path().join(".hermes/profiles/work");
    for (home, error) in [
        (
            "hermes".to_string(),
            "  ✕ support: HERMES_HOME on this host isn't an absolute path  escadre.yaml:2:3\n    → set it to an absolute path\n",
        ),
        (
            profile.to_string_lossy().into_owned(),
            "  ✕ support: HERMES_HOME on this host points at a profile (~/.hermes/profiles/work)  escadre.yaml:2:3\n    → point it at Hermes's root (~/.hermes), or unset it\n",
        ),
    ] {
        for command in ["validate", "plan"] {
            p.escadre()
                .env("HERMES_HOME", &home)
                .arg(command)
                .assert()
                .code(1)
                .stdout("")
                .stderr(error);
        }
    }
    assert!(!p.home.path().join(".hermes").exists());
}

const CANARIES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-canary-4f1d9c"),
    ("SLACK_APP_TOKEN", "xapp-canary-77ab01"),
    ("ALERTS_BOT_TOKEN", "1234:canary-telegram-9e2"),
    ("GITHUB_TOKEN", "ghp_canary_5e8a3b0c"),
];

fn assert_no_canary(what: &str, text: &str) {
    for (_, value) in CANARIES {
        assert!(!text.contains(value), "{what} shows {value}:\n{text}");
    }
}

/// Every file under `dir`, relative to it, with its content.
fn files_under(dir: &Path) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(next) = stack.pop() {
        for entry in std::fs::read_dir(&next).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path
                    .strip_prefix(dir)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                found.push((relative, std::fs::read_to_string(&path).unwrap_or_default()));
            }
        }
    }
    found.sort();
    found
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

/// The §4.5 example with M4's canaries and a Telegram channel too (so a destroy's first write
/// still holds a token), on a profile Escadre creates, on this machine or on target `ops`
/// (`ops-1.internal`, next to target `echo` on `echo.internal`), with the tripwire `hermes`.
struct Sweep {
    f: Fleet,
    /// What `f` started with.
    config: String,
    remote: bool,
    /// The canaries come from `.env`, not from the environment.
    through_dotenv: bool,
    /// Where the tripwire `hermes` records a call.
    called: PathBuf,
}

impl Sweep {
    fn new(remote: bool, through_dotenv: bool) -> Sweep {
        let mut config = CONFIG
            .replace(
                "\nagents:",
                "  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n    users: [123456789]\n\nagents:",
            )
            .replace("listens: [help]", "listens: [help, alerts]");
        if remote {
            config = format!(
                "targets:\n  ops:\n    hosts: [ops-1.internal]\n  echo:\n    hosts: [echo.internal]\n{}",
                config.replace(
                    "    provider: hermes\n",
                    "    provider: hermes\n    on: ops\n"
                )
            );
        }
        let f = Fleet::new(&config);
        let called = tripwire_on(&f);
        sources(f.project.dir.path());
        if through_dotenv {
            let lines: String = CANARIES.iter().map(|(k, v)| format!("{k}={v}\n")).collect();
            std::fs::write(f.project.path(".env"), lines).unwrap();
        }
        Sweep {
            f,
            config,
            remote,
            through_dotenv,
            called,
        }
    }

    /// `escadre <args>`: exit code, stdout and stderr, which show no canary. With `--json`,
    /// stdout is one document and stderr is empty.
    fn run(&self, args: &[&str]) -> Outcome {
        let mut cmd = self.f.escadre();
        if self.through_dotenv {
            cmd.env_remove("GITHUB_TOKEN");
        } else {
            cmd.envs(CANARIES.iter().copied());
        }
        let (code, stdout, stderr) = run(cmd.args(args));
        assert_no_canary(&format!("{args:?} stdout"), &stdout);
        assert_no_canary(&format!("{args:?} stderr"), &stderr);
        if args.contains(&"--json") {
            assert_eq!(stderr, "", "{args:?}");
            serde_json::from_str::<serde_json::Value>(&stdout).unwrap();
        }
        (code, stdout, stderr)
    }

    /// The home the agent's profile is in.
    fn home(&self) -> PathBuf {
        if self.remote {
            self.f.home("ops-1.internal")
        } else {
            self.f.project.home.path().to_path_buf()
        }
    }

    /// After an apply of `agent`: the values are in its profile's `.env` and `config.yaml` only,
    /// every file under `~/.hermes` is private, every directory Escadre created on the way is
    /// too, and state holds no value.
    fn assert_values_written(&self, agent: &str) {
        let home = self.home();
        let profile = format!(".hermes/profiles/{agent}");
        let holding: Vec<String> = files_under(&home)
            .into_iter()
            .filter(|(_, content)| CANARIES.iter().any(|(_, v)| content.contains(v)))
            .map(|(path, _)| path)
            .collect();
        assert_eq!(
            holding,
            [format!("{profile}/.env"), format!("{profile}/config.yaml")]
        );
        for (file, _) in files_under(&home.join(".hermes")) {
            assert_eq!(mode(&home.join(".hermes").join(&file)), 0o600, "{file}");
        }
        for dir in [
            ".hermes".to_string(),
            ".hermes/profiles".to_string(),
            profile.clone(),
            format!("{profile}/escadre-skills"),
            format!("{profile}/escadre-skills/triage"),
        ] {
            assert_eq!(mode(&home.join(&dir)), 0o700, "{dir}");
        }
        assert_no_canary("state.json", &self.f.project.read(".escadre/state.json"));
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

    /// `args` fail on `host`, which answers a write holding a token with its content, and the
    /// error shows that content with every value masked, in text and in `--json`.
    fn fail_with_masked_content(&self, args: &[&str], host: &str, start: &str, masked: &[&str]) {
        let (code, _, stderr) = self.run(args);
        assert_eq!(code, Some(1));
        let failed = format!("command failed on {host}: {start}");
        assert!(
            stderr.contains(&format!("  ✕ support on {host}: {failed}")),
            "{stderr}"
        );
        for masked in masked {
            assert!(stderr.contains(masked), "{stderr}");
        }
        let (code, stdout, _) = self.run(&[args, &["--json"]].concat());
        assert_eq!(code, Some(1));
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        let errors = errors(&document);
        assert_eq!(errors.len(), 1, "{stdout}");
        assert!(errors[0].starts_with(&failed), "{stdout}");
        for masked in masked {
            assert!(errors[0].contains(masked), "{stdout}");
        }
    }

    /// A destroy on `ops-1.internal` while it answers a write holding a token with its content:
    /// destroy resolves no value, and phase 2's first write (the Telegram block taken out, the
    /// Slack one left) still shows masked.
    fn fail_to_destroy_on_an_echoing_host(&self) {
        self.f.echo_writes("ops-1.internal");
        self.fail_with_masked_content(
            &["destroy", "--yes"],
            "ops-1.internal",
            "# BEGIN escadre:channels.help SLACK_BOT_TOKEN=${SLACK_BOT_TOKEN} SLACK_APP_TOKEN=${SLACK_APP_TOKEN} SLACK_ALLOWED_USERS=U024BE7LH,U0G9QF9C6 # END escadre:channels.help",
            &[],
        );
        self.f.stop_echoing("ops-1.internal");
    }

    /// Moves the agent to `echo.internal`: its first write holding a value, the `config.yaml`
    /// block, fails there with its content, masked. The last destroy left the bots' tombstones,
    /// so this apply hands them over.
    fn fail_on_echo(&self) {
        self.f
            .configure(&self.config.replace("on: ops", "on: echo"));
        self.fail_with_masked_content(
            &["apply", "--yes", "--handover"],
            "echo.internal",
            "# BEGIN escadre:settings model:",
            &["GITHUB_PERSONAL_ACCESS_TOKEN: \"${GITHUB_TOKEN}\""],
        );
        assert!(self.f.args_log().contains("echo.internal"));
    }

    /// Neither state nor what `ssh` got holds a canary, and `hermes` never ran.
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
        assert!(!self.called.exists(), "Escadre ran hermes");
    }
}

/// M4's canary with `provider: hermes` and a tool variable (§10), from the environment then from
/// `.env`, through `validate`, `plan`, `apply`, `drift` and `destroy` (on `ops-1.internal`, a
/// destroy whose failed write shows its content too), then handovers `apply` refuses, and makes
/// with `--handover`, each in text and `--json`, and for a host, a failing apply to
/// `echo.internal`.
fn sweep(remote: bool) {
    for through_dotenv in [false, true] {
        let s = Sweep::new(remote, through_dotenv);
        for args in [
            &["validate"][..],
            &["validate", "--json"],
            &["plan"],
            &["plan", "--json"],
        ] {
            assert_eq!(s.run(args).0, Some(0), "{args:?}");
        }
        assert_eq!(s.run(&["apply", "--yes"]).0, Some(0));
        s.assert_values_written("support");
        s.match_the_last_apply();
        if remote {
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
            stderr
                .contains("  ✕ the bot behind help (SLACK_BOT_TOKEN) is held by support on hermes"),
            "{stderr}"
        );
        let (code, stdout, _) = s.run(&["apply", "--yes", "--json"]);
        assert_eq!(code, Some(1));
        let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(document["diagnostics"][0]["code"], "channel/handover");
        let (code, stdout, _) = s.run(&["apply", "--yes", "--handover"]);
        assert_eq!(code, Some(0));
        assert!(stdout.ends_with("\n  Done. 1 created.\n"), "{stdout}");
        s.assert_values_written("helpdesk");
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
        s.assert_values_written("oncall");
        assert_eq!(s.run(&["destroy", "--yes", "--json"]).0, Some(0));
        if remote {
            s.fail_on_echo();
        }
        s.assert_nothing_kept();
    }
}

#[test]
fn never_shows_a_secret_value() {
    sweep(true);
}

#[test]
fn never_shows_a_secret_value_on_this_machine() {
    sweep(false);
}

#[test]
fn plans_and_checks_drift_without_any_secret_set() {
    let p = hermes_project(CONFIG);
    let with_values = |args: &[&str]| {
        let mut cmd = p.escadre();
        cmd.envs(VALUES.iter().copied()).args(args);
        run(&mut cmd)
    };
    let without = |args: &[&str]| run(p.escadre().env_remove("GITHUB_TOKEN").args(args));
    assert_eq!(with_values(&["apply", "--yes"]).0, Some(0));
    let unresolved = |name: &str, at: &str| {
        format!(
            "  ! support: {name} isn't set, so plan skips the checks that need its value  escadre.yaml:{at}\n    → set it for a full plan; apply needs it\n"
        )
    };
    // A tool variable's first reference is its tool, `tools.github`, as M4's core locates it.
    let warnings = format!(
        "{}{}{}{}",
        unresolved("GITHUB_TOKEN", "2:3"),
        unresolved("SLACK_BOT_TOKEN", "11:5"),
        unresolved("SLACK_APP_TOKEN", "12:5"),
        WARNINGS.replace(
            "  ! support: hermes support for sharing config.yaml with Hermes is experimental  escadre.yaml:16:3\n    → after apply, check that hermes -p support starts and that escadre drift stays clean\n",
            ""
        )
    );
    assert_eq!(
        without(&["plan"]),
        (
            Some(0),
            "\n  No changes. Your agents match escadre.yaml.\n".into(),
            warnings
        )
    );
    let (code, stdout, _) = without(&["drift"]);
    assert_eq!(code, Some(0));
    assert_eq!(
        stdout,
        "\n  ? support  ~/.hermes/profiles/support/config.yaml (settings)  not checked, GITHUB_TOKEN isn't set\n  ? support  ~/.hermes/profiles/support/.env (channels.help)    not checked, SLACK_BOT_TOKEN, SLACK_APP_TOKEN aren't set\n\n  No drift in what Escadre could check. 2 resources weren't checked.\n"
    );
    let profile = p.home.path().join(PROFILE);
    let before = files_under(&profile);
    let (code, stdout, stderr) = without(&["apply", "--yes"]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    for (name, at) in [
        ("GITHUB_TOKEN", "2:3"),
        ("SLACK_BOT_TOKEN", "11:5"),
        ("SLACK_APP_TOKEN", "12:5"),
    ] {
        assert!(
            stderr.contains(&format!("  ✕ support: {name} isn't set  escadre.yaml:{at}\n    → export it, or add it to .env next to escadre.yaml\n")),
            "{stderr}"
        );
    }
    assert_eq!(files_under(&profile), before, "nothing written");
}

#[test]
fn stops_when_hermes_drops_the_blocks_markers() {
    let p = hermes_project(CONFIG);
    let escadre = |args: &[&str]| run(p.escadre().envs(VALUES.iter().copied()).args(args));
    assert_eq!(escadre(&["apply", "--yes"]).0, Some(0));
    // Hermes rewrites config.yaml and drops the markers: its keys are now in your part.
    let config = p.home.path().join(PROFILE).join("config.yaml");
    let rewritten: String = std::fs::read_to_string(&config)
        .unwrap()
        .lines()
        .filter(|line| !line.starts_with("# "))
        .map(|line| format!("{line}\n"))
        .collect();
    std::fs::write(&config, &rewritten).unwrap();
    let (code, stdout, _) = escadre(&["drift"]);
    assert_eq!(code, Some(2));
    assert!(
        stdout.contains("  - support  ~/.hermes/profiles/support/config.yaml (settings)  deleted outside Escadre\n"),
        "{stdout}"
    );
    let conflict = |key: &str, from: &str| {
        format!(
            "  ✕ support: ~/.hermes/profiles/support/config.yaml already sets {key} outside Escadre's block  escadre.yaml:16:3\n    → remove it there, or leave {from} out of escadre.yaml\n"
        )
    };
    let (code, stdout, stderr) = escadre(&["plan"]);
    assert_eq!((code, stdout.as_str()), (Some(1), ""));
    let expected = WARNINGS.replace(
        "  ! support: profile support",
        &format!(
            "{}{}{}{}  ! support: profile support",
            conflict("model", "model"),
            conflict("skills", "skills"),
            conflict("platform_toolsets", "rights.deny"),
            conflict("mcp_servers", "tools")
        ),
    );
    assert_eq!(stderr, expected);
    assert_eq!(escadre(&["apply", "--yes"]).0, Some(1));
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        rewritten,
        "never written twice"
    );
}

#[test]
fn refuses_a_tool_value_too_short_to_write_into_the_profile() {
    let p = hermes_project(CONFIG);
    let short = [VALUES[0], VALUES[1], ("GITHUB_TOKEN", "s3cret")];
    for command in [&["plan"][..], &["apply", "--yes"]] {
        let (code, stdout, stderr) = run(p.escadre().envs(short.iter().copied()).args(command));
        assert_eq!((code, stdout.as_str()), (Some(1), ""));
        assert!(
            stderr.starts_with("  ✕ support: GITHUB_TOKEN is shorter than 8 characters  escadre.yaml:2:3\n    → use the token your service issued\n"),
            "{stderr}"
        );
    }
    assert!(!p.home.path().join(PROFILE).join("config.yaml").exists());
}

/// §4.5's example with a second tool whose header holds `${DOCS_TOKEN}`.
fn two_tool_variables() -> String {
    CONFIG
        .replace(
            "\nchannels:",
            "  docs:\n    url: https://docs.example/mcp\n    headers:\n      Authorization: Bearer ${DOCS_TOKEN}\n\nchannels:",
        )
        .replace("tools: [github]", "tools: [github, docs]")
}

#[test]
fn refuses_one_value_under_two_tool_variables_before_writing_anything() {
    let shared = [
        VALUES[0],
        VALUES[1],
        ("GITHUB_TOKEN", "ghp_example0000"),
        ("DOCS_TOKEN", "ghp_example0000"),
    ];
    let refused = |who: &str, line: u32| {
        format!(
            "  ✕ {who}: support's tools use one value twice (GITHUB_TOKEN and DOCS_TOKEN have the same value)  escadre.yaml:{line}:3\n    → give each variable its own value, or use one variable for both\n"
        )
    };
    // Written into one block, the two would mask to one name, and plan would never converge.
    let p = hermes_project(&two_tool_variables());
    let profile = p.home.path().join(PROFILE);
    for command in [&["plan"][..], &["apply", "--yes"]] {
        let (code, stdout, stderr) = run(p.escadre().envs(shared).args(command));
        assert_eq!((code, stdout.as_str()), (Some(1), ""), "{command:?}");
        assert!(stderr.ends_with(&refused("support", 20)), "{stderr}");
        assert!(!stderr.contains("ghp_example0000"), "{stderr}");
    }
    assert_eq!(
        files_under(&profile),
        [(".env".to_string(), KEY_LINE.to_string())]
    );
    assert!(!p.path(".escadre/state.json").exists());

    let f = Fleet::new(
        &two_tool_variables()
            .replace(
                "tools:\n",
                "targets:\n  ops:\n    hosts: [ops-1.internal]\ntools:\n",
            )
            .replace(
                "    provider: hermes\n",
                "    provider: hermes\n    on: ops\n",
            ),
    );
    sources(f.project.dir.path());
    existing_profile(&f.home("ops-1.internal"));
    for command in [&["plan"][..], &["apply", "--yes"]] {
        let (code, stdout, stderr) = run(f.escadre().envs(shared).args(command));
        assert_eq!((code, stdout.as_str()), (Some(1), ""), "{command:?}");
        assert!(
            stderr.ends_with(&refused("support on ops-1.internal", 23)),
            "{stderr}"
        );
        assert!(!stderr.contains("ghp_example0000"), "{stderr}");
    }
    assert_eq!(
        files_under(&f.home("ops-1.internal").join(PROFILE)),
        [(".env".to_string(), KEY_LINE.to_string())]
    );
    assert!(!f.project.path(".escadre/state.json").exists());
}

#[test]
fn fails_closed_destroying_over_a_duplicated_block() {
    let p = hermes_project(CONFIG);
    let escadre = |args: &[&str]| run(p.escadre().envs(VALUES.iter().copied()).args(args));
    assert_eq!(escadre(&["apply", "--yes"]).0, Some(0));
    // A second copy of Escadre's block: Hermes would read its lines, not the first copy's.
    let profile = p.home.path().join(PROFILE);
    let block = ENV_AFTER.strip_prefix(KEY_LINE).unwrap();
    std::fs::write(profile.join(".env"), format!("{ENV_AFTER}{block}")).unwrap();
    let (files, state) = (files_under(&profile), p.read(".escadre/state.json"));
    // M4's core keeps only the message of an error a provider's remove returns: `apply/failed`,
    // without the code or fix of `hermes/duplicate-block` (a documented limit, DECISIONS 57).
    let (code, stdout, stderr) = escadre(&["destroy", "--yes"]);
    assert_eq!(code, Some(1));
    assert_eq!(
        stdout,
        "\n  - support  hermes  destroy\n\n  1 to destroy\n\n"
    );
    assert_eq!(
        stderr,
        "  ! support: hermes support for channels through one gateway per profile is experimental  escadre.yaml:24:15
    → test it after apply, or remove help from listens
  ! support: hermes support for turning off toolsets is experimental  escadre.yaml:23:7
    → after apply, check that support still has the tools it needs, MCP tools included
  ! support's gateway keeps answering on help until it restarts  escadre.yaml:9:3
    → restart support's hermes gateway (hermes -p support gateway) right after apply
  ✕ support: ~/.hermes/profiles/support/.env holds Escadre's channels.help block more than once
"
    );
    let (code, stdout, stderr) = escadre(&["destroy", "--yes", "--json"]);
    assert_eq!((code, stderr.as_str()), (Some(1), ""));
    let document: serde_json::Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(
        document["diagnostics"].as_array().unwrap().last().unwrap(),
        &serde_json::json!({
            "severity": "error",
            "code": "apply/failed",
            "message": "~/.hermes/profiles/support/.env holds Escadre's channels.help block more than once",
            "agent": "support"
        })
    );
    assert_eq!(document["applied"], serde_json::json!([]));
    assert_eq!(files_under(&profile), files, "nothing removed");
    assert_eq!(p.read(".escadre/state.json"), state);
}

/// The host the flows below run on when they run remotely.
const HOST: &str = "ops-1.internal";

/// The flows' values, from the project's `.env`.
const FLOW_DOTENV: &str = "SLACK_BOT_TOKEN=xoxb-1-example\nSLACK_APP_TOKEN=xapp-1-example\nALERTS_BOT_TOKEN=123456:example-token\nHELP_BOT_TOKEN=654321:example-help-token\n";
const HELP: &str = "  help:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n    users: [U024BE7LH]\n";
const ALERTS: &str =
    "  alerts:\n    type: telegram\n    token: ${ALERTS_BOT_TOKEN}\n    users: [123456789]\n";

/// `channels`, then hermes agents `support` and `oncall` listening as given.
fn two_profiles(channels: &[&str], support: &str, oncall: &str) -> String {
    let agent = |name: &str, listens: &str| {
        format!(
            "  {name}:\n    provider: hermes\n    role: ./roles/support.md\n    listens: [{listens}]\n"
        )
    };
    format!(
        "channels:\n{}\nagents:\n{}{}",
        channels.concat(),
        agent("support", support),
        agent("oncall", oncall)
    )
}

/// `support` and `oncall`, whose profiles exist and hold your key, on this machine or on target
/// `ops` (`HOST`) through the fake `ssh`.
struct Site {
    f: Fleet,
    remote: bool,
}

impl Site {
    fn new(remote: bool, config: &str) -> Site {
        let site = Site {
            f: Fleet::new(""),
            remote,
        };
        site.configure(config);
        sources(site.f.project.dir.path());
        std::fs::write(site.f.project.path(".env"), FLOW_DOTENV).unwrap();
        for agent in ["support", "oncall"] {
            let profile = site.home().join(format!(".hermes/profiles/{agent}"));
            std::fs::create_dir_all(&profile).unwrap();
            std::fs::write(profile.join(".env"), KEY_LINE).unwrap();
        }
        site
    }

    fn home(&self) -> PathBuf {
        if self.remote {
            self.f.home(HOST)
        } else {
            self.f.project.home.path().to_path_buf()
        }
    }

    /// Writes `config`, with every agent on `ops` for a host.
    fn configure(&self, config: &str) {
        if self.remote {
            self.f.configure(&format!(
                "targets:\n  ops:\n    hosts: [{HOST}]\n{}",
                config.replace(
                    "    provider: hermes\n",
                    "    provider: hermes\n    on: ops\n"
                )
            ));
        } else {
            self.f.configure(config);
        }
    }

    fn run(&self, args: &[&str]) -> Outcome {
        run(self.f.escadre().args(args))
    }

    /// `text`, `plan`'s stdout on this machine, as it reads for the host.
    fn shown(&self, text: &str) -> String {
        if !self.remote {
            return text.to_string();
        }
        text.lines()
            .map(|line| {
                let line = line
                    .replace(" ~/.hermes", &format!(" {HOST}:~/.hermes"))
                    .replace("on hermes)", &format!("on hermes at {HOST})"));
                if line.ends_with("hermes  update") || line.ends_with("hermes  create") {
                    format!("{line}  on ops\n")
                } else {
                    format!("{line}\n")
                }
            })
            .collect()
    }

    /// `plan`'s warning that `channel`'s bot is held by `support`, the first channel of the
    /// config, and must be handed over.
    fn handover(&self, channel: &str, bot: &str) -> String {
        let (at, on, line) = if self.remote {
            (format!(" at {HOST}"), format!(" on {HOST}"), 5)
        } else {
            (String::new(), String::new(), 2)
        };
        format!(
            "  ! the bot behind {channel} ({bot}) is held by support on hermes{at}  escadre.yaml:{line}:3\n    → stop support's hermes gateway (hermes -p support gateway){on}, then run escadre apply --handover\n"
        )
    }

    /// Escadre's blocks in each profile's `.env`, one `<agent> <block>: <keys>` line each, in
    /// profile then file order. Every `.env` still starts with your line.
    fn blocks(&self) -> Vec<String> {
        let mut found = Vec::new();
        for agent in ["oncall", "support"] {
            let text =
                std::fs::read_to_string(self.home().join(format!(".hermes/profiles/{agent}/.env")))
                    .unwrap();
            assert!(text.starts_with(KEY_LINE), "{agent}/.env lost your line");
            let mut open: Option<(&str, Vec<&str>)> = None;
            for line in text.lines() {
                if let Some(name) = line.strip_prefix("# BEGIN escadre:") {
                    open = Some((name, Vec::new()));
                } else if line.starts_with("# END escadre:")
                    && let Some((name, keys)) = open.take()
                {
                    found.push(format!("{agent} {name}: {}", keys.join(" ")));
                } else if let Some((_, keys)) = &mut open
                    && let Some((key, _)) = line.split_once('=')
                {
                    keys.push(key);
                }
            }
        }
        found
    }

    /// The bots state keeps a tombstone for.
    fn released(&self) -> Vec<String> {
        let state: serde_json::Value =
            serde_json::from_str(&self.f.project.read(".escadre/state.json")).unwrap();
        state["released"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|r| r["bot"].as_str().unwrap().to_string())
            .collect()
    }

    /// Every profile's `.env` and state, to show nothing was written.
    fn snapshot(&self) -> (Vec<(String, String)>, String) {
        (
            files_under(&self.home().join(".hermes")),
            self.f.project.read(".escadre/state.json"),
        )
    }

    /// Makes `agent`'s profile read-only on this machine (`locked`), or writable again.
    fn lock(&self, agent: &str, locked: bool) {
        let profile = self.home().join(format!(".hermes/profiles/{agent}"));
        let mode = if locked { 0o500 } else { 0o700 };
        std::fs::set_permissions(profile, std::fs::Permissions::from_mode(mode)).unwrap();
    }
}

/// A change to the channels of `support` and `oncall`, run on a `Site`.
struct Flow {
    before: String,
    after: String,
    /// `plan`'s stdout for the change, on this machine.
    plan: &'static str,
    /// The channel and bot the change hands over: `apply` needs `--handover`.
    handover: Option<(&'static str, &'static str)>,
    /// Escadre's blocks (`Site::blocks`) before the change, after an apply that failed at
    /// `fail`, and once the next apply converged.
    blocks: [&'static [&'static str]; 3],
    /// The bots with a tombstone after that failure, and once converged.
    released: [&'static [&'static str]; 2],
    /// The write that fails on the host, and what the host was given to write before it.
    fail: usize,
    sent: &'static [&'static str],
    /// The profile made read-only to fail the apply on this machine too, if any.
    lock: Option<&'static str>,
}

impl Flow {
    /// The change plans, applies (with `--handover` only if it hands a bot over) and converges.
    /// An apply that fails partway through leaves no block that holds a bot twice, and the next
    /// apply converges from there.
    fn check(&self, remote: bool) {
        let site = Site::new(remote, &self.before);
        assert_eq!(site.run(&["apply", "--yes"]).0, Some(0));
        assert_eq!(site.blocks(), self.blocks[0]);
        site.configure(&self.after);
        let (code, stdout, stderr) = site.run(&["plan"]);
        assert_eq!((code, stdout), (Some(0), site.shown(self.plan)));
        let mut apply = vec!["apply", "--yes"];
        if let Some((channel, bot)) = self.handover {
            let warning = site.handover(channel, bot);
            assert!(stderr.starts_with(&warning), "{stderr}");
            let before = site.snapshot();
            let (code, stdout, stderr) = site.run(&apply);
            assert_eq!((code, stdout.as_str()), (Some(1), ""));
            assert!(
                stderr.starts_with(&warning.replacen("  !", "  ✕", 1)),
                "{stderr}"
            );
            assert_eq!(site.snapshot(), before, "nothing written");
            apply.push("--handover");
        }
        let lock = self.lock.filter(|_| !remote);
        if remote || lock.is_some() {
            if remote {
                site.f.fail_write(HOST, self.fail);
            }
            if let Some(agent) = lock {
                site.lock(agent, true);
            }
            let (code, _, stderr) = site.run(&apply);
            if let Some(agent) = lock {
                site.lock(agent, false);
            }
            assert_eq!(code, Some(1), "{stderr}");
            if remote {
                assert_eq!(site.f.writes(HOST), self.sent);
            }
            assert_eq!(site.blocks(), self.blocks[1], "after the failure");
            assert_eq!(site.released(), self.released[0], "after the failure");
        }
        let (code, stdout, stderr) = site.run(&apply);
        assert_eq!(code, Some(0), "{stdout}{stderr}");
        assert_eq!(site.blocks(), self.blocks[2]);
        assert_eq!(site.released(), self.released[1]);
        let (code, stdout, _) = site.run(&["plan"]);
        assert_eq!(
            (code, stdout.as_str()),
            (Some(0), "\n  No changes. Your agents match escadre.yaml.\n")
        );
        let (code, stdout, _) = site.run(&["drift"]);
        assert_eq!(
            (code, stdout.as_str()),
            (
                Some(0),
                "\n  No drift. Everything matches the last apply.\n"
            )
        );
    }
}

#[test]
fn stops_listening_to_a_channel_and_gives_its_block_back() {
    let flow = Flow {
        before: two_profiles(&[HELP, ALERTS], "help, alerts", ""),
        after: two_profiles(&[HELP, ALERTS], "help", ""),
        plan: "\n  ~ support  hermes  update\n      - listens  alerts\n      - ~/.hermes/profiles/support/.env (channels.alerts)\n\n  1 to update\n",
        handover: None,
        blocks: [
            &[
                "support channels.help: SLACK_BOT_TOKEN SLACK_APP_TOKEN SLACK_ALLOWED_USERS",
                "support channels.alerts: TELEGRAM_BOT_TOKEN TELEGRAM_ALLOWED_USERS",
            ],
            // Its only write is the release, so a failure there leaves everything as it was.
            &[
                "support channels.help: SLACK_BOT_TOKEN SLACK_APP_TOKEN SLACK_ALLOWED_USERS",
                "support channels.alerts: TELEGRAM_BOT_TOKEN TELEGRAM_ALLOWED_USERS",
            ],
            &["support channels.help: SLACK_BOT_TOKEN SLACK_APP_TOKEN SLACK_ALLOWED_USERS"],
        ],
        released: [&[], &["ALERTS_BOT_TOKEN"]],
        fail: 1,
        sent: &[],
        lock: Some("support"),
    };
    flow.check(false);
    flow.check(true);
}

#[test]
fn renames_a_channel_only_with_handover() {
    let flow = Flow {
        before: two_profiles(&[HELP], "help", ""),
        after: two_profiles(&[&HELP.replace("help:", "desk:")], "desk", ""),
        plan: "\n  ~ support  hermes  update\n      - listens  help\n      + listens  desk  (handover from support on hermes)\n      + ~/.hermes/profiles/support/.env (channels.desk)\n      - ~/.hermes/profiles/support/.env (channels.help)\n\n  1 to update\n",
        handover: Some(("desk", "SLACK_BOT_TOKEN")),
        // Phase 2 takes the old block out before phase 3 writes the new one.
        blocks: [
            &["support channels.help: SLACK_BOT_TOKEN SLACK_APP_TOKEN SLACK_ALLOWED_USERS"],
            &[],
            &["support channels.desk: SLACK_BOT_TOKEN SLACK_APP_TOKEN SLACK_ALLOWED_USERS"],
        ],
        released: [&["SLACK_BOT_TOKEN"], &[]],
        fail: 2,
        sent: &[KEY_LINE],
        lock: None,
    };
    flow.check(false);
    flow.check(true);
}

#[test]
fn hands_a_bot_to_another_profile_only_with_handover() {
    let flow = Flow {
        before: two_profiles(&[HELP], "help", ""),
        after: two_profiles(&[HELP], "", "help"),
        plan: "\n  ~ support  hermes  update\n      - listens  help\n      - ~/.hermes/profiles/support/.env (channels.help)\n  ~ oncall   hermes  update\n      + listens  help  (handover from support on hermes)\n      + ~/.hermes/profiles/oncall/.env (channels.help)\n\n  2 to update\n",
        handover: Some(("help", "SLACK_BOT_TOKEN")),
        // Released from support's profile before oncall's gets it: never in both.
        blocks: [
            &["support channels.help: SLACK_BOT_TOKEN SLACK_APP_TOKEN SLACK_ALLOWED_USERS"],
            &[],
            &["oncall channels.help: SLACK_BOT_TOKEN SLACK_APP_TOKEN SLACK_ALLOWED_USERS"],
        ],
        released: [&["SLACK_BOT_TOKEN"], &[]],
        fail: 2,
        sent: &[KEY_LINE],
        lock: Some("oncall"),
    };
    flow.check(false);
    flow.check(true);
}

#[test]
fn changes_a_channels_type_and_keeps_its_name() {
    let telegram =
        "  help:\n    type: telegram\n    token: ${HELP_BOT_TOKEN}\n    users: [123456789]\n";
    let flow = Flow {
        before: two_profiles(&[HELP], "help", ""),
        after: two_profiles(&[telegram], "help", ""),
        // Another bot: the Slack one is released, the Telegram one bound (DECISIONS 44).
        plan: "\n  ~ support  hermes  update\n      + ~/.hermes/profiles/support/.env (channels.help)\n      - ~/.hermes/profiles/support/.env (channels.help)\n\n  1 to update\n",
        handover: None,
        blocks: [
            &["support channels.help: SLACK_BOT_TOKEN SLACK_APP_TOKEN SLACK_ALLOWED_USERS"],
            &[],
            &["support channels.help: TELEGRAM_BOT_TOKEN TELEGRAM_ALLOWED_USERS"],
        ],
        released: [&["SLACK_BOT_TOKEN"], &["SLACK_BOT_TOKEN"]],
        fail: 2,
        sent: &[KEY_LINE],
        lock: None,
    };
    flow.check(false);
    flow.check(true);
}
