//! `detect` and the starter for `opencode` (M8 spec §6.9, §3.5; M7 spec §5, §6.2), with a
//! `FakeProbe`: the binary `opencode`, its version only from a line that is exactly
//! `\d+.\d+.\d+`, and `G` as the directory whose existence says OpenCode is set up.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::*;
use escadre_opencode::Opencode;
use escadre_provider::testing::{FakeProbe, MemoryFs};
use escadre_provider::{
    AgentSpec, DetectContext, Detection, Diagnostic, Error, Probe, Provider, ProviderContext,
    ReadOnlyFs, Result, Starter, VersionOutput,
};

const BIN: &str = "/usr/local/bin/opencode";

fn context<'a>(
    fs: &'a dyn escadre_provider::FileSystem,
    env: &[(&str, &str)],
) -> ProviderContext<'a> {
    ProviderContext {
        fs,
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
    }
}

fn detect_with(fs: &MemoryFs, probe: &dyn Probe, env: &[(&str, &str)]) -> Detection {
    let read_only = ReadOnlyFs::new(fs, "opencode", "detecting");
    let detection = Opencode.detect(&DetectContext {
        host: context(&read_only, env),
        probe,
    });
    assert!(fs.ops().is_empty(), "detect wrote or removed something");
    detection
}

fn installed(output: VersionOutput) -> FakeProbe {
    FakeProbe::new().with_tool("opencode", BIN, output)
}

fn no_version(why: &str) -> Detection {
    Detection {
        installed: true,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "opencode/version",
                format!("opencode --version gave no version ({why})"),
            )
            .with_fix(
                "if a version manager installed it, its shim may need your home directory; Escadre runs it without one",
            ),
        ],
    }
}

#[test]
fn finds_opencode_and_takes_its_version_from_a_line_of_three_numbers() {
    let fs = MemoryFs::new();
    for line in ["1.1.53", "2.2.7"] {
        let probe = installed(VersionOutput::Line(line.into()));
        assert_eq!(
            detect_with(&fs, &probe, &[]),
            Detection {
                installed: true,
                version: Some(line.into()),
                diagnostics: vec![],
            }
        );
        assert_eq!(
            probe.calls(),
            ["which opencode".to_string(), format!("version {BIN}")]
        );
    }
}

#[test]
fn reports_no_version_for_any_other_line() {
    let fs = MemoryFs::new();
    for line in [
        "opencode 1.1.53",
        "1.1.53 (abc1234)",
        "v1.1.53",
        "1.1.53-beta.1",
        "1.1",
        "1.1.53.2",
    ] {
        let probe = installed(VersionOutput::Line(line.into()));
        assert_eq!(
            detect_with(&fs, &probe, &[]),
            no_version("it printed none"),
            "{line}"
        );
    }
}

#[test]
fn reports_no_version_when_opencode_fails_prints_nothing_or_hangs() {
    let fs = MemoryFs::new();
    for (output, why) in [
        (VersionOutput::Exited(1), "it exited 1"),
        (VersionOutput::Exited(0), "it printed none"),
        (VersionOutput::TimedOut, "it didn't answer within 5 seconds"),
    ] {
        let probe = installed(output);
        assert_eq!(detect_with(&fs, &probe, &[]), no_version(why), "{why}");
    }
}

fn not_on_path(dir: &str) -> Detection {
    Detection {
        installed: false,
        version: None,
        diagnostics: vec![
            Diagnostic::warning(
                "opencode/not-on-path",
                format!("{dir} exists, but opencode isn't on PATH"),
            )
            .with_fix("add its directory to PATH"),
        ],
    }
}

#[test]
fn warns_when_either_global_directory_exists_without_the_binary() {
    let probe = FakeProbe::new();
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/.config/opencode");
    assert_eq!(
        detect_with(&fs, &probe, &[]),
        not_on_path("~/.config/opencode")
    );
    assert_eq!(
        detect_with(&fs, &probe, &[("XDG_CONFIG_HOME", "/srv/xdg")]),
        not_on_path("~/.config/opencode"),
        "<home>/.config/opencode counts while XDG_CONFIG_HOME is set"
    );

    let fs = MemoryFs::new();
    fs.set("/srv/xdg/opencode/opencode.json", "{}");
    assert_eq!(
        detect_with(&fs, &probe, &[("XDG_CONFIG_HOME", "/srv/xdg")]),
        not_on_path("/srv/xdg/opencode")
    );
    assert_eq!(
        detect_with(&fs, &probe, &[("XDG_CONFIG_HOME", "~/xdg")]),
        Detection::default(),
        "~/xdg/opencode doesn't exist"
    );
    assert_eq!(detect_with(&fs, &probe, &[]), Detection::default());

    let fs = MemoryFs::new();
    fs.set_dir("/home/me/.config/opencode");
    fs.set_dir("/srv/xdg/opencode");
    assert_eq!(
        detect_with(&fs, &probe, &[("XDG_CONFIG_HOME", "/srv/xdg")]),
        not_on_path("/srv/xdg/opencode"),
        "$XDG_CONFIG_HOME/opencode first"
    );
}

