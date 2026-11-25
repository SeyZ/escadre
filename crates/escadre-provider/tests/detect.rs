//! M7's contract (spec §3): defaults, field names, the read-only file system, entries and probes.

use std::collections::{BTreeMap, BTreeSet};

use escadre_provider::http::{HttpRequest, HttpResponse, HttpTransport};
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    Account, AgentSpec, DetectContext, Detection, Diagnostic, DirEntry, EntryKind, Error,
    FileSystem, HostInfo, ImportedAgent, ImportedRights, ImportedSecret, ListContext, Probe,
    Provider, ProviderContext, ReadOnlyFs, Resource, Result, Secret, Starter, Unsupported,
    VersionOutput,
};
use serde_json::json;

struct Minimal;

impl Provider for Minimal {
    fn name(&self) -> &str {
        "x"
    }
    fn check(&self, _agent: &AgentSpec) -> Vec<Diagnostic> {
        Vec::new()
    }
    fn render(&self, _agent: &AgentSpec, _host: &HostInfo) -> Result<Vec<Resource>> {
        Ok(Vec::new())
    }
    fn read(&self, _id: &str, _ctx: &ProviderContext) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _resource: &Resource, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _id: &str, _ctx: &ProviderContext) -> Result<()> {
        Ok(())
    }
}

fn ctx(fs: &dyn FileSystem) -> ProviderContext<'_> {
    ProviderContext {
        fs,
        home: "/home/me".into(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    }
}

#[test]
fn gives_providers_without_m7_methods_the_defaults() {
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    let detection = Minimal.detect(&DetectContext {
        host: ctx(&fs),
        probe: &probe,
    });
    assert_eq!(
        detection,
        Detection {
            installed: true,
            version: None,
            diagnostics: vec![Diagnostic::warning(
                "x/no-detect",
                "escadre-provider-x doesn't say whether its tool is installed"
            )],
        }
    );
    assert!(probe.calls().is_empty());
    assert_eq!(Minimal.starter(), None);
    let listed = Minimal.list(&ListContext {
        host: ctx(&fs),
        paths: Vec::new(),
    });
    assert_eq!(
        listed,
        Err(Error::from(Diagnostic::error(
            "import/unsupported",
            "escadre-provider-x can't list its agents"
        )))
    );
    assert_eq!(Minimal.ping(&ctx(&fs)), Ok(()));
    assert_eq!(
        Minimal.normalize("file:/w/a", " a \n\n"),
        Ok(" a \n\n".to_string())
    );
}

#[test]
fn serializes_the_new_types_with_the_spec_field_names() {
    let detection = Detection {
        installed: true,
        version: Some("2.1.322".into()),
        diagnostics: Vec::new(),
    };
    assert_eq!(
        serde_json::to_value(&detection).unwrap(),
        json!({ "installed": true, "version": "2.1.322" })
    );
    let starter = Starter {
        workspace: true,
        allow: vec!["files.read".into()],
        ..Starter::default()
    };
    assert_eq!(
        serde_json::to_value(&starter).unwrap(),
        json!({ "workspace": true, "allow": ["files.read"] })
    );
    let agent = ImportedAgent {
        name: "support".into(),
        identity: "support".into(),
        native: "agents.entries.support".into(),
        name_is_native: true,
        role: "Answer.\n".into(),
        rights: ImportedRights::default(),
        secrets: vec![ImportedSecret {
            name: "SUPPORT_SLACK_BOT_TOKEN".into(),
            from: "~/.openclaw/openclaw.json (channels.slack.accounts.support.botToken)".into(),
        }],
        vars: BTreeMap::from([(
            "SUPPORT_SLACK_BOT_TOKEN".to_string(),
            Secret::new("xoxb-canary".into()),
        )]),
        files: vec!["file:/home/me/w/AGENTS.md".into()],
        unsupported: vec![
            Unsupported::new("bindings[2]", "matches on guildId, which Escadre doesn't manage")
                .with_fix("leave main out of Escadre for now: removing the condition would route more messages to it"),
        ],
        ..ImportedAgent::default()
    };
    let value = serde_json::to_value(&agent).unwrap();
    assert_eq!(
        value,
        json!({
            "name": "support",
            "identity": "support",
            "native": "agents.entries.support",
            "nameIsNative": true,
            "role": "Answer.\n",
            "rights": { "allow": [], "ask": [], "deny": [] },
            "secrets": [{ "name": "SUPPORT_SLACK_BOT_TOKEN", "from": "~/.openclaw/openclaw.json (channels.slack.accounts.support.botToken)" }],
            "vars": { "SUPPORT_SLACK_BOT_TOKEN": "xoxb-canary" },
            "files": ["file:/home/me/w/AGENTS.md"],
            "unsupported": [{
                "label": "bindings[2]",
                "message": "matches on guildId, which Escadre doesn't manage",
                "fix": "leave main out of Escadre for now: removing the condition would route more messages to it"
            }]
        })
    );
    assert_eq!(
        serde_json::from_value::<ImportedAgent>(value).unwrap(),
        agent
    );
    assert!(
        !format!("{agent:?}").contains("canary"),
        "Debug never shows a value"
    );
    assert_eq!(
        serde_json::to_value(DirEntry::new("SKILL.md", EntryKind::Symlink)).unwrap(),
        json!({ "name": "SKILL.md", "kind": "symlink" })
    );
    assert_eq!(
        serde_json::to_value(VersionOutput::Exited(1)).unwrap(),
        json!({ "exited": 1 })
    );
}

