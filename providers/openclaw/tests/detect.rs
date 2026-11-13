//! `detect` and the starter (M7 spec §5, §6.2).

use std::collections::{BTreeMap, BTreeSet};

use escadre_openclaw::OpenClaw;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Provider, ProviderContext, ReadOnlyFs,
    Starter, VersionOutput,
};

fn detect(fs: &MemoryFs, probe: &FakeProbe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "openclaw", "detecting");
    OpenClaw.detect(&DetectContext {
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
    let detection = detect(&fs, &probe, &[]);
    assert_eq!((detection.installed, detection.version), (true, None));
    assert_eq!(
        detection.diagnostics[0].message,
        "openclaw --version gave no version (it exited 1)"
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
fn never_looks_for_a_relative_config_in_the_current_directory() {
    let fs = MemoryFs::new();
    fs.set("oc/openclaw.json", "{}");
    fs.set("oc.json", "{}");
    for env in [
        ("OPENCLAW_STATE_DIR", "oc"),
        ("OPENCLAW_CONFIG_PATH", "oc.json"),
    ] {
        assert_eq!(
            detect(&fs, &FakeProbe::new(), &[env]),
            Detection::default(),
            "{env:?} is never resolved against the current directory"
        );
    }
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
