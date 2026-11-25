//! `detect` and the starter (M7 spec §5, §6.2).

use std::collections::{BTreeMap, BTreeSet};

use escadre_codex::Codex;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, BuiltinRight, DetectContext, Detection, Diagnostic, Provider, ProviderContext,
    ReadOnlyFs, Right, Rights, Starter, VersionOutput,
};

fn detect(fs: &MemoryFs, probe: &FakeProbe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "codex", "detecting");
    Codex.detect(&DetectContext {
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

fn codex(output: VersionOutput) -> FakeProbe {
    FakeProbe::new().with_tool("codex", "/usr/local/bin/codex", output)
}

#[test]
fn finds_codex_and_its_version() {
    let fs = MemoryFs::new();
    let probe = codex(VersionOutput::Line("codex-cli 0.167.0".into()));
    assert_eq!(
        detect(&fs, &probe, &[]),
        Detection {
            installed: true,
            version: Some("0.167.0".into()),
            diagnostics: vec![],
        }
    );
    use escadre_codex::codex_version as version;
    assert_eq!(
        version("codex-cli 0.167.0-alpha.2").as_deref(),
        Some("0.167.0-alpha.2")
    );
    assert_eq!(version("codex-cli 0.167.0 (beta)"), None);
    assert_eq!(version("codex 0.167.0"), None);
}

#[test]
fn never_gives_a_version_with_control_characters() {
    let fs = MemoryFs::new();
    let probe = codex(VersionOutput::Line(
        "codex-cli 0.167\u{1b}[2J\u{7}.0\u{9b}".into(),
    ));
    let detection = detect(&fs, &probe, &[]);
    assert_eq!(
        (detection.installed, detection.version.as_deref()),
        (true, Some("0.167[2J.0")),
        "the line is cleaned before its version is taken"
    );
}

#[test]
fn warns_when_codex_home_exists_without_the_binary() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.codex/config.toml", "");
    fs.set_dir("/srv/codex");
    let probe = FakeProbe::new();
    let warning = |home: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "codex/not-on-path",
                format!("{home} exists, but codex isn't on PATH"),
            )
            .with_fix("add its directory to PATH"),
        ],
    };
    assert_eq!(detect(&fs, &probe, &[]), warning("~/.codex"));
    assert_eq!(
        detect(&fs, &probe, &[("CODEX_HOME", "/srv/codex")]),
        warning("/srv/codex")
    );
    assert_eq!(
        detect(&fs, &probe, &[("CODEX_HOME", "/srv/none")]),
        Detection::default()
    );
}

#[test]
fn says_when_a_relative_codex_home_stops_the_home_check() {
    let fs = MemoryFs::new();
    let relatives = ["codex", "./codex", "~/.codex"];
    for dir in relatives {
        fs.set_dir(dir);
    }
    for relative in relatives {
        let probe = FakeProbe::new();
        assert_eq!(
            detect(&fs, &probe, &[("CODEX_HOME", relative)]),
            Detection {
                installed: false,
                version: None,
                diagnostics: vec![
                    Diagnostic::warning(
                        "codex/relative-home",
                        format!("CODEX_HOME should be an absolute path (found {relative})")
                    )
                    .with_fix("set CODEX_HOME to an absolute path, or unset it")
                ],
            },
            "{relative} is never resolved against the current directory"
        );
        assert_eq!(probe.calls(), ["which codex"]);
    }
    let found = codex(VersionOutput::Line("codex-cli 0.167.0".into()));
    assert_eq!(
        detect(&fs, &found, &[("CODEX_HOME", "codex")]),
        Detection {
            installed: true,
            version: Some("0.167.0".into()),
            diagnostics: vec![],
        },
        "a found binary skips no check"
    );
    fs.set_dir("/");
    assert_eq!(
        detect(&fs, &FakeProbe::new(), &[("CODEX_HOME", "/")]),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning("codex/not-on-path", "/ exists, but codex isn't on PATH")
                    .with_fix("add its directory to PATH")
            ],
        },
        "/ is absolute"
    );
}

#[test]
fn starts_with_reads_and_shell_allowed_and_writes_asked() {
    let starter = Codex.starter().unwrap();
    assert_eq!(
        starter,
        Starter {
            workspace: true,
            allow: vec!["files.read".into(), "shell".into()],
            ask: vec!["files.write".into()],
            ..Starter::default()
        }
    );
    let builtin = |r: BuiltinRight| Right::Builtin(r);
    let spec = AgentSpec {
        name: "codex-assistant".into(),
        provider: "codex".into(),
        workspace: Some("/p/agents/codex-assistant".into()),
        role: "You are a careful assistant.\n".into(),
        rights: Rights {
            allow: vec![
                builtin(BuiltinRight::FilesRead),
                builtin(BuiltinRight::Shell),
            ],
            ask: vec![builtin(BuiltinRight::FilesWrite)],
            deny: vec![],
        },
        ..AgentSpec::default()
    };
    assert_eq!(
        Codex.check(&spec),
        vec![],
        "no M3 error and no codex/shell-unlisted warning"
    );
}
