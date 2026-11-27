mod common;

use common::{config_path, fake, resolver, test_host, write_config};
use escadre_core::{
    BadHost, Host, Resolution, ResolvedTarget, load_config, parse_host, resolve_config,
};
use escadre_provider::{Diagnostic, Location, PathSegment};

const FILES: &[(&str, &str)] = &[
    ("roles/reviewer.md", "Review pull requests.\n"),
    ("keys/ci", "key\n"),
];
/// A local `reviewer` for the `fake` provider.
const LOCAL: &str = "    provider: fake\n    role: ./roles/reviewer.md\n";
/// A `reviewer` on target `ci`.
const ON_CI: &str = "    provider: fake\n    on: ci\n    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n";

fn resolve(yaml: &str) -> (tempfile::TempDir, Resolution) {
    let dir = write_config(yaml, FILES);
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![]);
    let resolution = resolve_config(
        &loaded.config.unwrap(),
        &resolver([fake().arc()]),
        &test_host(),
    );
    (dir, resolution)
}

fn host(key: &str, host: &str, user: Option<&str>, port: Option<u16>) -> Host {
    Host {
        key: key.into(),
        host: host.into(),
        user: user.map(Into::into),
        port,
        identity: None,
        unlisted: false,
    }
}

#[test]
fn parses_host_strings() {
    assert_eq!(
        parse_host("ci-1.internal"),
        Ok(host("ci-1.internal", "ci-1.internal", None, None))
    );
    assert_eq!(
        parse_host("deploy@ci-2.internal:2222"),
        Ok(host(
            "deploy@ci-2.internal:2222",
            "ci-2.internal",
            Some("deploy"),
            Some(2222)
        ))
    );
    assert_eq!(
        parse_host("_svc.x-1@10.0.0.7"),
        Ok(host(
            "_svc.x-1@10.0.0.7",
            "10.0.0.7",
            Some("_svc.x-1"),
            None
        ))
    );
    for out_of_range in ["ci-1.internal:0", "ci-1.internal:65536", "x:99999999999"] {
        assert_eq!(
            parse_host(out_of_range),
            Err(BadHost::Port),
            "{out_of_range}"
        );
    }
    let long_user = format!("{}@x", "u".repeat(33));
    let long_host = "h".repeat(254);
    for malformed in [
        "-oProxyCommand=x",
        "x;rm -rf ~",
        "a b",
        "Deploy@x",
        "ci-1.internal:",
        "ci-1.internal:ssh",
        "[::1]:22",
        "@x",
        "a@b@c",
        "",
        long_user.as_str(),
        long_host.as_str(),
    ] {
        assert_eq!(
            parse_host(malformed),
            Err(BadHost::Malformed),
            "{malformed}"
        );
    }
    assert!(parse_host(&format!("{}@x", "u".repeat(32))).is_ok());
    assert!(parse_host(&"h".repeat(253)).is_ok());
}

#[test]
fn builds_host_keys_from_the_parts_that_are_set() {
    assert_eq!(Host::new("x", None, None, None).key, "x");
    assert_eq!(Host::new("x", Some("u"), Some(2), None).key, "u@x:2");
    assert_eq!(Host::new("x", None, Some(22), None).key, "x:22");
}

#[test]
fn resolves_targets_into_effective_hosts() {
    let (dir, out) = resolve(&format!(
        "targets:\n  ci:\n    hosts: [ci-1.internal, admin@ci-2.internal:2222]\n    user: deploy\n    port: 22\n    identity: ./keys/ci\nagents:\n  reviewer:\n{ON_CI}"
    ));
    assert_eq!(out.diagnostics, vec![]);
    let identity = Some(dir.path().join("keys/ci").to_string_lossy().into_owned());
    let ci = ResolvedTarget {
        name: "ci".into(),
        hosts: vec![
            Host {
                identity: identity.clone(),
                ..host("ci-1.internal", "ci-1.internal", Some("deploy"), Some(22))
            },
            Host {
                identity,
                ..host(
                    "admin@ci-2.internal:2222",
                    "ci-2.internal",
                    Some("admin"),
                    Some(2222),
                )
            },
        ],
        api_key: None,
    };
    assert_eq!(out.targets, vec![ci.clone()]);
    assert_eq!(out.agents[0].target, Some(ci));
    assert_eq!(
        out.agents[0].spec.workspace.as_deref(),
        Some("~/agents/reviewer")
    );
    assert!(out.agents[0].resources.is_empty());
}

