//! Switching an agent with a channel between `openclaw` and `hermes` (M5 spec §9.2): through the
//! CLI, locally and through the fake `ssh`, and through the core engine on a recording file
//! system.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use common::Fleet;
use common::sweep::{Canaries, Outcome, assert_no_canary, match_the_last_apply};
use escadre_core::{
    PlanInputs, PlanOutput, ProviderResolver, State, apply_plan, compute_plan_with, load_config,
    resolve_config,
};
use escadre_hermes::Hermes;
use escadre_openclaw::OpenClaw;
use escadre_provider::testing::MemoryFs;
use escadre_provider::{FileSystem, HostInfo, Provider, ProviderContext, Result};
use serde_json::Value;

/// §9.2's `hermes` version.
const HERMES: &str = "channels:\n  help:\n    type: slack\n    token: ${SLACK_BOT_TOKEN}\n    app_token: ${SLACK_APP_TOKEN}\n    users: [U024BE7LH]\n\nagents:\n  support:\n    provider: hermes\n    workspace: ~/agents/support\n    role: ./roles/support.md\n    listens: [help]\n";
const ROLE: &str = "Answer support questions.\n";
/// Hermes's `SOUL.md` and OpenClaw's `AGENTS.md`: the managed comment, a blank line and the role.
const MANAGED_ROLE: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nAnswer support questions.\n";
/// M4 spec §7.3's `openclaw.json` before.
const BEFORE: &str = "{\n  \"gateway\": {\n    \"port\": 18789\n  },\n  \"agents\": {\n    \"ownership\": \"explicit\",\n    \"entries\": {\n      \"main\": {\n        \"workspace\": \"/home/me/openclaw-main\"\n      }\n    }\n  }\n}\n";
/// The user's line in the profile's `.env`.
const KEY_LINE: &str = "OPENROUTER_API_KEY=sk-or-example\n";
/// That line's value: Escadre never shows or keeps it.
const YOUR_KEY: &[(&str, &str)] = &[("OPENROUTER_API_KEY", "sk-or-example")];
const VALUES: &[(&str, &str)] = &[
    ("SLACK_BOT_TOKEN", "xoxb-1-example"),
    ("SLACK_APP_TOKEN", "xapp-1-example"),
];
/// What Hermes keeps in the profile, sessions and memories: no switch touches them.
const HERMES_DATA: &[(&str, &str)] = &[
    ("state.db", "session history\n"),
    (
        "sessions/session_20261101_090000.json",
        "{\"messages\": []}\n",
    ),
    ("memories/MEMORY.md", "The team answers in English.\n"),
];
const OPENCLAW_JSON: &str = ".openclaw/openclaw.json";
const PROFILE: &str = ".hermes/profiles/support";
/// The host of the remote runs.
const HOST: &str = "ops-1.internal";
const NO_CHANGES: &str = "\n  No changes. Your agents match escadre.yaml.\n";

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

