//! `detect` and the starter (M8 spec §8.9, §3.5, M7 §5, §6.2): the binary `kimi`, the first
//! dotted number of its `--version` line, Kimi's home `K` as the exists check, and no starter.

use std::collections::{BTreeMap, BTreeSet};

use escadre_kimi::Kimi;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    DetectContext, Detection, Diagnostic, Provider, ProviderContext, ReadOnlyFs, VersionOutput,
};

fn detect(fs: &MemoryFs, probe: &FakeProbe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "kimi", "detecting");
    let found = Kimi.detect(&DetectContext {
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
    });
    assert!(fs.ops().is_empty(), "detect never writes");
    found
}

fn kimi(output: VersionOutput) -> FakeProbe {
    FakeProbe::new().with_tool("kimi", "/usr/local/bin/kimi", output)
}

fn line(text: &str) -> VersionOutput {
    VersionOutput::Line(text.into())
}

fn installed(version: Option<&str>, diagnostics: Vec<Diagnostic>) -> Detection {
    Detection {
        installed: true,
        version: version.map(String::from),
        diagnostics,
    }
}

fn no_version(why: &str) -> Diagnostic {
    Diagnostic::warning(
        "kimi/version",
        format!("kimi --version gave no version ({why})"),
    )
    .with_fix(
        "if a version manager installed it, its shim may need your home directory; Escadre runs it without one",
    )
}

#[test]
fn finds_kimi_and_the_first_dotted_number_of_its_version_line() {
    let fs = MemoryFs::new();
    for (output, version) in [
        ("2.5.2", "2.5.2"),
        ("kimi, version 2.5.2", "2.5.2"),
        (
            "@moonshot-ai/kimi-code/2.5.2 darwin-arm64 node-v22.11.0",
            "2.5.2",
        ),
        ("Kimi Code v2.5.2-beta.1 (1c142a0)", "2.5.2"),
        ("kimi 2 (build 2026.11.06)", "2026.11.06"),
        ("2.5", "2.5"),
    ] {
        let probe = kimi(line(output));
        assert_eq!(
            detect(&fs, &probe, &[]),
            installed(Some(version), vec![]),
            "{output}"
        );
        assert_eq!(
            probe.calls(),
            ["which kimi", "version /usr/local/bin/kimi"],
            "it only ever runs kimi --version"
        );
    }
}

#[test]
fn says_kimi_gave_no_version_when_its_line_holds_no_dotted_number() {
    let fs = MemoryFs::new();
    for (output, why) in [
        (line("kimi"), "it printed none"),
        (line("kimi version 2"), "it printed none"),
        (line("2."), "it printed none"),
        (VersionOutput::Exited(0), "it printed none"),
        (VersionOutput::Exited(1), "it exited 1"),
        (VersionOutput::TimedOut, "it didn't answer within 5 seconds"),
    ] {
        assert_eq!(
            detect(&fs, &kimi(output.clone()), &[]),
            installed(None, vec![no_version(why)]),
            "{output:?}"
        );
    }
}

#[test]
fn warns_when_kimi_s_home_exists_without_the_binary() {
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    let warning = |home: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "kimi/not-on-path",
                format!("{home} exists, but kimi isn't on PATH"),
            )
            .with_fix("add its directory to PATH"),
        ],
    };
    assert_eq!(detect(&fs, &probe, &[]), Detection::default());
    assert_eq!(probe.calls(), ["which kimi"]);
    fs.set("/home/me/.kimi-code/config.toml", "");
    assert_eq!(detect(&fs, &probe, &[]), warning("~/.kimi-code"));
    fs.set_dir("/srv/kimi");
    fs.set_dir("/home/me/kimi");
    assert_eq!(
        detect(&fs, &probe, &[("KIMI_CODE_HOME", "/srv/kimi/")]),
        warning("/srv/kimi")
    );
    assert_eq!(
        detect(&fs, &probe, &[("KIMI_CODE_HOME", " ~/kimi ")]),
        warning("~/kimi")
    );
    assert_eq!(
        detect(&fs, &probe, &[("KIMI_CODE_HOME", "/srv/none")]),
        Detection::default(),
        "KIMI_CODE_HOME moves the home, so ~/.kimi-code doesn't count"
    );
}

/// M7 Task 5's ruling (R12): a `KIMI_CODE_HOME` that isn't absolute checks no home, and says so
/// when `which` finds nothing. Kimi reads a set but blank one as the folder it runs in
/// (DECISIONS 114 (c)), so a blank one counts as relative too.
#[test]
fn warns_that_a_relative_kimi_code_home_isn_t_checked_when_kimi_isn_t_on_path() {
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/.kimi-code");
    fs.set_dir("/kimi");
    let relative = Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "kimi/relative-home",
                "KIMI_CODE_HOME on this host isn't an absolute path",
            )
            .with_fix("set it to an absolute path"),
        ],
    };
    let missing = FakeProbe::new();
    for value in ["kimi", "./kimi", "$HOME/kimi", "", "  "] {
        assert_eq!(
            detect(&fs, &missing, &[("KIMI_CODE_HOME", value)]),
            relative,
            "{value:?}: ~/.kimi-code isn't Kimi's then, and the relative one isn't looked at"
        );
    }
    let found = kimi(line("2.5.2"));
    assert_eq!(
        detect(&fs, &found, &[("KIMI_CODE_HOME", "kimi")]),
        installed(Some("2.5.2"), vec![]),
        "a binary found skips nothing"
    );
    assert_eq!(found.calls(), ["which kimi", "version /usr/local/bin/kimi"]);
}

#[test]
fn has_no_starter() {
    assert_eq!(
        Kimi.starter(),
        None,
        "kimi can't avoid kimi/experimental, so init warns init/no-starter instead"
    );
}

#[test]
fn names_a_secret_looking_kimi_code_home_through_the_variable() {
    // DECISIONS 120 (a): a home path that looks like a secret prints as the folder its
    // variable names, never as itself.
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    fs.set_dir("/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA");
    let found = detect(
        &fs,
        &probe,
        &[("KIMI_CODE_HOME", "/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA")],
    );
    assert_eq!(
        found,
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "kimi/not-on-path",
                    "the folder KIMI_CODE_HOME names exists, but kimi isn't on PATH",
                )
                .with_fix("add its directory to PATH"),
            ],
        }
    );
    assert!(!format!("{found:?}").contains("ghp_canary"));
}
