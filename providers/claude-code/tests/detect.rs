//! `detect` and the starter (M7 spec §5, §6.2).

use std::collections::{BTreeMap, BTreeSet};

use escadre_claude_code::ClaudeCode;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, BuiltinRight, DetectContext, Detection, Diagnostic, Provider, ProviderContext,
    ReadOnlyFs, Right, Rights, Starter, VersionOutput,
};

/// A starter's rights, all built-in.
fn rights(starter: &Starter) -> Rights {
    let parse = |list: &[String]| {
        list.iter()
            .map(|r| Right::Builtin(BuiltinRight::from_name(r).unwrap()))
            .collect()
    };
    Rights {
        allow: parse(&starter.allow),
        ask: parse(&starter.ask),
        deny: parse(&starter.deny),
    }
}

fn detect(fs: &MemoryFs, probe: &FakeProbe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "claude-code", "detecting");
    ClaudeCode.detect(&DetectContext {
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

fn claude(output: VersionOutput) -> FakeProbe {
    FakeProbe::new().with_tool("claude", "/opt/bin/claude", output)
}

const SHIM: &str = "if a version manager installed it, its shim may need your home directory; Escadre runs it without one";

#[test]
fn finds_claude_and_its_version() {
    let fs = MemoryFs::new();
    let probe = claude(VersionOutput::Line("2.1.322 (Claude Code)".into()));
    assert_eq!(
        detect(&fs, &probe, &[]),
        Detection {
            installed: true,
            version: Some("2.1.322".into()),
            diagnostics: vec![],
        }
    );
    assert_eq!(probe.calls(), ["which claude", "version /opt/bin/claude"]);
    assert!(fs.ops().is_empty());
}

#[test]
fn says_why_claude_gave_no_version() {
    let fs = MemoryFs::new();
    for (output, why) in [
        (VersionOutput::Exited(1), "it exited 1"),
        (VersionOutput::Exited(0), "it printed none"),
        (VersionOutput::Line("Claude Code".into()), "it printed none"),
        (VersionOutput::TimedOut, "it didn't answer within 5 seconds"),
    ] {
        assert_eq!(
            detect(&fs, &claude(output), &[]),
            Detection {
                installed: true,
                version: None,
                diagnostics: vec![
                    Diagnostic::warning(
                        "claude-code/version",
                        format!("claude --version gave no version ({why})")
                    )
                    .with_fix(SHIM)
                ],
            }
        );
    }
}

#[test]
fn reads_versions_the_way_the_research_shows_them() {
    use escadre_claude_code::claude_version as version;
    assert_eq!(version("2.1.322 (Claude Code)").as_deref(), Some("2.1.322"));
    assert_eq!(version("2.1.322").as_deref(), Some("2.1.322"));
    assert_eq!(version("2.1.322-beta").as_deref(), Some("2.1.322"));
    assert_eq!(version("2.1.322a"), None);
    assert_eq!(version("2.1"), None);
    assert_eq!(version("v2.1.322"), None);
}

#[test]
fn warns_when_its_home_exists_without_the_binary() {
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    assert_eq!(detect(&fs, &probe, &[]), Detection::default());
    fs.set_dir("/home/me/.claude");
    let warning = |home: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "claude-code/not-on-path",
                format!("{home} exists, but claude isn't on PATH"),
            )
            .with_fix("add its directory to PATH"),
        ],
    };
    assert_eq!(detect(&fs, &probe, &[]), warning("~/.claude"));
    fs.set_dir("/srv/claude");
    assert_eq!(
        detect(&fs, &probe, &[("CLAUDE_CONFIG_DIR", "/srv/claude/")]),
        warning("/srv/claude")
    );
    assert_eq!(probe.calls(), ["which claude"; 3]);
}

#[test]
fn says_when_a_relative_config_dir_stops_the_home_check() {
    let fs = MemoryFs::new();
    for relative in ["claude", "./claude", "~/claude"] {
        fs.set_dir(relative);
        let probe = FakeProbe::new();
        assert_eq!(
            detect(&fs, &probe, &[("CLAUDE_CONFIG_DIR", relative)]),
            Detection {
                installed: false,
                version: None,
                diagnostics: vec![
                    Diagnostic::warning(
                        "claude-code/relative-home",
                        "CLAUDE_CONFIG_DIR on this host isn't an absolute path"
                    )
                    .with_fix("set it to an absolute path")
                ],
            },
            "{relative} is never resolved against the current directory"
        );
        assert_eq!(probe.calls(), ["which claude"]);
    }
    let found = claude(VersionOutput::Line("2.1.322 (Claude Code)".into()));
    assert_eq!(
        detect(&fs, &found, &[("CLAUDE_CONFIG_DIR", "claude")]),
        Detection {
            installed: true,
            version: Some("2.1.322".into()),
            diagnostics: vec![],
        },
        "a found binary skips no check"
    );
    fs.set_dir("/");
    assert_eq!(
        detect(&fs, &FakeProbe::new(), &[("CLAUDE_CONFIG_DIR", "/")]),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "claude-code/not-on-path",
                    "/ exists, but claude isn't on PATH"
                )
                .with_fix("add its directory to PATH")
            ],
        },
        "/ is absolute"
    );
}

#[test]
fn starts_with_reads_allowed_and_everything_else_asked() {
    let starter = ClaudeCode.starter().unwrap();
    assert_eq!(
        starter,
        Starter {
            workspace: true,
            model: None,
            allow: vec!["files.read".into()],
            ask: vec!["files.write".into(), "shell".into(), "web.fetch".into()],
            deny: vec![],
        }
    );
    let spec = AgentSpec {
        name: "assistant".into(),
        provider: "claude-code".into(),
        workspace: Some("/p/agents/assistant".into()),
        role: "You are a careful assistant.\n".into(),
        rights: rights(&starter),
        ..AgentSpec::default()
    };
    assert_eq!(ClaudeCode.check(&spec), vec![], "the starter passes check");
}