/// `openclaw.json` once the agent is on OpenClaw, for the host's home `home`: yours, then its
/// entry, its account and its binding (M4 spec §7.3's shape).
fn with_support(home: &str) -> String {
    format!(
        "{{\n  \"gateway\": {{\n    \"port\": 18789\n  }},\n  \"agents\": {{\n    \"ownership\": \"explicit\",\n    \"entries\": {{\n      \"main\": {{\n        \"workspace\": \"/home/me/openclaw-main\"\n      }},\n      \"support\": {{\n        \"contextInjection\": \"always\",\n        \"workspace\": \"{home}/agents/support\"\n      }}\n    }}\n  }},\n  \"channels\": {{\n    \"slack\": {{\n      \"accounts\": {{\n        \"help\": {{\n          \"appToken\": \"xapp-1-example\",\n          \"botToken\": \"xoxb-1-example\"\n        }}\n      }}\n    }}\n  }},\n  \"bindings\": [\n    {{\n      \"agentId\": \"support\",\n      \"comment\": \"escadre:help\",\n      \"match\": {{\n        \"accountId\": \"help\",\n        \"channel\": \"slack\"\n      }}\n    }}\n  ]\n}}\n"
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

fn json(text: &Option<String>) -> Value {
    serde_json::from_str(text.as_deref().unwrap()).unwrap()
}

/// What an apply ran: `write <path>` or `remove <path>`, with what each write wrote.
type Ran = Vec<(String, Option<String>)>;

/// `ran`'s operations, with paths under `home` written relative to it, as §9.2 lists them.
fn operations(ran: &Ran, home: &str) -> Vec<String> {
    ran.iter()
        .map(|(op, _)| op.replacen(&format!(" {home}/"), " ", 1))
        .collect()
}

/// §9.2's operations for openclaw → hermes, paths under the home: the profile's files, the bot
/// released from `openclaw.json` (binding, then account), bound in the profile's `.env`, then
/// the rest of OpenClaw's side removed.
const TO_HERMES: [&str; 7] = [
    "write .hermes/profiles/support/SOUL.md",     // phase 1
    "write .hermes/profiles/support/config.yaml", // phase 1, settings block
    "write .openclaw/openclaw.json",              // phase 2, binding removed
    "write .openclaw/openclaw.json",              // phase 2, account removed
    "write .hermes/profiles/support/.env",        // phase 3, channels.help block
    "remove agents/support/AGENTS.md",            // phase 4
    "write .openclaw/openclaw.json",              // phase 4, entry removed
];

/// §9.2's operations for hermes → openclaw: OpenClaw's files and entry, the bot released from the
/// profile's `.env`, bound in `openclaw.json` (account, then binding), then the rest of the
/// profile's side removed.
const TO_OPENCLAW: [&str; 7] = [
    "write agents/support/AGENTS.md",              // phase 1
    "write .openclaw/openclaw.json",               // phase 1, entry
    "write .hermes/profiles/support/.env",         // phase 2, channels.help block removed
    "write .openclaw/openclaw.json",               // phase 3, account
    "write .openclaw/openclaw.json",               // phase 3, binding
    "remove .hermes/profiles/support/SOUL.md",     // phase 4
    "remove .hermes/profiles/support/config.yaml", // phase 4, the block was the whole file
];

/// `ran` is `TO_HERMES` in `home`, each write with what it must hold.
fn assert_ran_to_hermes(ran: &Ran, home: &str) {
    assert_eq!(operations(ran, home), TO_HERMES);
    assert_eq!(ran[0].1.as_deref(), Some(MANAGED_ROLE));
    assert_eq!(ran[1].1.as_deref(), Some(config_yaml(home).as_str()));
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
}

/// `ran` is `TO_OPENCLAW` in `home`, each write with what it must hold.
fn assert_ran_to_openclaw(ran: &Ran, home: &str) {
    assert_eq!(operations(ran, home), TO_OPENCLAW);
    assert_eq!(ran[0].1.as_deref(), Some(MANAGED_ROLE));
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
    assert_eq!(ran[4].1.as_deref(), Some(with_support(home).as_str()));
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
                "  ! {}: Escadre's hermes support for sharing config.yaml with Hermes is experimental  {}\n    → after apply, check that hermes -p support starts and that escadre drift stays clean\n",
                self.inspected(),
                self.at(9, 3),
            )
        } else {
            String::new()
        };
        format!(
            "  ! support: Escadre's hermes support for channels through one gateway per profile is experimental  {}\n    → test it after apply, or remove help from listens\n{shared}  ! {}: profile support stores secrets in plaintext: SLACK_BOT_TOKEN, SLACK_APP_TOKEN, OPENROUTER_API_KEY  {}\n    → keep ~/.hermes/profiles/support readable only by you (Escadre writes its files there with mode 600)\n",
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
            ("hermes", "updated") => {
                "restart its gateway to load the changes: hermes -p support gateway"
            }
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

/// OpenClaw's config and the profile of §9.2, in `home`: your `.env` line, and the sessions and
/// memories Hermes keeps there.
fn setup_home(home: &Path) {
    std::fs::create_dir_all(home.join(".openclaw")).unwrap();
    std::fs::write(home.join(OPENCLAW_JSON), BEFORE).unwrap();
    std::fs::create_dir_all(home.join(PROFILE)).unwrap();
    std::fs::write(home.join(PROFILE).join(".env"), KEY_LINE).unwrap();
    for (relative, content) in HERMES_DATA {
        let path = home.join(PROFILE).join(relative);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
}

/// The sessions and memories in `home`'s profile are as `setup_home` left them.
fn assert_hermes_data_kept(home: &Path) {
    for (relative, content) in HERMES_DATA {
        let path = home.join(PROFILE).join(relative);
        assert_eq!(
            std::fs::read_to_string(&path).ok().as_deref(),
            Some(*content),
            "{relative}"
        );
    }
}

/// §9.2's project on this machine, or with `remote` on target `ops` through the fake `ssh`, with
/// `config` as its `escadre.yaml` (the local version: `on_ops` is applied here). Returns it and
/// the home §9.2's files live in. On the host, what `ssh` writes is recorded from the start.
fn site(remote: bool, config: &str) -> (Fleet, PathBuf) {
    let f = Fleet::new("");
    configure(&f, remote, config);
    std::fs::create_dir_all(f.project.path("roles")).unwrap();
    std::fs::write(f.project.path("roles/support.md"), ROLE).unwrap();
    let home = if remote {
        f.record_writes(HOST);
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

/// The commands run in `f` with §9.2's values: neither a value nor your own key from the
/// profile's `.env` ever shows in what they print or in what Escadre keeps.
struct Sweep<'a> {
    f: &'a Fleet,
    values: Canaries,
}

impl<'a> Sweep<'a> {
    fn new(f: &'a Fleet) -> Sweep<'a> {
        Sweep {
            f,
            values: Canaries::new(f, VALUES, false),
        }
    }

    /// `escadre <args>`, with the values in its environment.
    fn run(&self, args: &[&str]) -> Outcome {
        let out = self.values.run(self.f, args);
        assert_no_canary(YOUR_KEY, &format!("{args:?} stdout"), &out.1);
        assert_no_canary(YOUR_KEY, &format!("{args:?} stderr"), &out.2);
        out
    }

    /// Neither state nor what `ssh` got holds a value or your key (`Canaries::assert_nothing_kept`).
    fn assert_nothing_kept(&self, remote: bool) {
        self.values.assert_nothing_kept(self.f, remote);
        let yours = Canaries {
            values: YOUR_KEY,
            through_dotenv: false,
        };
        yours.assert_nothing_kept(self.f, remote);
    }
}

/// Where `HOST`'s log of `ssh` arguments and its record of writes stand, for `ran_on_host`.
fn mark(f: &Fleet) -> (usize, usize) {
    (f.args_log().lines().count(), f.writes(HOST).len())
}

/// What ran on `HOST` since `mark`, read from the commands in `ssh`'s argument log: `write <path>`
/// with what the host was given to write (`None` for a write that failed), `remove <path>`.
fn ran_on_host(f: &Fleet, (args, writes): (usize, usize)) -> Ran {
    let given = f.writes(HOST);
    let mut given = given[writes..].iter();
    let path = |rest: &str| rest.split('\'').next().unwrap().to_string();
    f.args_log()
        .lines()
        .skip(args)
        .filter_map(|arg| {
            if let Some(rest) = arg.strip_prefix("rm -f '") {
                Some((format!("remove {}", path(rest)), None))
            } else if arg.contains("cat > ") {
                let rest = arg.strip_prefix("if [ -d '").unwrap();
                Some((format!("write {}", path(rest)), given.next().cloned()))
            } else {
                None
            }
        })
        .collect()
}

/// Applies §9.2's `openclaw` version, then runs both directions of §9.2 on this machine or, with
/// `remote`, through the fake `ssh`: each `plan` prints §9.2's stderr and stdout, `apply` without
/// `--handover` refuses and writes nothing, and with it prints §9.2's lines (over `ssh`, after
/// §9.2's operations). No command prints a value, and neither state nor what `ssh` got holds one.
fn switch_both_ways(remote: bool) {
    let (f, home) = site(remote, &openclaw());
    let expected = Expected {
        host: remote.then_some(HOST),
    };
    let sweep = Sweep::new(&f);
    let escadre = |args: &[&str]| sweep.run(args);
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
    let start = remote.then(|| mark(&f));
    let (code, out, err) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!((code, err.as_str()), (Some(0), stderr.as_str()));
    assert_eq!(out, format!("{stdout}{}", expected.applied("hermes")));
    if let Some(start) = start {
        assert_ran_to_hermes(&ran_on_host(&f, start), &home_text);
    }
    assert_eq!(read(&format!("{PROFILE}/SOUL.md")).unwrap(), MANAGED_ROLE);
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), ENV_WITH_HELP);
    assert_eq!(
        read(&format!("{PROFILE}/config.yaml")).unwrap(),
        config_yaml(&home_text)
    );
    assert_hermes_data_kept(&home);
    assert_eq!(read(OPENCLAW_JSON).unwrap(), BEFORE, "back to yours");
    assert!(!home.join("agents/support/AGENTS.md").exists());
    // No tombstone or handover left: the next plan only warns as any plan of this version does.
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), NO_CHANGES.to_string(), expected.on_hermes(false))
    );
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
    let start = remote.then(|| mark(&f));
    let (code, out, err) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!((code, err.as_str()), (Some(0), stderr.as_str()));
    assert_eq!(out, format!("{stdout}{}", expected.applied("openclaw")));
    if let Some(start) = start {
        assert_ran_to_openclaw(&ran_on_host(&f, start), &home_text);
    }
    // Your line, your part of openclaw.json and what Hermes keeps in the profile survive; the
    // profile loses only Escadre's files.
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), KEY_LINE);
    for gone in ["config.yaml", "SOUL.md"] {
        assert!(!profile.join(gone).exists(), "{gone}");
    }
    assert_hermes_data_kept(&home);
    let json = read(OPENCLAW_JSON).unwrap();
    assert_eq!(yours(&json), yours(BEFORE));
    assert_eq!(json, with_support(&home_text));
    assert_eq!(read("agents/support/AGENTS.md").unwrap(), MANAGED_ROLE);
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), NO_CHANGES.to_string(), expected.on_openclaw())
    );
    match_the_last_apply(&escadre);
    sweep.assert_nothing_kept(remote);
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

