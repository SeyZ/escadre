//! `detect` and the starter for `cursor` (M8 spec §5.9, §3.5, M7 §5): `agent --version` runs
//! only from `~/.local/bin`, an `agent` found elsewhere counts when Cursor's directory exists,
//! and a `grok` line isn't Cursor.

use std::collections::{BTreeMap, BTreeSet};

use escadre_cursor::Cursor;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    DetectContext, Detection, Diagnostic, Error, FileSystem, Probe, Provider, ProviderContext,
    ReadOnlyFs, Result, VersionOutput,
};

const LOCAL_BIN: &str = "/home/me/.local/bin/agent";

fn detect_with(fs: &MemoryFs, probe: &dyn Probe, env: &[(&str, &str)]) -> Detection {
    let detection = detect_on(fs, probe, env);
    assert!(fs.ops().is_empty(), "detect never writes");
    detection
}

fn detect_on(fs: &dyn FileSystem, probe: &dyn Probe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "cursor", "detecting");
    Cursor.detect(&DetectContext {
        host: ProviderContext {
            fs: &read_only,
            home: "/home/me".into(),
            env: env
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect::<BTreeMap<_, _>>(),
            env_present: BTreeSet::new(),
            http: None,
            account: None,
            system_root: "/".into(),
            state: None,
        },
        probe,
    })
}

fn detect(fs: &MemoryFs, probe: &FakeProbe) -> Detection {
    detect_with(fs, probe, &[])
}

fn installed(version: Option<&str>) -> Detection {
    Detection {
        installed: true,
        version: version.map(String::from),
        diagnostics: vec![],
    }
}

#[test]
fn runs_agent_version_only_from_the_documented_install_location() {
    let fs = MemoryFs::new();
    let probe = FakeProbe::new().with_tool(
        "agent",
        LOCAL_BIN,
        VersionOutput::Line("2026.11.06-1a2b3c4".into()),
    );
    assert_eq!(detect(&fs, &probe), installed(Some("2026.11.06")));
    assert_eq!(
        probe.calls(),
        ["which agent".to_string(), format!("version {LOCAL_BIN}")]
    );
}

#[test]
fn takes_the_first_dotted_number_of_the_line_as_the_version() {
    let fs = MemoryFs::new();
    for (line, version) in [
        ("2026.11.06-1a2b3c4", "2026.11.06"),
        ("Cursor Agent 1.4.2 (stable)", "1.4.2"),
        ("agent v3.6", "3.6"),
        ("build 7 of 2026.10.30", "2026.10.30"),
    ] {
        let probe =
            FakeProbe::new().with_tool("agent", LOCAL_BIN, VersionOutput::Line(line.into()));
        assert_eq!(detect(&fs, &probe), installed(Some(version)), "{line}");
    }
}

#[test]
fn warns_when_agent_version_gives_no_version() {
    let fs = MemoryFs::new();
    let warning = |why: &str| {
        Detection {
        installed: true,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "cursor/version",
                format!("agent --version gave no version ({why})"),
            )
            .with_fix(
                "if a version manager installed it, its shim may need your home directory; Escadre runs it without one",
            ),
        ],
    }
    };
    for (output, why) in [
        (
            VersionOutput::Line("Cursor Agent".into()),
            "it printed none",
        ),
        (VersionOutput::Exited(0), "it printed none"),
        (VersionOutput::Exited(1), "it exited 1"),
        (VersionOutput::TimedOut, "it didn't answer within 5 seconds"),
    ] {
        let probe = FakeProbe::new().with_tool("agent", LOCAL_BIN, output.clone());
        assert_eq!(detect(&fs, &probe), warning(why), "{output:?}");
    }
}

#[test]
fn says_an_agent_that_prints_grok_belongs_to_grok_build() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.cursor/cli-config.json", "{}");
    let probe = FakeProbe::new().with_tool(
        "agent",
        LOCAL_BIN,
        VersionOutput::Line("grok 1.0.77 (50ca579fa996)".into()),
    );
    assert_eq!(
        detect(&fs, &probe),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "cursor/agent-is-grok",
                    "the agent command on PATH belongs to grok-build, not Cursor",
                )
                .with_fix("put Cursor's agent (installed in ~/.local/bin) first on PATH"),
            ],
        }
    );
    assert!(
        detect(&fs, &probe).diagnostics[0].path.is_empty(),
        "the warning's path is []"
    );
    let probe = FakeProbe::new().with_tool(
        "agent",
        LOCAL_BIN,
        VersionOutput::Line("grok-agent 1.2.3".into()),
    );
    assert_eq!(
        detect(&fs, &probe),
        installed(Some("1.2.3")),
        "only a line starting with `grok ` is Grok Build's"
    );
}

