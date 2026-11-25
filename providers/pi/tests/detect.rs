//! `detect` and the starter (M8 spec §7.9, §3.5; M7 spec §5, §6.2): the binary `pi`, the first
//! dotted number of its `--version` line, a run that prints nothing, and Pi's agent directory.

mod common;

use common::*;
use escadre_pi::Pi;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Provider, ProviderContext, ReadOnlyFs,
    Starter, VersionOutput,
};

const PI: &str = "/usr/local/bin/pi";
const SHIM: &str = "if a version manager installed it, its shim may need your home directory; Escadre runs it without one";

fn detect(fs: &MemoryFs, probe: &FakeProbe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "pi", "detecting");
    let host = ProviderContext {
        env: env
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        ..ctx(&read_only)
    };
    let detection = Pi.detect(&DetectContext { host, probe });
    assert!(fs.ops().is_empty(), "detect never writes");
    detection
}

fn installed(output: VersionOutput) -> (Detection, Vec<String>) {
    let probe = FakeProbe::new().with_tool("pi", PI, output);
    (detect(&MemoryFs::new(), &probe, &[]), probe.calls())
}

fn no_version(message: &str) -> Detection {
    Detection {
        installed: true,
        version: None,
        diagnostics: vec![Diagnostic::warning("pi/version", message).with_fix(SHIM)],
    }
}

#[test]
fn finds_pi_and_the_first_dotted_number_of_its_version_line() {
    for line in [
        "1.5.1",
        "@earendil-works/pi-coding-agent 1.5.1",
        "pi v1.5.1-beta.2 (node 24)",
    ] {
        let (detection, calls) = installed(VersionOutput::Line(line.into()));
        assert_eq!(
            detection,
            Detection {
                installed: true,
                version: Some("1.5.1".into()),
                diagnostics: vec![],
            },
            "{line}"
        );
        assert_eq!(calls, ["which pi", "version /usr/local/bin/pi"]);
    }
}

#[test]
fn warns_that_pi_printed_nothing_when_its_version_run_prints_nothing() {
    let (detection, calls) = installed(VersionOutput::Exited(0));
    assert_eq!(detection, no_version("pi --version printed nothing"));
    assert_eq!(calls, ["which pi", "version /usr/local/bin/pi"]);
    let (detection, _) = installed(VersionOutput::Line(" \t ".into()));
    assert_eq!(detection, no_version("pi --version printed nothing"));
}

#[test]
fn gives_no_version_for_a_line_without_one_or_a_run_that_fails() {
    for (output, message) in [
        (
            VersionOutput::Line("pi".into()),
            "pi --version gave no version (it printed none)",
        ),
        (
            VersionOutput::Exited(1),
            "pi --version gave no version (it exited 1)",
        ),
        (
            VersionOutput::TimedOut,
            "pi --version gave no version (it didn't answer within 5 seconds)",
        ),
    ] {
        assert_eq!(installed(output).0, no_version(message), "{message}");
    }
}

#[test]
fn warns_when_pi_s_agent_directory_exists_without_the_binary() {
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/.pi/agent");
    fs.set_dir("/srv/pi");
    fs.set("/home/me/pi-agent/settings.json", "{}");
    let probe = FakeProbe::new();
    let warning = |dir: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "pi/not-on-path",
                format!("{dir} exists, but pi isn't on PATH"),
            )
            .with_fix("add its directory to PATH"),
        ],
    };
    assert_eq!(detect(&fs, &probe, &[]), warning("~/.pi/agent"));
    assert_eq!(
        detect(&fs, &probe, &[("PI_CODING_AGENT_DIR", " /srv/pi/ ")]),
        warning("/srv/pi")
    );
    assert_eq!(
        detect(&fs, &probe, &[("PI_CODING_AGENT_DIR", "~/pi-agent")]),
        warning("~/pi-agent")
    );
    assert_eq!(
        detect(&fs, &probe, &[("PI_CODING_AGENT_DIR", "/srv/none")]),
        Detection::default()
    );
    assert_eq!(detect(&MemoryFs::new(), &probe, &[]), Detection::default());
    assert!(
        probe.calls().iter().all(|call| call == "which pi"),
        "nothing runs without the binary"
    );
}

#[test]
fn warns_that_a_relative_agent_directory_isn_t_checked_when_pi_isn_t_on_path() {
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/.pi/agent");
    fs.set_dir("/home/me/pi-agent");
    let relative = Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "pi/relative-home",
                "PI_CODING_AGENT_DIR on this host isn't an absolute path",
            )
            .with_fix("set it to an absolute path"),
        ],
    };
    let missing = FakeProbe::new();
    for value in ["pi-agent", " ./pi-agent/ "] {
        assert_eq!(
            detect(&fs, &missing, &[("PI_CODING_AGENT_DIR", value)]),
            relative,
            "{value}: ~/.pi/agent isn't Pi's then, and the relative one isn't looked at"
        );
    }
    assert_eq!(missing.calls(), ["which pi", "which pi"]);
    let found = FakeProbe::new().with_tool("pi", PI, VersionOutput::Line("1.5.1".into()));
    assert_eq!(
        detect(&fs, &found, &[("PI_CODING_AGENT_DIR", "pi-agent")]),
        Detection {
            installed: true,
            version: Some("1.5.1".into()),
            diagnostics: vec![],
        },
        "a binary found skips nothing"
    );
    assert_eq!(found.calls(), ["which pi", "version /usr/local/bin/pi"]);
}

#[test]
fn starts_with_reads_edits_and_shell_allowed_and_passes_check_with_no_diagnostic() {
    let starter = Pi.starter().unwrap();
    assert_eq!(
        starter,
        Starter {
            workspace: true,
            allow: vec!["files.read".into(), "files.write".into(), "shell".into()],
            ..Starter::default()
        }
    );
    let spec = AgentSpec {
        name: "pi-assistant".into(),
        provider: "pi".into(),
        workspace: Some("/p/agents/pi-assistant".into()),
        role: "You are a careful assistant.\n".into(),
        rights: rights(&["files.read", "files.write", "shell"], &[], &[]),
        ..AgentSpec::default()
    };
    assert_eq!(Pi.check(&spec), vec![]);
}

#[test]
fn names_a_secret_looking_agent_directory_through_the_variable() {
    // DECISIONS 120 (a): a home path that looks like a secret prints as the folder its
    // variable names, never as itself.
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    fs.set_dir("/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA");
    let found = detect(
        &fs,
        &probe,
        &[(
            "PI_CODING_AGENT_DIR",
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
                    "pi/not-on-path",
                    "the folder PI_CODING_AGENT_DIR names exists, but pi isn't on PATH",
                )
                .with_fix("add its directory to PATH"),
            ],
        }
    );
    assert!(!format!("{found:?}").contains("ghp_canary"));
}
