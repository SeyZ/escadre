//! Switching an agent with a channel between `openclaw` and `hermes` (M5 spec §9.2): through the
//! CLI, locally and through the fake `ssh`, and through the core engine on a recording file
//! system.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use common::Fleet;
use common::sweep::{Canaries, match_the_last_apply};
use escadre_core::{
    PlanInputs, ProviderResolver, State, apply_plan, compute_plan_with, load_config, resolve_config,
};
use escadre_hermes::Hermes;
use escadre_openclaw::OpenClaw;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{FileSystem, HostInfo, Provider, ProviderContext, Result};
use serde_json::Value;

/// §9.2's `hermes` version.
const HERMES: &str = "channels:\n  help:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n    users: [U024BE7LH]\n\nagents:\n  support:\n    provider: hermes\n    workspace: ~/agents/support\n    role: ./roles/support.md\n    listens: [help]\n";
const ROLE: &str = "Answer support questions.\n";
/// M4 spec §7.3's `openclaw.json` before.
const BEFORE: &str = "{\n  \"gateway\": {\n    \"port\": 18789\n  },\n  \"agents\": {\n    \"ownership\": \"explicit\",\n    \"entries\": {\n      \"main\": {\n        \"workspace\": \"/home/me/openclaw-main\"\n      }\n    }\n  }\n}\n";
/// The user's line in the profile's `.env`.
const KEY_LINE: &str = "OPENROUTER_API_KEY=sk-or-example\n";
const VALUES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
];
const OPENCLAW_JSON: &str = ".openclaw/openclaw.json";
const PROFILE: &str = ".hermes/profiles/support";
/// The host of the remote runs.
const HOST: &str = "ops-1.internal";

/// §9.2's `openclaw` version: no `users`, `provider: openclaw`.
fn openclaw() -> String {
    HERMES
        .replace("    users: [U024BE7LH]\n", "")
        .replace("provider: hermes", "provider: openclaw")
}

/// `config` with `support` on target `ops` (`HOST`): three lines of `targets` above it, and
/// `on: ops` right after `provider:`.
fn on_ops(config: &str) -> String {
    format!("targets:\n  ops:\n    hosts: [{HOST}]\n{config}")
        .replace("    workspace:", "    on: ops\n    workspace:")
}

/// The profile's `.env` once the channel is on Hermes.
const ENV_WITH_HELP: &str = "OPENROUTER_API_KEY=sk-or-example\n\n# BEGIN escadre:channels.help\nSLACK_BOT_TOKEN=xoxb-1-example\nSLACK_APP_TOKEN=xapp-1-example\nSLACK_ALLOWED_USERS=U024BE7LH\n# END escadre:channels.help\n";

/// The profile's `config.yaml` once the agent is on Hermes, for the host's home `home`.
fn config_yaml(home: &str) -> String {
    format!(
        "# BEGIN escadre:settings\nterminal:\n  cwd: \"{home}/agents/support\"\n# END escadre:settings\n"
    )
}

/// `openclaw.json` without Escadre's keys: what's yours, as M4 spec §5 normalizes it.
fn yours(text: &str) -> Value {
    let mut doc: Value = serde_json::from_str(text).unwrap();
    let map = doc.as_object_mut().unwrap();
    if let Some(entries) = map
        .get_mut("agents")
        .and_then(|a| a.get_mut("entries"))
        .and_then(Value::as_object_mut)
    {
        entries.remove("support");
    }
    map.remove("channels");
    map.remove("bindings");
    doc
}

/// §9.2's output, locally or, with `host`, for the config on a target (`on_ops`).
struct Expected {
    host: Option<&'static str>,
}

impl Expected {
    /// A location given by its line in §9.2's `hermes` version.
    fn at(&self, line: usize, col: usize) -> String {
        let line = match self.host {
            None => line,
            Some(_) if line > 10 => line + 4,
            Some(_) => line + 3,
        };
        format!("escadre.yaml:{line}:{col}")
    }

    /// `support` or `support on <host>`, for inspect's diagnostics.
    fn inspected(&self) -> String {
        match self.host {
            Some(host) => format!("support on {host}"),
            None => "support".into(),
        }
    }