#[test]
fn never_runs_an_agent_found_anywhere_else() {
    let probe = FakeProbe::new().with_tool(
        "agent",
        "/usr/local/bin/agent",
        VersionOutput::Line("grok 1.0.77 (50ca579fa996)".into()),
    );
    let fs = MemoryFs::new();
    assert_eq!(
        detect(&fs, &probe),
        Detection::default(),
        "no ~/.cursor: not installed, and no warning"
    );
    fs.set("/home/me/.cursor/cli-config.json", "{}");
    assert_eq!(detect(&fs, &probe), installed(None));
    assert!(
        probe.calls().iter().all(|call| call == "which agent"),
        "{:?}",
        probe.calls()
    );
    let probe = FakeProbe::new().with_tool(
        "agent",
        "/home/other/.local/bin/agent",
        VersionOutput::Line("2026.11.06-1a2b3c4".into()),
    );
    assert_eq!(detect(&fs, &probe), installed(None));
    assert_eq!(probe.calls(), ["which agent"]);
}

#[test]
fn checks_cursor_config_dir_instead_of_dot_cursor_when_it_is_set() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.cursor/mcp.json", "{}");
    fs.set_dir("/srv/cursor");
    fs.set_dir("/home/me/cursor-config");
    let probe = FakeProbe::new().with_tool(
        "agent",
        "/usr/local/bin/agent",
        VersionOutput::Line("2026.11.06-1a2b3c4".into()),
    );
    let with = |value: &str| detect_with(&fs, &probe, &[("CURSOR_CONFIG_DIR", value)]);
    assert_eq!(with("/srv/cursor"), installed(None));
    assert_eq!(
        with(" ~/cursor-config/ "),
        installed(None),
        "trimmed, ~ expanded"
    );
    assert_eq!(
        with("/srv/none"),
        Detection::default(),
        "~/.cursor doesn't count while CURSOR_CONFIG_DIR is set"
    );
    assert_eq!(
        with("cursor-config"),
        relative_home(),
        "a relative directory can't be checked, and detect says so"
    );
    assert_eq!(with(""), installed(None), "empty is unset");
}

/// `cursor/relative-home` as `detect` gives it: not installed, with the warning.
fn relative_home() -> Detection {
    Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "cursor/relative-home",
                "CURSOR_CONFIG_DIR on this host isn't an absolute path",
            )
            .with_fix("set it to an absolute path"),
        ],
    }
}

#[test]
fn says_why_it_can_t_check_a_relative_cursor_config_dir() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.cursor/cli-config.json", "{}");
    fs.set("/home/me/cursor-config/cli-config.json", "{}");
    let relative = [("CURSOR_CONFIG_DIR", "cursor-config")];
    // No agent at all: why there's no not-on-path check.
    let probe = FakeProbe::new();
    assert_eq!(detect_with(&fs, &probe, &relative), relative_home());
    assert_eq!(
        detect_with(&fs, &probe, &[("CURSOR_CONFIG_DIR", "$HOME/cursor-config")]),
        relative_home(),
        "$HOME isn't expanded"
    );
    // An agent elsewhere on PATH counts only through that check, so it's not installed either.
    let probe = FakeProbe::new().with_tool(
        "agent",
        "/usr/local/bin/agent",
        VersionOutput::Line("2026.11.06-1a2b3c4".into()),
    );
    assert_eq!(detect_with(&fs, &probe, &relative), relative_home());
    assert_eq!(probe.calls(), ["which agent"]);
    // Cursor's own agent skips nothing: the variable doesn't matter.
    let probe = FakeProbe::new().with_tool(
        "agent",
        LOCAL_BIN,
        VersionOutput::Line("2026.11.06-1a2b3c4".into()),
    );
    assert_eq!(
        detect_with(&fs, &probe, &relative),
        installed(Some("2026.11.06"))
    );
    assert_eq!(
        probe.calls(),
        ["which agent".to_string(), format!("version {LOCAL_BIN}")]
    );
}