#[test]
fn refuses_writes_while_detecting_or_listing() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.claude.json", "{}");
    let detecting = ReadOnlyFs::new(&fs, "claude-code", "detecting");
    let refused = Err(Error::Message(
        "claude-code tried to write while detecting".into(),
    ));
    assert_eq!(detecting.write("/home/me/a", "x"), refused);
    assert_eq!(detecting.write_private("/home/me/a", "x"), refused);
    assert_eq!(detecting.remove("/home/me/.claude.json", None), refused);
    let listing = ReadOnlyFs::new(&fs, "hermes", "listing");
    assert_eq!(
        listing.write("/home/me/a", "x"),
        Err(Error::Message("hermes tried to write while listing".into()))
    );
    assert_eq!(
        listing.read("/home/me/.claude.json").unwrap(),
        Some("{}".into())
    );
    assert!(listing.exists("/home/me").unwrap());
    assert_eq!(
        listing.list_dir("/home/me").unwrap(),
        Some(vec![".claude.json".into()])
    );
    assert_eq!(
        listing.entries("/home/me").unwrap(),
        Some(vec![DirEntry::new(".claude.json", EntryKind::File)])
    );
    assert!(fs.ops().is_empty(), "nothing reached the file system");
    let host = ctx(&fs);
    let wrapped = host.with_fs(&listing);
    assert_eq!(
        (wrapped.home.as_str(), wrapped.fs.write("/x", "")),
        (
            "/home/me",
            Err(Error::Message("hermes tried to write while listing".into()))
        )
    );
}

/// A transport no test may reach: detecting sends nothing.
struct Unreachable;

impl HttpTransport for Unreachable {
    fn send(&self, _request: &HttpRequest) -> Result<HttpResponse> {
        Err(Error::Message("detect sent a request".into()))
    }
}

#[test]
fn gives_detect_no_transport_on_an_api_placement() {
    let account = Account {
        target: Some("prod".into()),
        key_var: "PROD_ANTHROPIC_API_KEY".into(),
        base_url: "https://api.anthropic.com".into(),
    };
    let transport = Unreachable;
    let fs = MemoryFs::new();
    let placement = ProviderContext {
        env_present: BTreeSet::from(["PROD_ANTHROPIC_API_KEY".to_string()]),
        http: Some(&transport),
        account: Some(account.clone()),
        ..ctx(&fs)
    };
    let read_only = ReadOnlyFs::new(&fs, "claude-managed-agents", "detecting");
    let wrapped = placement.with_fs(&read_only);
    assert!(
        wrapped.http.is_some(),
        "with_fs keeps the placement as it is"
    );
    let probe = FakeProbe::new();
    let detecting = DetectContext::new(wrapped, &probe);
    assert!(
        detecting.host.http.is_none(),
        "detect never gets a transport"
    );
    assert_eq!(detecting.host.account, Some(account));
    assert_eq!(
        detecting.host.env_present,
        BTreeSet::from(["PROD_ANTHROPIC_API_KEY".to_string()])
    );
    assert_eq!(
        detecting.host.fs.write("/x", ""),
        Err(Error::Message(
            "claude-managed-agents tried to write while detecting".into()
        ))
    );
}