/// The agent's records in `f`'s state: its own, then its `retiring` one (empty without), each as
/// its provider followed by the labels of what it holds, and the bots with a tombstone.
fn records(f: &Fleet) -> (Vec<String>, Vec<String>, Vec<String>) {
    let state: Value = serde_json::from_str(&f.project.read(".escadre/state.json")).unwrap();
    let support = &state["agents"]["support"];
    let record = |record: &Value| -> Vec<String> {
        let Some(resources) = record["resources"].as_object() else {
            return Vec::new();
        };
        let labels = resources
            .values()
            .map(|r| format!("  {}", r["label"].as_str().unwrap()));
        std::iter::once(record["provider"].as_str().unwrap().to_string())
            .chain(labels)
            .collect()
    };
    let released = state["released"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|r| r["bot"].as_str().unwrap().to_string())
        .collect();
    (record(support), record(&support["retiring"]), released)
}

/// The hermes record once phase 1 and phase 3 have recorded it.
const HERMES_RECORD: [&str; 4] = [
    "hermes",
    "  ~/.hermes/profiles/support/SOUL.md",
    "  ~/.hermes/profiles/support/config.yaml (settings)",
    "  ~/.hermes/profiles/support/.env (channels.help)",
];
/// The openclaw record without its channel resources.
const OPENCLAW_RECORD: [&str; 3] = [
    "openclaw",
    "  AGENTS.md",
    "  ~/.openclaw/openclaw.json (agents.entries.support)",
];