/// `opencode/relative-home` as `detect` gives it, then what else it found.
fn relative_home(then: Vec<Diagnostic>) -> Detection {
    let mut diagnostics = vec![
        Diagnostic::warning(
            "opencode/relative-home",
            "XDG_CONFIG_HOME on this host isn't an absolute path",
        )
        .with_fix("set it to an absolute path"),
    ];
    diagnostics.extend(then);
    Detection {
        installed: false,
        version: None,
        diagnostics,
    }
}

#[test]
fn says_why_it_can_t_check_a_relative_xdg_config_home() {
    let probe = FakeProbe::new();
    let relative = [("XDG_CONFIG_HOME", "xdg")];
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/xdg/opencode");
    assert_eq!(
        detect_with(&fs, &probe, &relative),
        relative_home(vec![]),
        "a relative directory is never looked at, and detect says so"
    );
    fs.set_dir("/home/me/.config/opencode");
    assert_eq!(
        detect_with(&fs, &probe, &relative),
        relative_home(not_on_path("~/.config/opencode").diagnostics),
        "<home>/.config/opencode is still checked"
    );
    assert_eq!(
        detect_with(&fs, &probe, &[("XDG_CONFIG_HOME", " ")]),
        not_on_path("~/.config/opencode"),
        "a blank XDG_CONFIG_HOME is unset"
    );
    let found = installed(VersionOutput::Line("1.1.53".into()));
    assert_eq!(
        detect_with(&fs, &found, &relative),
        Detection {
            installed: true,
            version: Some("1.1.53".into()),
            diagnostics: vec![],
        },
        "a binary found skips nothing"
    );
}

#[test]
fn ignores_other_directories_that_only_look_like_opencode_s() {
    let probe = FakeProbe::new();
    let fs = MemoryFs::new();
    fs.set_dir("/home/me/.opencode");
    fs.set_dir("/home/me/.config/opencode-old");
    fs.set_dir("/sys-root/etc/opencode");
    assert_eq!(detect_with(&fs, &probe, &[]), Detection::default());
}

#[test]
fn reports_opencode_installed_when_the_binary_is_found_whatever_g_holds() {
    let fs = MemoryFs::new();
    let probe = installed(VersionOutput::Line("1.1.53".into()));
    assert!(detect_with(&fs, &probe, &[]).installed);
    fs.set_dir("/home/me/.config/opencode");
    assert_eq!(
        detect_with(&fs, &probe, &[]).diagnostics,
        vec![],
        "no not-on-path warning while the binary is found"
    );
}

/// A probe on a host that can't be reached.
struct Unreachable;

impl Probe for Unreachable {
    fn which(&self, _name: &str) -> Result<Option<String>> {
        Err(Diagnostic::error("ssh/unreachable", "can't reach ci-1.internal").into())
    }
    fn version(&self, _path: &str) -> Result<VersionOutput> {
        Err(Error::Message("unreachable".into()))
    }
}

#[test]
fn turns_a_probe_failure_into_a_warning_with_its_code() {
    let fs = MemoryFs::new();
    let detection = detect_with(&fs, &Unreachable, &[]);
    assert!(!detection.installed);
    assert_eq!(detection.version, None);
    assert_eq!(
        detection.diagnostics,
        vec![Diagnostic::warning(
            "ssh/unreachable",
            "can't reach ci-1.internal"
        )]
    );
}

#[test]
fn starts_with_reads_allowed_and_writes_shell_and_fetches_asked() {
    let starter = Opencode.starter().unwrap();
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
    let agent = AgentSpec {
        name: "opencode-assistant".into(),
        workspace: Some("/p/agents/opencode-assistant".into()),
        role: "You are a careful assistant.\n".into(),
        skills: vec![],
        sources: Default::default(),
        rights: rights(&strs(&starter.allow), &strs(&starter.ask), &[]),
        ..reviewer()
    };
    assert_eq!(Opencode.check(&agent), vec![], "no check diagnostic");
    let fs = MemoryFs::new();
    assert_eq!(
        Opencode.inspect(&agent, &context(&fs, &[])).unwrap(),
        vec![],
        "nothing from inspect on a home without OpenCode settings"
    );
}

fn strs(list: &[String]) -> Vec<&str> {
    list.iter().map(String::as_str).collect()
}

#[test]
fn names_a_secret_looking_xdg_config_home_through_the_variable() {
    // DECISIONS 120 (a): a home path that looks like a secret prints as the folder its
    // variable names, never as itself.
    let fs = MemoryFs::new();
    let probe = FakeProbe::new();
    fs.set_dir("/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA/opencode");
    let found = detect_with(
        &fs,
        &probe,
        &[("XDG_CONFIG_HOME", "/srv/ghp_canaryAAAAAAAAAAAAAAAAAAAAAAAA")],
    );
    assert_eq!(
        found,
        Detection {
            installed: false,
            version: None,
            diagnostics: vec![
                Diagnostic::warning(
                    "opencode/not-on-path",
                    "the folder XDG_CONFIG_HOME names exists, but opencode isn't on PATH",
                )
                .with_fix("add its directory to PATH"),
            ],
        }
    );
    assert!(!format!("{found:?}").contains("ghp_canary"));
}
