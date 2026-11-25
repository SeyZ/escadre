//! `detect` and the starter (M8 spec §9.9, §3.5; M7 spec §5, §6.2): the binary `grok`, its
//! version from `grok 1.0.77 (50ca579fa996)`, Grok Build's home `H` as the exists check, and a
//! starter that passes `check` with no diagnostic.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use escadre_grok_build::GrokBuild;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Provider, ProviderContext, ReadOnlyFs,
    Starter, VersionOutput,
};

use common::rights;

const GROK: &str = "/home/me/.local/bin/grok";

fn detect(fs: &MemoryFs, probe: &FakeProbe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "grok-build", "detecting");
    let detection = GrokBuild.detect(&DetectContext {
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
            system_root: "/sys-root".into(),
            state: None,
        },
        probe,
    });
    assert_eq!(fs.ops(), Vec::<String>::new(), "detect never writes");
    detection
}

/// `grok` on `PATH`, answering `--version` with `output`.
fn grok(output: VersionOutput) -> FakeProbe {
    FakeProbe::new().with_tool("grok", GROK, output)
}

fn line(text: &str) -> VersionOutput {
    VersionOutput::Line(text.into())
}

/// `grok-build/version`, with why `grok --version` gave none.
fn no_version(why: &str) -> Detection {
    Detection {
        installed: true,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "grok-build/version",
                format!("grok --version gave no version ({why})"),
            )
            .with_fix(
                "if a version manager installed it, its shim may need your home directory; Escadre runs it without one",
            ),
        ],
    }
}

#[test]
fn finds_grok_and_its_version() {
    let fs = MemoryFs::new();
    let probe = grok(line("grok 1.0.77 (50ca579fa996)"));
    assert_eq!(
        detect(&fs, &probe, &[]),
        Detection {
            installed: true,
            version: Some("1.0.77".into()),
            diagnostics: vec![],
        }
    );
    assert_eq!(probe.calls(), ["which grok", &format!("version {GROK}")]);
}

#[test]
fn reads_three_numbers_after_grok_at_the_start_of_the_line() {
    let fs = MemoryFs::new();
    for (text, version) in [
        ("grok 1.0.77", "1.0.77"),
        ("grok 10.20.300 (abc)", "10.20.300"),
        ("grok 1.0.77-beta.2", "1.0.77"),
        ("grok 1.0.77.4", "1.0.77"),
    ] {
        assert_eq!(
            detect(&fs, &grok(line(text)), &[]).version.as_deref(),
            Some(version),
            "{text}"
        );
    }
    for text in [
        "grok 1.0",
        "grok 1.0.77a",
        "grok 1.0.77_1",
        "grok v1.0.77",
        "grok  1.0.77",
        "Grok 1.0.77",
        "1.0.77",
        "agent 1.0.77",
    ] {
        assert_eq!(
            detect(&fs, &grok(line(text)), &[]),
            no_version("it printed none"),
            "{text}"
        );
    }
}

#[test]
fn warns_when_grok_gives_no_version() {
    let fs = MemoryFs::new();
    for (output, why) in [
        (VersionOutput::Exited(1), "it exited 1"),
        (VersionOutput::Exited(0), "it printed none"),
        (VersionOutput::TimedOut, "it didn't answer within 5 seconds"),
    ] {
        assert_eq!(detect(&fs, &grok(output), &[]), no_version(why));
    }
}

#[test]
fn warns_when_the_grok_home_exists_without_the_binary() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.grok/config.toml", "");
    fs.set_dir("/srv/grok");
    fs.set_dir("/home/me/grok-home");
    let probe = FakeProbe::new();
    let warning = |home: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "grok-build/not-on-path",
                format!("{home} exists, but grok isn't on PATH"),
            )
            .with_fix("add its directory to PATH"),
        ],
    };
    assert_eq!(detect(&fs, &probe, &[]), warning("~/.grok"));
    assert_eq!(
        detect(&fs, &probe, &[("GROK_HOME", "")]),
        warning("~/.grok"),
        "an empty GROK_HOME is unset"
    );
    assert_eq!(
        detect(&fs, &probe, &[("GROK_HOME", "/srv/grok/")]),
        warning("/srv/grok"),
        "a trailing / names the same directory"
    );
    assert_eq!(
        detect(&fs, &probe, &[("GROK_HOME", "~/grok-home")]),
        warning("~/grok-home"),
        "a leading ~/ is the home"
    );
    assert_eq!(
        detect(&fs, &probe, &[("GROK_HOME", "/srv/none")]),
        Detection::default(),
        "GROK_HOME replaces ~/.grok"
    );
    assert_eq!(detect(&MemoryFs::new(), &probe, &[]), Detection::default());
}

#[test]
fn warns_that_a_relative_grok_home_isn_t_checked_when_grok_isn_t_on_path() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.grok/config.toml", "");
    fs.set_dir("/srv/grok");
    let relative = Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "grok-build/relative-home",
                "GROK_HOME on this host isn't an absolute path",
            )
            .with_fix("set it to an absolute path"),
        ],
    };
    for value in ["grok", " /srv/grok", " ", "~grok/x"] {
        assert_eq!(
            detect(&fs, &FakeProbe::new(), &[("GROK_HOME", value)]),
            relative,
            "Grok Build reads GROK_HOME as written: {value:?}"
        );
    }
    fs.set_dir("/srv/grok ");
    assert_eq!(
        detect(&fs, &FakeProbe::new(), &[("GROK_HOME", "/srv/grok ")]),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "grok-build/not-on-path",
                    "/srv/grok  exists, but grok isn't on PATH",
                )
                .with_fix("add its directory to PATH"),
            ],
        },
        "never trimmed: a trailing blank names another directory"
    );
    assert_eq!(
        detect(
            &fs,
            &grok(line("grok 1.0.77 (50ca579fa996)")),
            &[("GROK_HOME", "grok")]
        ),
        Detection {
            installed: true,
            version: Some("1.0.77".into()),
            diagnostics: vec![],
        },
        "grok on PATH checks no home"
    );
}

#[test]
fn names_a_grok_home_that_looks_like_a_secret_through_its_variable() {
    let fs = MemoryFs::new();
    let home = "/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA";
    fs.set_dir(home);
    assert_eq!(
        detect(&fs, &FakeProbe::new(), &[("GROK_HOME", home)]),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "grok-build/not-on-path",
                    "the folder GROK_HOME names exists, but grok isn't on PATH",
                )
                .with_fix("add its directory to PATH"),
            ],
        },
        "DECISIONS 118, 120 (a)"
    );
}

#[test]
fn starts_with_reads_and_web_searches_allowed() {
    let starter = GrokBuild.starter().unwrap();
    assert_eq!(
        starter,
        Starter {
            workspace: true,
            allow: vec!["files.read".into(), "web.search".into()],
            ..Starter::default()
        }
    );
    let spec = AgentSpec {
        name: "grok-build-assistant".into(),
        provider: "grok-build".into(),
        workspace: Some("/p/agents/grok-build-assistant".into()),
        role: "You are a careful assistant.\n".into(),
        rights: rights(&["files.read", "web.search"], &[], &[]),
        ..AgentSpec::default()
    };
    assert_eq!(
        GrokBuild.check(&spec),
        vec![],
        "no grok-build/unlisted for web.search, nothing experimental"
    );
}