    /// ` at <host>` for a holder on the host, or nothing.
    fn at_host(&self) -> String {
        self.host.map(|h| format!(" at {h}")).unwrap_or_default()
    }

    /// ` on <host>` for a fix on the host, or nothing.
    fn on_host(&self) -> String {
        self.host.map(|h| format!(" on {h}")).unwrap_or_default()
    }

    /// The warning that support's bot is held by support on `old` and must be handed over.
    fn handover(&self, old: &str) -> String {
        let gateway = if old == "openclaw" {
            "the OpenClaw gateway"
        } else {
            "support's hermes gateway (hermes -p support gateway)"
        };
        format!(
            "  ! the bot behind help (SLACK_BOT_TOKEN) is held by support on {old}{}  {}\n    → stop {gateway}{}, then run escadre apply --handover\n",
            self.at_host(),
            self.at(2, 3),
            self.on_host(),
        )
    }

    /// What `plan` warns about on the `hermes` version, a handover aside: listening, then
    /// inspect's warnings, the one about `config.yaml` only while it has no block yet (`unshared`).
    fn on_hermes(&self, unshared: bool) -> String {
        let shared = if unshared {
            format!(
                "  ! {}: hermes support for sharing config.yaml with Hermes is experimental  {}\n    → after apply, check that hermes -p support starts and that escadre drift stays clean\n",
                self.inspected(),
                self.at(9, 3),
            )
        } else {
            String::new()
        };
        format!(
            "  ! support: hermes support for channels through one gateway per profile is experimental  {}\n    → test it after apply, or remove help from listens\n{shared}  ! {}: profile support stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN, OPENROUTER_API_KEY  {}\n    → keep ~/.hermes/profiles/support readable only by you (Escadre writes its files there with mode 600)\n",
            self.at(13, 15),
            self.inspected(),
            self.at(9, 3),
        )
    }

    /// What `plan` warns about on the `openclaw` version, a handover aside.
    fn on_openclaw(&self) -> String {
        format!(
            "  ! {}: ~/.openclaw/openclaw.json stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN  {}\n    → keep it readable only by you (Escadre writes it with mode 600)\n",
            self.inspected(),
            self.at(8, 3),
        )
    }

    /// `plan`'s stderr for `openclaw` → `hermes`.
    fn to_hermes(&self) -> String {
        format!("{}{}", self.handover("openclaw"), self.on_hermes(true))
    }

    /// `plan`'s stderr for `hermes` → `openclaw`.
    fn to_openclaw(&self) -> String {
        format!("{}{}", self.handover("hermes"), self.on_openclaw())
    }

    /// `plan`'s stdout: the new provider's create, then the old one's destroy.
    fn plan(&self, new: &str, old: &str) -> String {
        let on = if self.host.is_some() { "  on ops" } else { "" };
        let (new_pad, old_pad) = if new == "hermes" {
            ("hermes  ", "openclaw")
        } else {
            ("openclaw", "hermes  ")
        };
        format!(
            "\n  + support  {new_pad}  create{on}\n      ~ listens  help  (handover from support on {old}{})\n  - support  {old_pad}  destroy (after create){on}\n\n  1 to create, 1 to destroy\n",
            self.at_host(),
        )
    }

    /// The hint line printed after `support`'s `✓ <action>` line on `provider`.
    fn hint(&self, provider: &str, action: &str) -> String {
        let to = self.host.map(|h| format!("on {h}: ")).unwrap_or_default();
        let hint = match (provider, action) {
            ("hermes", "created") => "start its gateway with hermes -p support gateway",
            ("hermes", "destroyed") => {
                "stop the gateway you started with hermes -p support gateway"
            }
            ("openclaw", _) => "restart the OpenClaw gateway so it loads the changes",
            other => panic!("no hint for {other:?}"),
        };
        format!("      → {to}{hint}\n")
    }

    /// What `apply --handover` prints after the plan.
    fn applied(&self, new: &str) -> String {
        let on = if self.host.is_some() { "  on ops" } else { "" };
        let old = if new == "hermes" {
            "openclaw"
        } else {
            "hermes"
        };
        let pad = |p: &str| format!("{p:<8}");
        format!(
            "\n  ✓ support  {}  created{on}\n{}  ✓ support  {}  destroyed{on}\n{}\n  Done. 1 created, 1 destroyed.\n",
            pad(new),
            self.hint(new, "created"),
            pad(old),
            self.hint(old, "destroyed"),
        )
    }
}