#[test]
fn warns_when_cursor_s_directory_exists_without_agent() {
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    assert_eq!(detect(&fs, &probe), Detection::default());
    fs.set("/home/me/.cursor/cli-config.json", "{}");
    fs.set_dir("/srv/cursor");
    let warning = |home: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "cursor/not-on-path",
                format!("{home} exists, but agent isn't on PATH"),
            )
            .with_fix("add its directory to PATH"),
        ],
    };
    assert_eq!(detect(&fs, &probe), warning("~/.cursor"));
    assert_eq!(
        detect_with(&fs, &probe, &[("CURSOR_CONFIG_DIR", "/srv/cursor")]),
        warning("/srv/cursor")
    );
    assert_eq!(
        detect_with(&fs, &probe, &[("CURSOR_CONFIG_DIR", "/srv/none")]),
        Detection::default()
    );
    assert_eq!(
        probe.calls(),
        ["which agent", "which agent", "which agent", "which agent"]
    );
}

/// A host `ssh` can't reach.
struct Unreachable;

impl Probe for Unreachable {
    fn which(&self, _name: &str) -> Result<Option<String>> {
        Err(Error::Diagnostic(Box::new(Diagnostic::error(
            "ssh/unreachable",
            "can't reach ci-1.internal",
        ))))
    }

    fn version(&self, _path: &str) -> Result<VersionOutput> {
        unreachable!("which failed")
    }
}

#[test]
fn turns_a_probe_failure_into_a_warning() {
    let fs = MemoryFs::new();
    assert_eq!(
        detect_with(&fs, &Unreachable, &[]),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![Diagnostic::warning(
                "ssh/unreachable",
                "can't reach ci-1.internal"
            )],
        }
    );
}

#[test]
fn has_no_starter_since_none_passes_plan_without_a_warning() {
    assert_eq!(Cursor.starter(), None);
}

#[test]
fn names_a_secret_looking_cursor_config_dir_through_the_variable() {
    // DECISIONS 120 (a): a home path that looks like a secret prints as the folder its
    // variable names, never as itself.
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    fs.set_dir("/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA");
    let found = detect_with(
        &fs,
        &probe,
        &[(
            "CURSOR_CONFIG_DIR",
            "/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA",
        )],
    );
    assert_eq!(
        found,
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "cursor/not-on-path",
                    "the folder CURSOR_CONFIG_DIR names exists, but agent isn't on PATH",
                )
                .with_fix("add its directory to PATH"),
            ],
        }
    );
    assert!(!format!("{found:?}").contains("ghp_canary"));
}

/// A file system whose `exists` fails with an error that quotes the path, as a real one does.
struct Unstatable;

impl FileSystem for Unstatable {
    fn read(&self, _path: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn write(&self, _path: &str, _content: &str) -> Result<()> {
        unreachable!("detect never writes")
    }
    fn remove(&self, _path: &str, _prune_up_to: Option<&str>) -> Result<()> {
        unreachable!("detect never writes")
    }
    fn exists(&self, path: &str) -> Result<bool> {
        Err(Error::Message(format!("permission denied: {path}")))
    }
}

#[test]
fn names_a_secret_looking_cursor_config_dir_it_cant_check_with_an_agent_elsewhere() {
    // DECISIONS 120 (a): with an `agent` elsewhere on PATH, the folder's check fails, and the
    // error, which quotes the path, never prints.
    let probe = FakeProbe::new().with_tool(
        "agent",
        "/usr/local/bin/agent",
        VersionOutput::Line("2026.11.06-1a2b3c4".into()),
    );
    let found = detect_on(
        &Unstatable,
        &probe,
        &[(
            "CURSOR_CONFIG_DIR",
            "/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA",
        )],
    );
    assert_eq!(
        found,
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![Diagnostic::warning(
                "provider/failed",
                "can't check the folder CURSOR_CONFIG_DIR names"
            )],
        }
    );
    assert!(!format!("{found:?}").contains("ghp_canary"));
    assert_eq!(probe.calls(), ["which agent"]);
}