#[test]
fn resumes_a_switch_that_failed_between_create_and_destroy_on_a_host() {
    let (f, home) = site(true, &openclaw());
    let home_text = home.to_string_lossy().into_owned();
    let expected = Expected { host: Some(HOST) };
    let sweep = Sweep::new(&f);
    let escadre = |args: &[&str]| sweep.run(args);
    let read = |relative: &str| std::fs::read_to_string(home.join(relative)).ok();
    let failed = format!("  ✕ support on {HOST}: command failed on {HOST}: disk full\n");
    assert_eq!(escadre(&["apply", "--yes"]).0, Some(0));

    // openclaw → hermes: the sixth write, the entry's removal from openclaw.json in phase 4, fails.
    // The bot is bound to hermes alone; OpenClaw's entry waits under `retiring`.
    configure(&f, true, HERMES);
    let start = mark(&f);
    f.fail_write(HOST, 6);
    let (code, _, stderr) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains(&failed), "{stderr}");
    let ran = ran_on_host(&f, start);
    assert_eq!(operations(&ran, &home_text), TO_HERMES);
    assert_eq!(ran[6].1, None, "the write that failed");
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), ENV_WITH_HELP);
    let left: Value = serde_json::from_str(&read(OPENCLAW_JSON).unwrap()).unwrap();
    assert!(left.get("bindings").is_none() && left.get("channels").is_none());
    assert!(left["agents"]["entries"].get("support").is_some());
    let (own, retiring, released) = records(&f);
    assert_eq!(own, HERMES_RECORD);
    assert_eq!(retiring[0], "openclaw");
    assert!(
        retiring.contains(&OPENCLAW_RECORD[2].to_string()),
        "{retiring:?}"
    );
    assert_eq!(released, Vec::<String>::new());
    // The next apply resumes the destroy; no bot changes hands any more, so no `--handover`.
    let destroy = "\n  - support  openclaw  destroy (after create)  on ops\n\n  1 to destroy\n";
    let warnings = expected.on_hermes(false);
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), destroy.to_string(), warnings.clone())
    );
    let start = mark(&f);
    assert_eq!(
        escadre(&["apply", "--yes"]),
        (
            Some(0),
            format!(
                "{destroy}\n  ✓ support  openclaw  destroyed  on ops\n{}\n  Done. 1 destroyed.\n",
                expected.hint("openclaw", "destroyed")
            ),
            warnings.clone()
        )
    );
    // Its one write is the entry's removal.
    let ran = ran_on_host(&f, start);
    let writes: Vec<_> = ran
        .iter()
        .filter(|(op, _)| op.starts_with("write "))
        .collect();
    assert_eq!(writes.len(), 1);
    assert_eq!(writes[0].1.as_deref(), Some(BEFORE));
    assert_eq!(read(OPENCLAW_JSON).unwrap(), BEFORE);
    assert!(read("agents/support/AGENTS.md").is_none());
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), NO_CHANGES.to_string(), warnings)
    );
    match_the_last_apply(&escadre);

    // hermes → openclaw: the third write, the hermes block's removal from `.env` in phase 2,
    // fails. OpenClaw has its entry, not the bot; the hermes block still holds it, under
    // `retiring`.
    configure(&f, true, &openclaw());
    let start = mark(&f);
    f.fail_write(HOST, 3);
    let (code, _, stderr) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(stderr.contains(&failed), "{stderr}");
    let ran = ran_on_host(&f, start);
    assert_eq!(operations(&ran, &home_text), TO_OPENCLAW[..3]);
    let entry = json(&ran[1].1);
    assert!(entry["agents"]["entries"].get("support").is_some() && entry.get("channels").is_none());
    assert_eq!(ran[2].1, None, "the write that failed");
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), ENV_WITH_HELP);
    let (own, retiring, released) = records(&f);
    assert_eq!(own, OPENCLAW_RECORD);
    assert_eq!(retiring, HERMES_RECORD);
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
    let start = mark(&f);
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
    // Released from the profile before OpenClaw binds it: the rest of §9.2's operations.
    let ran = ran_on_host(&f, start);
    assert_eq!(operations(&ran, &home_text), TO_OPENCLAW[2..]);
    assert_eq!(ran[0].1.as_deref(), Some(KEY_LINE));
    assert!(json(&ran[1].1).get("bindings").is_none());
    assert_eq!(ran[2].1.as_deref(), Some(with_support(&home_text).as_str()));
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), KEY_LINE);
    for gone in ["config.yaml", "SOUL.md"] {
        assert!(read(&format!("{PROFILE}/{gone}")).is_none(), "{gone}");
    }
    assert_hermes_data_kept(&home);
    assert_eq!(read(OPENCLAW_JSON).unwrap(), with_support(&home_text));
    let (own, retiring, released) = records(&f);
    let bound = [
        "  ~/.openclaw/openclaw.json (channels.slack.accounts.help)",
        "  ~/.openclaw/openclaw.json (bindings: help)",
    ];
    assert_eq!(own, [&OPENCLAW_RECORD[..], &bound].concat());
    assert_eq!((retiring, released), (vec![], vec![]));
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), NO_CHANGES.to_string(), expected.on_openclaw())
    );
    match_the_last_apply(&escadre);
    sweep.assert_nothing_kept(true);
}