/// The files §9.2 looks at under `home`, and state, to show that nothing was written.
fn snapshot(f: &Fleet, home: &Path) -> Vec<Option<String>> {
    let mut files: Vec<Option<String>> = [
        OPENCLAW_JSON.to_string(),
        format!("{PROFILE}/.env"),
        format!("{PROFILE}/config.yaml"),
        format!("{PROFILE}/SOUL.md"),
        "agents/support/AGENTS.md".to_string(),
    ]
    .iter()
    .map(|relative| std::fs::read_to_string(home.join(relative)).ok())
    .collect();
    files.push(std::fs::read_to_string(f.project.path(".escadre/state.json")).ok());
    files
}

/// OpenClaw's config and the profile's `.env` of §9.2, in `home`.
fn setup_home(home: &Path) {
    std::fs::create_dir_all(home.join(".openclaw")).unwrap();
    std::fs::write(home.join(OPENCLAW_JSON), BEFORE).unwrap();
    std::fs::create_dir_all(home.join(PROFILE)).unwrap();
    std::fs::write(home.join(PROFILE).join(".env"), KEY_LINE).unwrap();
}

/// §9.2's project on this machine, or with `remote` on target `ops` through the fake `ssh`, with
/// `config` as its `escadre.yaml` (the local version: `on_ops` is applied here). Returns it and
/// the home §9.2's files live in.
fn site(remote: bool, config: &str) -> (Fleet, PathBuf) {
    let f = Fleet::new("");
    configure(&f, remote, config);
    std::fs::create_dir_all(f.project.path("roles")).unwrap();
    std::fs::write(f.project.path("roles/support.md"), ROLE).unwrap();
    let home = if remote {
        f.home(HOST)
    } else {
        f.project.home.path().to_path_buf()
    };
    setup_home(&home);
    (f, home)
}

/// Writes `config` (the local version) as `f`'s `escadre.yaml`, on `ops` with `remote`.
fn configure(f: &Fleet, remote: bool, config: &str) {
    f.configure(&if remote {
        on_ops(config)
    } else {
        config.to_string()
    });
}

/// Applies §9.2's `openclaw` version, then runs both directions of §9.2 on this machine or, with
/// `remote`, through the fake `ssh`: each `plan` prints §9.2's stderr and stdout, `apply` without
/// `--handover` refuses and writes nothing, and with it prints §9.2's lines. No command prints a
/// value, and neither state nor what `ssh` got holds one.
fn switch_both_ways(remote: bool) {
    let (f, home) = site(remote, &openclaw());
    let expected = Expected {
        host: remote.then_some(HOST),
    };
    let canaries = Canaries::new(&f, VALUES, false);
    let escadre = |args: &[&str]| canaries.run(&f, args);
    let home_text = home.to_string_lossy().into_owned();
    let profile = home.join(PROFILE);
    let read = |relative: &str| std::fs::read_to_string(home.join(relative)).ok();
    assert_eq!(escadre(&["apply", "--yes"]).0, Some(0));

    // openclaw → hermes.
    configure(&f, remote, HERMES);
    let stderr = expected.to_hermes();
    let stdout = expected.plan("hermes", "openclaw");
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), stdout.clone(), stderr.clone())
    );
    let files = snapshot(&f, &home);
    let refused = stderr.replacen("  ! the bot", "  ✕ the bot", 1);
    assert_eq!(
        escadre(&["apply", "--yes"]),
        (Some(1), String::new(), refused)
    );
    assert_eq!(snapshot(&f, &home), files, "nothing written");
    let (code, out, err) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!((code, err.as_str()), (Some(0), stderr.as_str()));
    assert_eq!(out, format!("{stdout}{}", expected.applied("hermes")));
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), ENV_WITH_HELP);
    assert_eq!(
        read(&format!("{PROFILE}/config.yaml")).unwrap(),
        config_yaml(&home_text)
    );
    assert_eq!(read(OPENCLAW_JSON).unwrap(), BEFORE, "back to yours");
    assert!(!home.join("agents/support/AGENTS.md").exists());
    match_the_last_apply(&escadre);

    // hermes → openclaw.
    configure(&f, remote, &openclaw());
    let stderr = expected.to_openclaw();
    let stdout = expected.plan("openclaw", "hermes");
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), stdout.clone(), stderr.clone())
    );
    let files = snapshot(&f, &home);
    let refused = stderr.replacen("  ! the bot", "  ✕ the bot", 1);
    assert_eq!(
        escadre(&["apply", "--yes"]),
        (Some(1), String::new(), refused)
    );
    assert_eq!(snapshot(&f, &home), files, "nothing written");
    let (code, out, err) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!((code, err.as_str()), (Some(0), stderr.as_str()));
    assert_eq!(out, format!("{stdout}{}", expected.applied("openclaw")));
    // Your line and your part of openclaw.json survive; the profile stays, without Escadre's files.
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), KEY_LINE);
    for gone in ["config.yaml", "SOUL.md"] {
        assert!(!profile.join(gone).exists(), "{gone}");
    }
    assert!(profile.is_dir());
    let json = read(OPENCLAW_JSON).unwrap();
    assert_eq!(yours(&json), yours(BEFORE));
    let doc: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(
        doc["channels"]["slack"]["accounts"]["help"]["botToken"],
        "xoxb-1-example"
    );
    assert_eq!(doc["bindings"][0]["comment"], "escadre:help");
    assert!(read("agents/support/AGENTS.md").is_some());
    match_the_last_apply(&escadre);
    canaries.assert_nothing_kept(&f, remote);
    if remote {
        // Nothing on this machine: both providers' files live on the host only.
        for dir in [".hermes", ".openclaw", "agents"] {
            assert!(!f.project.home.path().join(dir).exists(), "{dir}");
        }
    }
}