#[test]
fn expands_tilde_in_identity_locally() {
    let (_dir, out) = resolve(&format!(
        "targets:\n  ci:\n    hosts: [x]\n    identity: ~/.ssh/ci\nagents:\n  reviewer:\n{LOCAL}"
    ));
    assert_eq!(
        out.diagnostics,
        vec![
            Diagnostic::error(
                "target/identity-not-found",
                "can't find the identity file ~/.ssh/ci"
            )
            .with_fix("check identity in targets.ci, or create the key")
            .with_path(vec!["targets".into(), "ci".into(), "identity".into()])
            .with_location(Location {
                file: "escadre.yaml".into(),
                line: 4,
                col: 5
            })
        ]
    );
}

#[test]
fn keeps_local_agents_as_in_m1() {
    let (dir, out) = resolve(&format!(
        "agents:\n  reviewer:\n{LOCAL}    on: local\n    workspace: ./ws\n  triager:\n{LOCAL}"
    ));
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(out.agents[0].target, None);
    assert_eq!(
        out.agents[0].spec.workspace,
        Some(dir.path().join("ws").to_string_lossy().into_owned())
    );
    assert_eq!(out.agents[0].resources.len(), 1);
    assert_eq!(out.agents[1].target, None);
    assert!(out.targets.is_empty());
}

#[test]
fn drops_agents_on_a_broken_target_without_a_second_diagnostic() {
    let (_dir, out) = resolve(&format!(
        "targets:\n  ci:\n    hosts: []\nagents:\n  reviewer:\n{ON_CI}"
    ));
    assert!(out.agents.is_empty());
    let codes: Vec<&str> = out.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes, ["target/no-hosts"]);
}

/// Resolves `yaml` and checks it gives exactly `expected` at `path`, located at `line:col`.
fn assert_rejected(
    yaml: &str,
    expected: Diagnostic,
    path: &[PathSegment],
    line: usize,
    col: usize,
) {
    let (_dir, out) = resolve(yaml);
    assert_eq!(
        out.diagnostics,
        vec![expected.with_path(path.to_vec()).with_location(Location {
            file: "escadre.yaml".into(),
            line,
            col
        })]
    );
}

fn on_target(target: &str) -> String {
    format!("targets:\n  ci:\n{target}agents:\n  reviewer:\n{LOCAL}")
}

#[test]
fn rejects_bad_targets() {
    let t = |s: &str| PathSegment::from(s);
    assert_rejected(
        &format!("targets:\n  My Target:\n    hosts: [x]\nagents:\n  reviewer:\n{LOCAL}"),
        Diagnostic::error(
            "name/target",
            "target name \"My Target\" should use lowercase letters, digits and dashes",
        ),
        &[t("targets"), t("My Target")],
        2,
        3,
    );
    assert_rejected(
        &format!("targets:\n  local:\n    hosts: [x]\nagents:\n  reviewer:\n{LOCAL}"),
        Diagnostic::error("name/reserved", "\"local\" is a reserved name")
            .with_fix("rename this target"),
        &[t("targets"), t("local")],
        2,
        3,
    );
    assert_rejected(
        &on_target("    hosts: []\n"),
        Diagnostic::error("target/no-hosts", "target \"ci\" needs at least one host"),
        &[t("targets"), t("ci")],
        2,
        3,
    );
    assert_rejected(
        &on_target("    hosts: [ci-1.internal, \"-oProxyCommand=x\"]\n"),
        Diagnostic::error("target/bad-host", "\"-oProxyCommand=x\" isn't a valid host")
            .with_fix("use host, user@host or user@host:port"),
        &[t("targets"), t("ci"), t("hosts"), 1.into()],
        3,
        28,
    );
    assert_rejected(
        &on_target("    hosts: [ci-1.internal, ci-1.internal]\n"),
        Diagnostic::error(
            "target/duplicate-host",
            "ci-1.internal appears twice in target \"ci\"",
        ),
        &[t("targets"), t("ci"), t("hosts"), 1.into()],
        3,
        28,
    );
    assert_rejected(
        &on_target("    hosts: [deploy@ci-1.internal, ci-1.internal]\n    user: deploy\n"),
        Diagnostic::error(
            "target/duplicate-host",
            "deploy@ci-1.internal appears twice in target \"ci\"",
        ),
        &[t("targets"), t("ci"), t("hosts"), 1.into()],
        3,
        35,
    );
    assert_rejected(
        &on_target("    hosts: [x]\n    port: 70000\n"),
        Diagnostic::error("target/bad-port", "port should be between 1 and 65535"),
        &[t("targets"), t("ci"), t("port")],
        4,
        5,
    );
    assert_rejected(
        &on_target("    hosts: [\"x:0\"]\n"),
        Diagnostic::error("target/bad-port", "port should be between 1 and 65535"),
        &[t("targets"), t("ci"), t("hosts"), 0.into()],
        3,
        13,
    );
    assert_rejected(
        &on_target("    hosts: [x]\n    identity: ./keys/missing\n"),
        Diagnostic::error(
            "target/identity-not-found",
            "can't find the identity file ./keys/missing",
        )
        .with_fix("check identity in targets.ci, or create the key"),
        &[t("targets"), t("ci"), t("identity")],
        4,
        5,
    );
}