#[test]
fn asks_for_the_handover_again_when_a_switch_leaves_the_bot_bound_to_none_on_a_host() {
    let (f, home) = site(true, &openclaw());
    let home_text = home.to_string_lossy().into_owned();
    let expected = Expected { host: Some(HOST) };
    let sweep = Sweep::new(&f);
    let escadre = |args: &[&str]| sweep.run(args);
    let read = |relative: &str| std::fs::read_to_string(home.join(relative)).ok();
    assert_eq!(escadre(&["apply", "--yes"]).0, Some(0));

    // openclaw → hermes: the fifth write, the channels.help block in phase 3, fails. Released
    // from OpenClaw and bound to no one, the bot keeps OpenClaw's tombstone.
    configure(&f, true, HERMES);
    let start = mark(&f);
    f.fail_write(HOST, 5);
    let (code, _, stderr) = escadre(&["apply", "--yes", "--handover"]);
    assert_eq!(code, Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!(
            "  ✕ support on {HOST}: command failed on {HOST}: disk full\n"
        )),
        "{stderr}"
    );
    let ran = ran_on_host(&f, start);
    assert_eq!(operations(&ran, &home_text), TO_HERMES[..5]);
    assert_eq!(ran[4].1, None, "the write that failed");
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), KEY_LINE);
    let left: Value = serde_json::from_str(&read(OPENCLAW_JSON).unwrap()).unwrap();
    assert!(left.get("bindings").is_none() && left.get("channels").is_none());
    let (own, retiring, released) = records(&f);
    assert_eq!(own, HERMES_RECORD, "recorded before it was written");
    assert_eq!(retiring, OPENCLAW_RECORD);
    assert_eq!(released, ["SLACK_BOT_TOKEN"]);
    // The tombstone names support on openclaw, not the hermes record that wants the bot: the
    // next apply asks for the handover again, and binds the bot in phase 3 before phase 4 goes on.
    let update = format!(
        "\n  ~ support  hermes    update  on ops\n      ~ listens  help  (handover from support on openclaw at {HOST}, removed earlier)\n      ~ {HOST}:~/.hermes/profiles/support/.env (channels.help)  (deleted outside Escadre)\n  - support  openclaw  destroy (after create)  on ops\n\n  1 to update, 1 to destroy\n"
    );
    let held = format!("on openclaw at {HOST}");
    let stderr = format!(
        "{}{}",
        expected
            .handover("openclaw")
            .replacen(&held, &format!("{held}, removed earlier"), 1),
        expected.on_hermes(false)
    );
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
    let start = mark(&f);
    assert_eq!(
        escadre(&["apply", "--yes", "--handover"]),
        (
            Some(0),
            format!(
                "{update}\n  ✓ support  hermes    updated  on ops\n{}  ✓ support  openclaw  destroyed  on ops\n{}\n  Done. 1 updated, 1 destroyed.\n",
                expected.hint("hermes", "updated"),
                expected.hint("openclaw", "destroyed"),
            ),
            stderr
        )
    );
    let ran = ran_on_host(&f, start);
    assert_eq!(operations(&ran, &home_text), TO_HERMES[4..]);
    assert_eq!(ran[0].1.as_deref(), Some(ENV_WITH_HELP));
    assert_eq!(ran[2].1.as_deref(), Some(BEFORE));
    assert_eq!(read(&format!("{PROFILE}/.env")).unwrap(), ENV_WITH_HELP);
    assert_eq!(read(OPENCLAW_JSON).unwrap(), BEFORE);
    assert_hermes_data_kept(&home);
    let (own, retiring, released) = records(&f);
    assert_eq!(own, HERMES_RECORD);
    assert_eq!((retiring, released), (vec![], vec![]));
    assert_eq!(
        escadre(&["plan"]),
        (Some(0), NO_CHANGES.to_string(), expected.on_hermes(false))
    );
    match_the_last_apply(&escadre);
    sweep.assert_nothing_kept(true);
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
    fn since(&self, from: usize) -> Ran {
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

/// The plan's `channel/handover` diagnostic, if any.
fn handover(out: &PlanOutput) -> Option<&escadre_provider::Diagnostic> {
    out.channel_diagnostics
        .iter()
        .find(|d| d.code == "channel/handover")
}

/// Plans `config` against `state` with §9.2's values and applies it with `--handover`, on `fs`.
/// Returns the new state and what ran.
fn apply_switch(config: &str, state: &State, fs: &Recorder, dir: &Path) -> (State, Ran) {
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
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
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
            ..PlanInputs::default()
        };
        compute_plan_with(&resolution.agents, state, &providers, &ctx, &inputs)
    };
    let switching = !state.agents.is_empty();
    if switching {
        // Without `--handover`, the plan holds the handover as an error, so `apply` stops there.
        assert!(handover(&plan(true)).unwrap().is_error());
    }
    let out = plan(false);
    // With it, the handover is a warning, and nothing stops the plan.
    assert_eq!(handover(&out).is_some(), switching);
    for diagnostics in [&out.channel_diagnostics, &out.diagnostics] {
        assert!(diagnostics.iter().all(|d| !d.is_error()), "{diagnostics:?}");
    }
    let from = fs.fs.ops().len();
    let next = apply_plan(&out.plan, state, dir, &providers, &ctx, &mut |_| {}).unwrap();
    (next, fs.since(from))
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
    assert_ran_to_hermes(&ran, "/home/me");
    assert_eq!(state.agents["support"].provider, "hermes");
    assert!(state.agents["support"].retiring.is_none() && state.released.is_empty());

    let (state, ran) = apply_switch(&openclaw(), &state, &fs, dir.path());
    assert_ran_to_openclaw(&ran, "/home/me");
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