#[test]
fn switches_a_channel_agent_between_openclaw_and_hermes() {
    switch_both_ways(false);
}

#[test]
fn switches_a_channel_agent_between_openclaw_and_hermes_on_a_host() {
    switch_both_ways(true);
}

/// The agent's record and its `retiring` one in `f`'s state, each as its provider then the labels
/// of what it holds, and the bots with a tombstone.
fn records(f: &Fleet) -> (Vec<String>, Vec<String>) {
    let state: Value = serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    let support = &state["agents"]["support"];
    let mut held = Vec::new();
    for record in [support, &support["retiring"]] {
        if let Some(resources) = record["resources"].as_object() {
            held.push(record["provider"].as_str().unwrap().to_string());
            held.extend(
                resources
                    .values()
                    .map(|r| format!("  {}", r["label"].as_str().unwrap())),
            );
        }
    }
    let released = state["released"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| r["bot"].as_str().unwrap().to_string())
        .collect();
    (held, released)
}

#[test]
fn resumes_a_switch_that_failed_between_create_and_destroy_on_a_host() {
    let (f, home) = site(true, &openclaw());
    let expected = Expected { host: Some(HOST) };
    let canaries = Canaries::new(&f, VALUES, false);
    let escadre = |args: &[&str]| canaries.run(&f, args);
    let read = |relative: &str| std::fs::read_to_string(home.join(relative)).ok();
    let failed = format!("  ✕ support on {HOST}: command failed on {HOST}: disk full\n");
    assert_eq!(escadre(&["apply", "--yes"]).0, Some(0));

    // openclaw → hermes: the sixth write, the entry's removal from openclaw.json in phase 4, fails.
    // The bot is bound to hermes alone; OpenClaw's entry waits under `retiring`, which still
    // lists the AGENTS.md phase 4 removed.
    configure(&f, true, HERMES);
    f.fail_write(HOST, 6);
    let (code, _, stderr) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains(&failed), "{stderr}");
    // SOUL.md, config.yaml, openclaw.json without the binding then without the account, .env;
    // then AGENTS.md went.
    assert_eq!(f.writes(HOST).len(), 5);
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), ENV_WITH_HELP);
    let left: Value = serde_json::from_str(&read(OPENCLAW_JSON).unwrap()).unwrap();
    assert!(left.get("bindings").is_none() && left.get("channels").is_none());
    assert!(left["agents"]["entries"].get("support").is_some());
    assert!(read("agents/support/AGENTS.md").is_none());
    let hermes_record = [
        "hermes",
        "  ~/.hermes/profiles/support/SOUL.md",
        "  ~/.hermes/profiles/support/config.yaml (settings)",
        "  ~/.hermes/profiles/support/.env (channels.help)",
    ];
    let openclaw_record = [
        "openclaw",
        "  AGENTS.md",
        "  ~/.openclaw/openclaw.json (agents.entries.support)",
    ];
    let (held, released) = records(&f);
    assert_eq!(held, [&hermes_record[..], &openclaw_record].concat());
    assert_eq!(released, Vec::<String>::new());
    // The next apply resumes the destroy; no bot changes hands any more, so no `--handover`.
    let destroy = "\n  - support  openclaw  destroy (after create)  on ops\n\n  1 to destroy\n";
    let warnings = expected.on_hermes(false);
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), destroy.to_string(), warnings.clone())
    );
    assert_eq!(
        escadre(&["apply", "--yes"]),
        (
            Some(0),
            format!(
                "{destroy}\n  ✓ support  openclaw  destroyed  on ops\n{}\n  Done. 1 destroyed.\n",
                expected.hint("openclaw", "destroyed")
            ),
            warnings
        )
    );
    assert_eq!(read(OPENCLAW_JSON).unwrap(), BEFORE);
    assert!(read("agents/support/AGENTS.md").is_none());
    match_the_last_apply(&escadre);

    // hermes → openclaw: the third write, the hermes block's removal from `.env` in phase 2,
    // fails. OpenClaw has its entry, not the bot; the hermes block still holds it, under
    // `retiring`.
    configure(&f, true, &openclaw());
    let earlier = f.writes(HOST).len();
    f.fail_write(HOST, 3);
    let (code, _, stderr) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains(&failed), "{stderr}");
    // AGENTS.md, then openclaw.json with the entry alone.
    let sent = &f.writes(HOST)[earlier..];
    assert_eq!(sent.len(), 2);
    let entry: Value = serde_json::from_str(&sent[1]).unwrap();
    assert!(entry["agents"]["entries"].get("support").is_some() && entry.get("channels").is_none());
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), ENV_WITH_HELP);
    let (held, released) = records(&f);
    assert_eq!(held, [&openclaw_record[..], &hermes_record].concat());
    assert_eq!(released, Vec::<String>::new());
    // The bot is still held by support's hermes record, so resuming hands it over: the OpenClaw
    // record gets its account and binding, and `retiring` is destroyed after.
    let update = format!(
        "\n  ~ support  openclaw  update  on ops\n      ~ listens  help  (handover from support on hermes at {HOST})\n      + {HOST}:~/.openclaw/openclaw.json (channels.slack.accounts.help)\n      + {HOST}:~/.openclaw/openclaw.json (bindings: help)\n  - support  hermes    destroy (after create)  on ops\n\n  1 to update, 1 to destroy\n"
    );
    let stderr = expected.to_openclaw();
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), update.clone(), stderr.clone())
    );
    let before = snapshot(&f, &home);
    let refused = stderr.replacen("  ! the bot", "  ✕ the bot", 1);
    assert_eq!(
        escadre(&["apply", "--yes"]),
        (Some(1), String::new(), refused)
    );
    assert_eq!(snapshot(&f, &home), before, "nothing written");
    assert_eq!(
        escadre(&["apply", "--yes", "--handover"]),
        (
            Some(0),
            format!(
                "{update}\n  ✓ support  openclaw  updated  on ops\n{}  ✓ support  hermes    destroyed  on ops\n{}\n  Done. 1 updated, 1 destroyed.\n",
                expected.hint("openclaw", "updated"),
                expected.hint("hermes", "destroyed"),
            ),
            stderr
        )
    );
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), KEY_LINE);
    for gone in ["config.yaml", "SOUL.md"] {
        assert!(read(&format!("{PROFILE}/{gone}")).is_none(), "{gone}");
    }
    let json = read(OPENCLAW_JSON).unwrap();
    assert_eq!(yours(&json), yours(BEFORE));
    assert!(json.contains("\"comment\": \"escadre:help\""));
    let (held, released) = records(&f);
    assert_eq!(
        held,
        [
            &openclaw_record[..],
            &[
                "  ~/.openclaw/openclaw.json (channels.slack.accounts.help)",
                "  ~/.openclaw/openclaw.json (bindings: help)",
            ],
        ]
        .concat()
    );
    assert_eq!(released, Vec::<String>::new());
    match_the_last_apply(&escadre);
    canaries.assert_nothing_kept(&f, true);
}

