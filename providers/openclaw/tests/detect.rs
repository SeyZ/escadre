//! `detect` and the starter (M7 spec §5, §6.2).

use std::collections::{BTreeMap, BTreeSet};

use escadre_openclaw::OpenClaw;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Provider, ProviderContext, ReadOnlyFs,
    Starter, VersionOutput,
};

fn detect(fs: &MemoryFs, probe: &FakeProbe, env: &[(&str, &str)]) -> Detection {
    detect_at("/home/me", fs, probe, env)
}

fn detect_at(home: &str, fs: &MemoryFs, probe: &FakeProbe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "openclaw", "detecting");
    OpenClaw.detect(&DetectContext {
        host: ProviderContext {
            fs: &read_only,
            home: home.into(),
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

#[test]
fn finds_openclaw_and_the_first_dotted_number_of_its_line() {
    let fs = MemoryFs::new();
    let probe = FakeProbe::new().with_tool(
        "openclaw",
        "/usr/bin/openclaw",
        VersionOutput::Line("OpenClaw 2026.11.2 (abc1234)".into()),
    );
    assert_eq!(
        detect(&fs, &probe, &[]),
        Detection {
            installed: true,
            version: Some("2026.11.2".into()),
            diagnostics: vec![],
        }
    );
    use escadre_provider::kit::detect::dotted_version;
    assert_eq!(dotted_version("v1 build 7.2.x").as_deref(), Some("7.2"));
    assert_eq!(dotted_version("version 12").as_deref(), None);
    assert_eq!(dotted_version("1.").as_deref(), None);
}

#[test]
fn gives_no_version_when_openclaw_needs_another_node() {
    let fs = MemoryFs::new();
    let probe =
        FakeProbe::new().with_tool("openclaw", "/usr/bin/openclaw", VersionOutput::Exited(1));
    assert_eq!(
        detect(&fs, &probe, &[]),
        Detection {
            installed: true,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "openclaw/version",
                    "openclaw --version gave no version (it exited 1)"
                )
                .with_fix(
                    "if a version manager installed it, its shim may need your home directory; Escadre runs it without one"
                )
            ],
        }
    );
}

#[test]
fn warns_when_its_config_exists_without_the_binary() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.openclaw/openclaw.json", "{}");
    fs.set("/srv/oc.json", "{}");
    let probe = FakeProbe::new();
    let warning = |file: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "openclaw/not-on-path",
                format!("{file} exists, but openclaw isn't on PATH"),
            )
            .with_fix("add its directory to PATH"),
        ],
    };
    assert_eq!(
        detect(&fs, &probe, &[]),
        warning("~/.openclaw/openclaw.json")
    );
    assert_eq!(
        detect(&fs, &probe, &[("OPENCLAW_CONFIG_PATH", "/srv/oc.json")]),
        warning("/srv/oc.json")
    );
    assert_eq!(
        detect(&fs, &probe, &[("OPENCLAW_PROFILE", "dev")]),
        Detection::default()
    );
}

#[test]
fn says_when_a_relative_config_path_stops_the_config_check() {
    let fs = MemoryFs::new();
    fs.set("oc/openclaw.json", "{}");
    fs.set("oc.json", "{}");
    fs.set("me/.openclaw/openclaw.json", "{}");
    let warning = |variable: &str| Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "openclaw/relative-home",
                format!("{variable} on this host isn't an absolute path"),
            )
            .with_fix("set it to an absolute path"),
        ],
    };
    for (home, env, variable) in [
        (
            "/home/me",
            ("OPENCLAW_STATE_DIR", "oc"),
            "OPENCLAW_STATE_DIR",
        ),
        (
            "/home/me",
            ("OPENCLAW_CONFIG_PATH", "oc.json"),
            "OPENCLAW_CONFIG_PATH",
        ),
        ("me", ("OPENCLAW_PROFILE", ""), "HOME"),
    ] {
        let probe = FakeProbe::new();
        assert_eq!(
            detect_at(home, &fs, &probe, &[env]),
            warning(variable),
            "{env:?} is never resolved against the current directory"
        );
        assert_eq!(probe.calls(), ["which openclaw"]);
    }
    let found = FakeProbe::new().with_tool(
        "openclaw",
        "/usr/bin/openclaw",
        VersionOutput::Line("OpenClaw 2026.11.2 (abc1234)".into()),
    );
    assert_eq!(
        detect(&fs, &found, &[("OPENCLAW_STATE_DIR", "oc")]),
        Detection {
            installed: true,
            version: Some("2026.11.2".into()),
            diagnostics: vec![],
        },
        "a found binary skips no check"
    );
}

#[test]
fn starts_without_rights() {
    let starter = OpenClaw.starter().unwrap();
    assert_eq!(
        starter,
        Starter {
            workspace: true,
            ..Starter::default()
        }
    );
    let spec = AgentSpec {
        name: "openclaw-assistant".into(),
        provider: "openclaw".into(),
        workspace: Some("/p/agents/openclaw-assistant".into()),
        role: "You are a careful assistant.\n".into(),
        ..AgentSpec::default()
    };
    assert_eq!(OpenClaw.check(&spec), vec![]);
}