#[test]
fn lists_entries_without_following_symlinks() {
    let fs = MemoryFs::new();
    fs.set("/w/.claude/skills/review/SKILL.md", "---\n");
    fs.set("/w/.claude/skills/review/notes.md", "x");
    fs.set_dir("/w/.claude/skills/empty");
    fs.set_symlink("/w/.claude/skills/linked", "/elsewhere/skill");
    fs.set_symlink("/w/.claude/skills/review/README.md", "notes.md");
    fs.set_symlink("/w/loop", "/w/loop");
    assert_eq!(
        fs.entries("/w/.claude/skills").unwrap(),
        Some(vec![
            DirEntry::new("empty", EntryKind::Dir),
            DirEntry::new("linked", EntryKind::Symlink),
            DirEntry::new("review", EntryKind::Dir),
        ])
    );
    assert_eq!(
        fs.entries("/w/.claude/skills/review").unwrap(),
        Some(vec![
            DirEntry::new("README.md", EntryKind::Symlink),
            DirEntry::new("SKILL.md", EntryKind::File),
            DirEntry::new("notes.md", EntryKind::File),
        ])
    );
    assert_eq!(
        fs.entries("/w/.claude/skills/review/SKILL.md").unwrap(),
        None
    );
    assert_eq!(fs.entries("/nowhere").unwrap(), None);
    // `read` follows a symlink, the way a real file system does; walks never call it on one.
    assert_eq!(
        fs.read("/w/.claude/skills/review/README.md").unwrap(),
        Some("x".into())
    );
    assert!(fs.read("/w/loop").is_err(), "a loop fails, it never hangs");
}

#[test]
fn runs_only_paths_which_returned() {
    let probe = FakeProbe::new().with_tool(
        "claude",
        "/fake/bin/claude",
        VersionOutput::Line("2.1.322 (Claude Code)".into()),
    );
    assert!(
        probe.version("/fake/bin/claude").is_err(),
        "which comes first"
    );
    assert_eq!(
        probe.which("claude").unwrap(),
        Some("/fake/bin/claude".into())
    );
    assert_eq!(probe.which("codex").unwrap(), None);
    assert!(probe.which("../claude").is_err());
    assert!(probe.which("Claude").is_err());
    assert_eq!(
        probe.version("/fake/bin/claude").unwrap(),
        VersionOutput::Line("2.1.322 (Claude Code)".into())
    );
    assert!(probe.version("/bin/sh").is_err());
    assert_eq!(
        probe.calls(),
        [
            "version /fake/bin/claude",
            "which claude",
            "which codex",
            "which ../claude",
            "which Claude",
            "version /fake/bin/claude",
            "version /bin/sh"
        ]
    );
}

#[test]
fn cleans_version_lines_the_way_the_spec_says() {
    assert_eq!(
        VersionOutput::clean("\n  2.1.322 (Claude Code)\r\n"),
        Some("2.1.322 (Claude Code)".into())
    );
    assert_eq!(
        VersionOutput::clean("\u{1b}[1mcodex-cli 0.167.0\u{1b}[0m\n"),
        Some("[1mcodex-cli 0.167.0[0m".into())
    );
    assert_eq!(
        VersionOutput::clean("\u{2028}\n0.4\u{2029}.1\u{2028}\n"),
        Some("0.4.1".into())
    );
    assert_eq!(VersionOutput::clean(" \n\t\n"), None);
    assert_eq!(
        VersionOutput::clean(&"9".repeat(300)).map(|l| l.len()),
        Some(200)
    );
    assert!(escadre_provider::is_probe_name("claude-code"));
    assert!(!escadre_provider::is_probe_name(&"a".repeat(64)));
    assert!(!escadre_provider::is_probe_name("9lives"));
}

/// A probe on a host it can't reach (`which` fails), or whose tool can't run (`version` fails).
struct Failing {
    found: bool,
    calls: std::sync::Mutex<Vec<String>>,
}

impl Probe for Failing {
    fn which(&self, name: &str) -> Result<Option<String>> {
        self.calls.lock().unwrap().push(format!("which {name}"));
        match self.found {
            true => Ok(Some(format!("/opt/bin/{name}"))),
            false => Err(
                Diagnostic::error("ssh/unreachable", "can't reach ci-1.internal")
                    .with_fix("check the host is up and that ssh ci-1.internal works")
                    .with_host("ci-1.internal")
                    .into(),
            ),
        }
    }
    fn version(&self, path: &str) -> Result<VersionOutput> {
        self.calls.lock().unwrap().push(format!("version {path}"));
        Err(Error::Message(format!("can't run {path}")))
    }
}