struct Builtins(Vec<Arc<dyn Provider>>);

impl ProviderResolver for Builtins {
    fn builtins(&self) -> Vec<String> {
        self.0.iter().map(|p| p.name().to_string()).collect()
    }
    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
        Ok(self.0.iter().find(|p| p.name() == name).cloned())
    }
}

/// A `MemoryFs` that also keeps what each write wrote.
#[derive(Default)]
struct Recorder {
    fs: MemoryFs,
    written: Mutex<Vec<String>>,
}

impl Recorder {
    /// `"write <path>"` / `"remove <path>"`, with what each write wrote, from operation `from` on.
    fn since(&self, from: usize) -> Vec<(String, Option<String>)> {
        let ops = self.fs.ops();
        let earlier = ops[..from]
            .iter()
            .filter(|op| op.starts_with("write "))
            .count();
        let written = self.written.lock().unwrap();
        let mut writes = written[earlier..].iter();
        ops[from..]
            .iter()
            .map(|op| {
                let content = op
                    .starts_with("write ")
                    .then(|| writes.next().unwrap().clone());
                (op.clone(), content)
            })
            .collect()
    }
}

impl FileSystem for Recorder {
    fn read(&self, path: &str) -> Result<Option<String>> {
        self.fs.read(path)
    }
    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write(path, content)?;
        self.written.lock().unwrap().push(content.to_string());
        Ok(())
    }
    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        self.fs.remove(path, prune_up_to)
    }
    fn write_private(&self, path: &str, content: &str) -> Result<()> {
        self.fs.write_private(path, content)?;
        self.written.lock().unwrap().push(content.to_string());
        Ok(())
    }
    fn exists(&self, path: &str) -> Result<bool> {
        self.fs.exists(path)
    }
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        self.fs.list_dir(path)
    }
}

