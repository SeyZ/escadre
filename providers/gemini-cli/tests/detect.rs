//! `detect` and the starter for `gemini-cli` (M8 spec §4.9, §3.5; M7 spec §5, §6.2): the binary
//! `gemini`, its version from a line that is exactly `0.67.0`, `~/.gemini` without the binary,
//! and no starter.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::*;
use escadre_gemini_cli::GeminiCli;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Provider, ProviderContext, ReadOnlyFs,
    Sources, VersionOutput,
};

const GEMINI: &str = "/usr/local/bin/gemini";

fn detect(fs: &MemoryFs, probe: &FakeProbe) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "gemini-cli", "detecting");
    let found = GeminiCli.detect(&DetectContext {
        host: ProviderContext {
            fs: &read_only,
            home: HOME.into(),
            env: BTreeMap::new(),
            env_present: BTreeSet::new(),
            http: None,
            account: None,
            system_root: "/".into(),
            state: None,
        },
        probe,
    });
    assert_eq!(fs.ops(), Vec::<String>::new(), "detect never writes");
    found
}

fn gemini(output: VersionOutput) -> FakeProbe {
    FakeProbe::new().with_tool("gemini", GEMINI, output)
}

/// Installed, with `gemini-cli/version` saying why there is no version.
fn no_version(why: &str) -> Detection {
    Detection {
        installed: true,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "gemini-cli/version",
                format!("gemini --version gave no version ({why})"),
            )
            .with_fix(
                "if a version manager installed it, its shim may need your home directory; Escadre runs it without one",
            ),
        ],
    }
}

#[test]
fn finds_gemini_and_its_version() {
    let probe = gemini(VersionOutput::Line("0.67.0".into()));
    assert_eq!(
        detect(&MemoryFs::new(), &probe),
        Detection {
            installed: true,
            version: Some("0.67.0".into()),
            diagnostics: vec![],
        }
    );
    assert_eq!(
        probe.calls(),
        ["which gemini", "version /usr/local/bin/gemini"],
        "detect only asks for gemini --version"
    );
    let probe = gemini(VersionOutput::Line("10.200.3000".into()));
    assert_eq!(
        detect(&MemoryFs::new(), &probe).version.as_deref(),
        Some("10.200.3000")
    );
}

#[test]
fn takes_a_version_only_from_a_line_that_is_exactly_three_numbers() {
    for line in [
        "0.67.0-nightly.20261110",
        "v0.67.0",
        "gemini 0.67.0",
        "0.67.0 (a1b2c3d)",
        "0.67",
        "0.67.0.1",
        "0..0",
        "0.67.x",
    ] {
        let probe = gemini(VersionOutput::Line(line.into()));
        assert_eq!(
            detect(&MemoryFs::new(), &probe),
            no_version("it printed none"),
            "{line}"
        );
    }
}

#[test]
fn warns_when_gemini_exits_prints_nothing_or_hangs() {
    for (output, why) in [
        (VersionOutput::Exited(1), "it exited 1"),
        (VersionOutput::Exited(0), "it printed none"),
        (VersionOutput::TimedOut, "it didn't answer within 5 seconds"),
    ] {
        let probe = gemini(output);
        assert_eq!(detect(&MemoryFs::new(), &probe), no_version(why), "{why}");
    }
}

#[test]
fn warns_when_the_gemini_directory_exists_without_the_binary() {
    let fs = MemoryFs::new();
    assert_eq!(detect(&fs, &FakeProbe::new()), Detection::default());
    fs.set_dir("/home/me/.gemini");
    assert_eq!(
        detect(&fs, &FakeProbe::new()),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "gemini-cli/not-on-path",
                    "~/.gemini exists, but gemini isn't on PATH",
                )
                .with_fix("add its directory to PATH"),
            ],
        }
    );
}

#[test]
fn has_no_starter_since_every_agent_gets_an_unlisted_unverified_warning() {
    assert_eq!(GeminiCli.starter(), None);
    // The smallest agent init could write still leaves shell and the web rights to Gemini CLI's
    // default mode, which may not ask before them.
    let smallest = AgentSpec {
        name: "reviewer".into(),
        provider: "gemini-cli".into(),
        workspace: Some(W.into()),
        role: "You are a careful assistant.\n".into(),
        sources: Sources::default(),
        ..AgentSpec::default()
    };
    assert_eq!(
        GeminiCli.check(&smallest),
        [unverified("shell, web.fetch, web.search")]
    );
}