#[test]
fn turns_a_probe_error_into_a_warning_with_its_code() {
    use escadre_provider::kit::detect::Tool;
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/.x");
    let tool = Tool {
        provider: "x",
        binary: "x",
        home: Some("/home/me/.x"),
        version: |_| None,
    };
    let unreachable = Failing {
        found: false,
        calls: Default::default(),
    };
    assert_eq!(
        tool.detect(&DetectContext::new(ctx(&fs), &unreachable)),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning("ssh/unreachable", "can't reach ci-1.internal")
                    .with_fix("check the host is up and that ssh ci-1.internal works")
                    .with_host("ci-1.internal")
            ],
        },
        "the same code, host and fix, as a warning, and nothing else is checked"
    );
    assert_eq!(*unreachable.calls.lock().unwrap(), ["which x"]);
    let broken = Failing {
        found: true,
        calls: Default::default(),
    };
    assert_eq!(
        tool.detect(&DetectContext::new(ctx(&fs), &broken)),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![Diagnostic::warning(
                "provider/failed",
                "can't run /opt/bin/x"
            )],
        },
        "an error without a code is provider/failed"
    );
    assert_eq!(
        *broken.calls.lock().unwrap(),
        ["which x", "version /opt/bin/x"]
    );
}

#[test]
fn names_a_home_that_looks_like_a_secret_through_its_variable_only_when_given_one() {
    use escadre_provider::kit::detect::Tool;
    let fs = MemoryFs::new();
    let home = "/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA";
    fs.set_dir(home);
    let tool = Tool {
        provider: "x",
        binary: "x",
        home: Some(home),
        version: |_| None,
    };
    let probe = FakeProbe::new();
    let warning = |message: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning("x/not-on-path", message).with_fix("add its directory to PATH"),
        ],
    };
    assert_eq!(
        tool.detect_naming(&DetectContext::new(ctx(&fs), &probe), Some("X_HOME")),
        warning("the folder X_HOME names exists, but x isn't on PATH"),
        "DECISIONS 118, 120 (a)"
    );
    assert_eq!(
        tool.detect(&DetectContext::new(ctx(&fs), &probe)),
        warning(&format!("{home} exists, but x isn't on PATH")),
        "without a variable, the providers that pass none print as before"
    );
    fs.set_dir("/srv/plain");
    let plain = Tool {
        home: Some("/srv/plain"),
        ..tool
    };
    assert_eq!(
        plain.detect_naming(&DetectContext::new(ctx(&fs), &probe), Some("X_HOME")),
        warning("/srv/plain exists, but x isn't on PATH"),
        "a path that doesn't look secret is shown"
    );
}

/// A file system whose `exists` fails with an error that quotes the path, as a real one does.
struct Unstatable;

impl FileSystem for Unstatable {
    fn read(&self, _path: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _path: &str, _content: &str) -> Result<()> {
        Ok(())
    }
    fn remove(&self, _path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        Ok(())
    }
    fn exists(&self, path: &str) -> Result<bool> {
        Err(Error::Message(format!("permission denied: {path}")))
    }
}

#[test]
fn names_a_home_it_cant_check_through_its_variable_when_its_path_looks_like_a_secret() {
    use escadre_provider::kit::detect::Tool;
    let home = "/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA";
    let tool = Tool {
        provider: "x",
        binary: "x",
        home: Some(home),
        version: |_| None,
    };
    let probe = FakeProbe::new();
    let warning = |message: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![Diagnostic::warning("provider/failed", message)],
    };
    assert_eq!(
        tool.detect_naming(
            &DetectContext::new(ctx(&Unstatable), &probe),
            Some("X_HOME")
        ),
        warning("can't check the folder X_HOME names"),
        "DECISIONS 120 (a): the fs error, which quotes the path, never prints"
    );
    let plain = Tool {
        home: Some("/srv/plain"),
        ..tool
    };
    assert_eq!(
        plain.detect_naming(
            &DetectContext::new(ctx(&Unstatable), &probe),
            Some("X_HOME")
        ),
        warning("permission denied: /srv/plain"),
        "a path that doesn't look secret keeps the fs error"
    );
}