/// Plans `config` against `state` with §9.2's values and applies it with `--handover`, on `fs`.
/// Returns the new state and what ran.
fn apply_switch(
    config: &str,
    state: &State,
    fs: &Recorder,
    dir: &Path,
) -> (State, Vec<(String, Option<String>)>) {
    std::fs::write(dir.join("escadre.yaml"), config).unwrap();
    let loaded = load_config(&dir.join("escadre.yaml"), "escadre.yaml");
    let config = loaded.config.unwrap();
    let providers = Builtins(vec![Arc::new(OpenClaw), Arc::new(Hermes)]);
    let host = HostInfo {
        home: "/home/me".into(),
        env: BTreeMap::new(),
    };
    let resolution = resolve_config(&config, &providers, &host);
    assert_eq!(
        resolution.agents.len(),
        1,
        "{:?}",
        resolution.all_diagnostics()
    );
    let ctx = ProviderContext {
        fs,
        home: "/home/me".into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
    };
    let values: BTreeMap<String, String> = VALUES
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    // As `apply` plans: with the values, rendered with them too.
    let plan = |refuse_handovers| {
        let inputs = PlanInputs {
            values: values.clone(),
            refuse_handovers,
            for_apply: true,
            config: Some(&config),
        };
        compute_plan_with(&resolution.agents, state, &providers, &ctx, &inputs)
    };
    if !state.agents.is_empty() {
        // Without `--handover`: the handover is an error, and nothing is applied.
        let refused = plan(true);
        let handover = refused
            .channel_diagnostics
            .iter()
            .find(|d| d.code == "channel/handover")
            .unwrap();
        assert!(handover.is_error());
    }
    let out = plan(false);
    assert!(
        out.diagnostics.iter().all(|d| !d.is_error()),
        "{:?}",
        out.diagnostics
    );
    let from = fs.fs.ops().len();
    let next = apply_plan(&out.plan, state, dir, &providers, &ctx, &mut |_| {}).unwrap();
    (next, fs.since(from))
}