#[test]
fn refuses_a_host_key_two_targets_reach_with_different_users_or_ports() {
    let t = |s: &str| PathSegment::from(s);
    let two = |a: &str, b: &str| {
        format!(
            "targets:\n  a:\n    hosts: [ci-1.internal]\n{a}  b:\n    hosts: [x, ci-1.internal]\n{b}agents:\n  reviewer:\n{LOCAL}"
        )
    };
    let conflict = Diagnostic::error(
        "target/conflicting-host",
        "ci-1.internal is in targets a and b with different users or ports",
    )
    .with_fix("set the user and port on the host itself, for example deploy@ci-1.internal:2222");
    let at = [t("targets"), t("b"), t("hosts"), 1.into()];
    assert_rejected(&two("    user: deploy\n", ""), conflict.clone(), &at, 6, 16);
    assert_rejected(&two("", "    port: 2222\n"), conflict, &at, 5, 16);
    // A bad target port is reported once, not also as a conflict with the default port.
    assert_rejected(
        &two("    port: 2222\n", "    port: 0\n"),
        Diagnostic::error("target/bad-port", "port should be between 1 and 65535"),
        &[t("targets"), t("b"), t("port")],
        7,
        5,
    );
    // Port 22 is the default, so these reach the same user on the same port.
    let (_dir, out) = resolve(&two(
        "    user: deploy\n    port: 22\n",
        "    user: deploy\n",
    ));
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(out.targets.len(), 2);
}

#[test]
fn rejects_agents_on_missing_targets_or_with_relative_workspaces() {
    let t = |s: &str| PathSegment::from(s);
    assert_rejected(
        &format!(
            "agents:\n  reviewer:\n{}",
            ON_CI.replace("~/agents/reviewer", "./ws")
        ),
        Diagnostic::error("target/undefined", "target \"ci\" isn't defined")
            .with_fix("add it under targets:")
            .with_agent("reviewer"),
        &[t("agents"), t("reviewer"), t("on")],
        4,
        5,
    );
    assert_rejected(
        &format!(
            "targets:\n  ci:\n    hosts: [x]\nagents:\n  reviewer:\n{}",
            ON_CI.replace("~/agents/reviewer", "./agents/reviewer")
        ),
        Diagnostic::error(
            "target/relative-workspace",
            "reviewer runs on ci, so its workspace must start with / or ~/",
        )
        .with_fix("use workspace: ~/agents/reviewer")
        .with_agent("reviewer"),
        &[t("agents"), t("reviewer"), t("workspace")],
        8,
        5,
    );
}

#[test]
fn accepts_absolute_remote_workspaces() {
    let (_dir, out) = resolve(&format!(
        "targets:\n  ci:\n    hosts: [x]\nagents:\n  reviewer:\n{}",
        ON_CI.replace("~/agents/reviewer", "/srv/agents/reviewer")
    ));
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.agents[0].spec.workspace.as_deref(),
        Some("/srv/agents/reviewer")
    );
}
