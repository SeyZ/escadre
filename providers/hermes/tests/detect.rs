//! `detect` and the starter (M7 spec §5, §6.2).

use std::collections::{BTreeMap, BTreeSet};

use escadre_hermes::Hermes;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Provider, ProviderContext, ReadOnlyFs,
    Starter, VersionOutput,
};

fn detect(fs: &MemoryFs, probe: &FakeProbe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "hermes", "detecting");
    Hermes.detect(&DetectContext {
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

fn hermes() -> FakeProbe {
    FakeProbe::new().with_tool(
        "hermes",
        "/home/me/.local/bin/hermes",
        VersionOutput::Line("Hermes Agent v0.23.1".into()),
    )
}

#[test]
fn counts_hermes_as_installed_once_it_has_run() {
    let fs = MemoryFs::new();
    fs.set("/home/me/.hermes/config.yaml", "model:\n  default: x\n");
    let probe = hermes();
    assert_eq!(
        detect(&fs, &probe, &[]),
        Detection {
            installed: true,
            version: Some("0.23.1".into()),
            diagnostics: vec![],
        }
    );
    fs.set("/srv/hermes/config.yaml", "");
    let probe = hermes();
    assert!(detect(&fs, &probe, &[("HERMES_HOME", "/srv/hermes/")]).installed);
}

#[test]
fn never_runs_a_hermes_that_hasnt_set_up_its_home() {
    let fs = MemoryFs::new();
    let probe = hermes();
    assert_eq!(
        detect(&fs, &probe, &[]),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "hermes/not-set-up",
                    "can't find ~/.hermes/config.yaml, so Hermes Agent hasn't run here"
                )
                .with_fix(
                    "run hermes once, then rerun, or ignore this if that hermes is another tool"
                )
            ],
        }
    );
    assert_eq!(
        probe.calls(),
        ["which hermes"],
        "another tool named hermes never runs"
    );
}

#[test]
fn never_runs_hermes_under_a_root_escadre_cant_use() {
    let fs = MemoryFs::new();
    for root in ["hermes", "./hermes", "~hermes"] {
        fs.set(&format!("{root}/config.yaml"), "");
    }
    fs.set("/home/me/.hermes/profiles/work/config.yaml", "");
    let relative = Diagnostic::warning(
        "hermes/relative-home",
        "HERMES_HOME on this host isn't an absolute path",
    )
    .with_fix("set it to an absolute path");
    for root in ["hermes", "./hermes", "~hermes"] {
        let probe = hermes();
        assert_eq!(
            detect(&fs, &probe, &[("HERMES_HOME", root)]),
            Detection {
                installed: false,
                version: None,
                diagnostics: vec![relative.clone()],
            },
            "{root} is never resolved against the current directory"
        );
        assert!(probe.calls().is_empty(), "nothing runs for {root}");
    }
    let probe = hermes();
    assert_eq!(
        detect(&fs, &probe, &[("HERMES_HOME", "~/.hermes/profiles/work")]),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "hermes/home-is-profile",
                    "HERMES_HOME on this host points at a profile (~/.hermes/profiles/work)"
                )
                .with_fix("point it at Hermes's root (~/.hermes), or unset it")
            ],
        }
    );
    assert!(probe.calls().is_empty(), "nothing runs for a profile");
}

#[test]
fn warns_when_its_home_exists_without_the_binary() {
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/.hermes");
    assert_eq!(
        detect(&fs, &FakeProbe::new(), &[]),
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "hermes/not-on-path",
                    "~/.hermes exists, but hermes isn't on PATH"
                )
                .with_fix("add its directory to PATH")
            ],
        }
    );
}

#[test]
fn starts_without_a_workspace_or_rights() {
    assert_eq!(Hermes.starter(), Some(Starter::default()));
    let spec = AgentSpec {
        name: "hermes-assistant".into(),
        provider: "hermes".into(),
        role: "You are a careful assistant.\n".into(),
        ..AgentSpec::default()
    };
    assert_eq!(Hermes.check(&spec), vec![]);
}