fn json(text: &Option<String>) -> Value {
    serde_json::from_str(text.as_deref().unwrap()).unwrap()
}

#[test]
fn runs_the_recorded_operations_of_each_direction_in_order() {
    let fs = Recorder::default();
    fs.fs.set("/home/me/.openclaw/openclaw.json", BEFORE);
    fs.fs
        .set("/home/me/.hermes/profiles/support/.env", KEY_LINE);
    let dir = tempfile::TempDir::new().unwrap();
    std::fs::create_dir_all(dir.path().join("roles")).unwrap();
    std::fs::write(dir.path().join("roles/support.md"), ROLE).unwrap();
    let (state, _) = apply_switch(&openclaw(), &State::empty(), &fs, dir.path());

    let (state, ran) = apply_switch(HERMES, &state, &fs, dir.path());
    let ops: Vec<&str> = ran.iter().map(|(op, _)| op.as_str()).collect();
    assert_eq!(
        ops,
        [
            "write /home/me/.hermes/profiles/support/SOUL.md", // phase 1
            "write /home/me/.hermes/profiles/support/config.yaml", // phase 1, settings block
            "write /home/me/.openclaw/openclaw.json",          // phase 2, binding removed
            "write /home/me/.openclaw/openclaw.json",          // phase 2, account removed
            "write /home/me/.hermes/profiles/support/.env",    // phase 3, channels.help block
            "remove /home/me/agents/support/AGENTS.md",        // phase 4
            "write /home/me/.openclaw/openclaw.json",          // phase 4, entry removed
        ]
    );
    assert_eq!(ran[1].1.as_deref(), Some(config_yaml("/home/me").as_str()));
    let unbound = json(&ran[2].1);
    assert!(unbound.get("bindings").is_none());
    assert_eq!(
        unbound["channels"]["slack"]["accounts"]["help"]["botToken"],
        "xoxb-1-example"
    );
    let released = json(&ran[3].1);
    assert!(released.get("channels").is_none());
    assert!(released["agents"]["entries"].get("support").is_some());
    assert_eq!(ran[4].1.as_deref(), Some(ENV_WITH_HELP));
    assert_eq!(ran[6].1.as_deref(), Some(BEFORE));
    assert_eq!(state.agents["support"].provider, "hermes");
    assert!(state.agents["support"].retiring.is_none() && state.released.is_empty());

    let (state, ran) = apply_switch(&openclaw(), &state, &fs, dir.path());
    let ops: Vec<&str> = ran.iter().map(|(op, _)| op.as_str()).collect();
    assert_eq!(
        ops,
        [
            "write /home/me/agents/support/AGENTS.md",      // phase 1
            "write /home/me/.openclaw/openclaw.json",       // phase 1, entry
            "write /home/me/.hermes/profiles/support/.env", // phase 2, channels.help block removed
            "write /home/me/.openclaw/openclaw.json",       // phase 3, account
            "write /home/me/.openclaw/openclaw.json",       // phase 3, binding
            "remove /home/me/.hermes/profiles/support/SOUL.md", // phase 4
            "remove /home/me/.hermes/profiles/support/config.yaml", // phase 4, the block was the whole file
        ]
    );
    let entry = json(&ran[1].1);
    assert!(entry["agents"]["entries"].get("support").is_some() && entry.get("channels").is_none());
    assert_eq!(ran[2].1.as_deref(), Some(KEY_LINE));
    let account = json(&ran[3].1);
    assert!(
        account["channels"]["slack"]["accounts"]
            .get("help")
            .is_some()
    );
    assert!(account.get("bindings").is_none());
    assert_eq!(json(&ran[4].1)["bindings"][0]["comment"], "escadre:help");
    assert_eq!(state.agents["support"].provider, "openclaw");
    assert!(state.agents["support"].retiring.is_none() && state.released.is_empty());
    let files = fs.fs.files();
    assert_eq!(files["/home/me/.hermes/profiles/support/.env"], KEY_LINE);
    assert!(!files.contains_key("/home/me/.hermes/profiles/support/config.yaml"));
    assert_eq!(
        yours(&files["/home/me/.openclaw/openclaw.json"]),
        yours(BEFORE)
    );
}
