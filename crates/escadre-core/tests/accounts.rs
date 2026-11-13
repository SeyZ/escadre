//! Targets that are provider accounts, and where API agents are placed (M6 spec §2, §3.1).

mod common;

use common::{CLOUD, cloud, config_path, fake, resolver, test_host, write_config};
use escadre_core::{ApiAuth, ApiService, Registry, ResolvedTarget, load_config, resolve_config};
use escadre_provider::{Diagnostic, Location, PathSegment, Resource};

const ROLE: &[(&str, &str)] = &[("roles/researcher.md", "Research.\n")];

/// A second API provider, `other`, with its own default key variable.
const OTHER: ApiService = ApiService {
    provider: "other",
    key_env: "OTHER_API_KEY",
    ..CLOUD
};

fn at(line: usize, col: usize) -> Location {
    Location {
        file: "escadre.yaml".into(),
        line,
        col,
    }
}

fn path(segments: &[&str]) -> Vec<PathSegment> {
    segments.iter().map(|s| PathSegment::from(*s)).collect()
}

/// `researcher` (provider `cloud`) and `reviewer` (provider `fake`), with `extra` at the end of
/// each agent body and `targets` before them.
fn config(targets: &str, researcher: &str, reviewer: &str) -> String {
    format!(
        "{targets}agents:\n  researcher:\n    provider: cloud\n    role: ./roles/researcher.md\n{researcher}  reviewer:\n    provider: fake\n    role: ./roles/researcher.md\n{reviewer}"
    )
}

fn resolve(yaml: &str) -> escadre_core::Resolution {
    let dir = write_config(yaml, ROLE);
    let loaded = load_config(&config_path(&dir), "escadre.yaml");
    assert_eq!(loaded.diagnostics, vec![]);
    let providers = resolver([cloud().arc(), fake().arc()]).with_api(CLOUD);
    resolve_config(&loaded.config.unwrap(), &providers, &test_host())
}

/// The diagnostics of target `prod` with this body; it never resolves.
fn target(body: &str) -> Vec<Diagnostic> {
    let out = resolve(&config(&format!("targets:\n  prod:\n{body}"), "", ""));
    assert!(out.targets.is_empty(), "{body}");
    out.diagnostics
}

#[test]
fn registers_one_service_per_provider() {
    let mut registry = Registry::new();
    assert_eq!(registry.service("cloud"), None);
    registry.register_api(CLOUD);
    let moved = ApiService {
        base_url: "https://eu.cloud.test",
        ..CLOUD
    };
    registry.register_api(moved);
    assert_eq!(registry.service("cloud"), Some(moved));
    assert_eq!(registry.services(), [moved]);
    assert_eq!(moved.auth, ApiAuth::Bearer);
}

#[test]
fn places_api_agents_in_their_account() {
    let out = resolve(&config(
        "targets:\n  prod:\n    api_key: ${PROD_CLOUD_API_KEY}\n",
        "    on: prod\n    workspace: ./ws\n",
        "",
    ));
    assert_eq!(out.diagnostics, vec![]);
    assert_eq!(
        out.targets,
        [ResolvedTarget {
            name: "prod".into(),
            hosts: vec![],
            api_key: Some("PROD_CLOUD_API_KEY".into()),
        }]
    );
    let researcher = &out.agents[0];
    assert_eq!(
        researcher.target.as_ref().map(|t| t.name.as_str()),
        Some("prod")
    );
    assert!(
        researcher
            .spec
            .workspace
            .as_deref()
            .unwrap()
            .ends_with("/ws")
    );
    assert_eq!(
        researcher.resources,
        [Resource {
            id: "cloud://agents/researcher".into(),
            label: "agents/researcher".into(),
            content: "Research.\n".into(),
            channel: None,
            uploads: vec![],
        }]
    );
    let default = resolve(&config("", "", ""));
    assert_eq!(default.diagnostics, vec![]);
    assert!(default.agents[0].target.is_none());
    assert_eq!(default.agents[0].resources.len(), 1);
}

#[test]
fn checks_what_a_target_holds() {
    let prod = path(&["targets", "prod"]);
    let key = path(&["targets", "prod", "api_key"]);
    assert_eq!(
        target("    hosts: [ci-1.internal]\n    api_key: ${PROD_CLOUD_API_KEY}\n"),
        [Diagnostic::error(
            "target/two-kinds",
            "target \"prod\" can't have both hosts and an api_key"
        )
        .with_fix("use hosts for machines, or api_key for a provider account")
        .with_path(prod.clone())
        .with_location(at(2, 3))]
    );
    assert_eq!(
        target("    user: deploy\n"),
        [
            Diagnostic::error("target/empty", "target \"prod\" needs hosts or an api_key")
                .with_fix(
                    "add hosts for machines over SSH, or api_key: ${VAR} for a provider account"
                )
                .with_path(prod)
                .with_location(at(2, 3))
        ]
    );
    assert_eq!(
        target("    api_key: sk-live-0123456789\n"),
        [Diagnostic::error(
            "target/literal-secret",
            "targets.prod.api_key should be a variable, so the key stays out of your repo"
        )
        .with_fix(
            "use api_key: ${PROD_CLOUD_API_KEY} and set its value in your environment or .env"
        )
        .with_path(key.clone())
        .with_location(at(3, 5))]
    );
    assert_eq!(
        target("    api_key: ${prod key}\n"),
        [Diagnostic::error(
            "target/bad-variable",
            "malformed variable in targets.prod.api_key"
        )
        .with_fix("use ${NAME} with uppercase letters, digits and underscores")
        .with_path(key.clone())
        .with_location(at(3, 5))]
    );
    for around in [
        "Bearer ${PROD_CLOUD_API_KEY}",
        "${PROD_CLOUD_API_KEY}x",
        "${PROD_CLOUD_API_KEY",
    ] {
        assert_eq!(
            target(&format!("    api_key: \"{around}\"\n")),
            [Diagnostic::error(
                "target/bad-variable",
                "targets.prod.api_key should hold ${PROD_CLOUD_API_KEY} and nothing else"
            )
            .with_fix("remove the text around it, and keep the key in your environment or .env")
            .with_path(key.clone())
            .with_location(at(3, 5))],
            "{around}"
        );
    }
}

#[test]
fn never_quotes_a_key_pasted_into_its_variable() {
    let pasted = "sk-ant-api03-test-0123456789";
    for (written, message) in [
        (format!("${{{pasted}}}"), None),
        (format!("${{Bearer {pasted}}}"), None),
        (format!("${{PROD_CLOUD_API_KEY}}${{{pasted}}}"), None),
        (
            format!("{pasted}${{PROD_CLOUD_API_KEY}}"),
            Some("targets.prod.api_key should hold ${PROD_CLOUD_API_KEY} and nothing else"),
        ),
        (
            format!("${{{pasted}"),
            Some("targets.prod.api_key should hold ${PROD_CLOUD_API_KEY} and nothing else"),
        ),
    ] {
        let found = target(&format!("    api_key: \"{written}\"\n"));
        let shown: Vec<(&str, &str)> = found
            .iter()
            .map(|d| (d.code.as_str(), d.message.as_str()))
            .collect();
        assert_eq!(
            shown,
            [(
                "target/bad-variable",
                message.unwrap_or("malformed variable in targets.prod.api_key")
            )]
        );
        assert!(!format!("{found:?}").contains(pasted));
    }
}

#[test]
fn suggests_a_key_variable_named_after_the_target() {
    let fix = |agents: &str, providers: &dyn escadre_core::ProviderResolver| {
        let yaml = format!("targets:\n  eu-prod:\n    api_key: key\nagents:\n{agents}");
        let dir = write_config(&yaml, ROLE);
        let config = load_config(&config_path(&dir), "escadre.yaml")
            .config
            .unwrap();
        resolve_config(&config, providers, &test_host()).diagnostics[0]
            .fix
            .clone()
            .unwrap()
    };
    let reviewer = "  reviewer:\n    provider: fake\n    role: ./roles/researcher.md\n";
    assert_eq!(
        fix(
            reviewer,
            &resolver([fake().arc(), cloud().arc()]).with_api(CLOUD)
        ),
        "use api_key: ${EU_PROD_CLOUD_API_KEY} and set its value in your environment or .env"
    );
    assert_eq!(
        fix(reviewer, &resolver([fake().arc()])),
        "use api_key: ${EU_PROD_API_KEY} and set its value in your environment or .env"
    );
    // An agent on the target names the variable, though `cloud` is the first built-in API provider.
    let writer =
        "  writer:\n    provider: other\n    on: eu-prod\n    role: ./roles/researcher.md\n";
    let both = resolver([fake().arc(), cloud().arc(), fake().named("other").arc()])
        .with_api(CLOUD)
        .with_api(OTHER);
    assert_eq!(
        fix(&format!("{reviewer}{writer}"), &both),
        "use api_key: ${EU_PROD_OTHER_API_KEY} and set its value in your environment or .env"
    );
}

#[test]
fn refuses_placements_an_api_provider_cant_use() {
    let targets = "targets:\n  ci:\n    hosts: [ci-1.internal]\n  prod:\n    api_key: ${PROD_CLOUD_API_KEY}\n";
    let on = |researcher: &str, reviewer: &str| resolve(&config(targets, researcher, reviewer));
    let needs_api = on("    on: ci\n", "");
    assert_eq!(
        needs_api.diagnostics,
        [Diagnostic::error(
            "target/needs-api",
            "researcher uses cloud, which runs in a provider account, but target ci lists hosts"
        )
        .with_fix("point on at a target with an api_key, or remove on to use CLOUD_API_KEY")
        .with_agent("researcher")
        .with_path(path(&["agents", "researcher", "on"]))
        .with_location(at(10, 5))]
    );
    assert_eq!(
        on("    on: local\n", "").diagnostics,
        [Diagnostic::error(
            "target/api-local",
            "researcher uses cloud, which doesn't run on a machine"
        )
        .with_fix("remove on: local")
        .with_agent("researcher")
        .with_path(path(&["agents", "researcher", "on"]))
        .with_location(at(10, 5))]
    );
    let needs_hosts = on("", "    on: prod\n");
    assert_eq!(
        needs_hosts.diagnostics,
        [Diagnostic::error(
            "target/needs-hosts",
            "reviewer uses fake, which runs on a machine, but target prod is a provider account"
        )
        .with_fix("point on at a target with hosts, or remove on")
        .with_agent("reviewer")
        .with_path(path(&["agents", "reviewer", "on"]))
        .with_location(at(13, 5))]
    );
    assert_eq!(needs_hosts.agents.len(), 1, "researcher still resolves");
    assert_eq!(on("", "    on: local\n").diagnostics, vec![]);
}

#[test]
fn keeps_each_key_to_one_provider() {
    // `third`'s default account uses the variable `cloud` already uses through `prod`.
    let third = ApiService {
        provider: "third",
        key_env: "PROD_CLOUD_API_KEY",
        ..CLOUD
    };
    let yaml = "targets:\n  prod:\n    api_key: ${PROD_CLOUD_API_KEY}\n  shared:\n    api_key: ${PROD_CLOUD_API_KEY}\nagents:\n  researcher:\n    provider: cloud\n    on: prod\n    role: ./roles/researcher.md\n  writer:\n    provider: other\n    on: shared\n    role: ./roles/researcher.md\n  helper:\n    provider: other\n    role: ./roles/researcher.md\n  drafter:\n    provider: third\n    role: ./roles/researcher.md\n";
    let dir = write_config(yaml, ROLE);
    let config = load_config(&config_path(&dir), "escadre.yaml")
        .config
        .unwrap();
    let providers = resolver([
        cloud().arc(),
        fake().named("other").arc(),
        fake().named("third").arc(),
    ])
    .with_api(CLOUD)
    .with_api(OTHER)
    .with_api(third);
    let out = resolve_config(&config, &providers, &test_host());
    let shared = |second: &str| {
        Diagnostic::error(
            "target/shared-key",
            format!("PROD_CLOUD_API_KEY is used by cloud and {second} agents"),
        )
        .with_fix("give each provider its own key variable")
    };
    assert_eq!(
        out.diagnostics,
        [
            shared("other")
                .with_agent("writer")
                .with_path(path(&["targets", "shared", "api_key"]))
                .with_location(at(5, 5)),
            // On its provider's default account, at its provider.
            shared("third")
                .with_agent("drafter")
                .with_path(path(&["agents", "drafter", "provider"]))
                .with_location(at(19, 5)),
        ]
    );
    let names: Vec<&str> = out.agents.iter().map(|a| a.spec.name.as_str()).collect();
    assert_eq!(names, ["researcher", "helper"]);
}

#[test]
fn checks_target_keys_against_the_kind_it_has() {
    let load = |targets: &str| {
        let dir = write_config(&config(targets, "", ""), ROLE);
        load_config(&config_path(&dir), "escadre.yaml").diagnostics
    };
    assert_eq!(
        load("targets:\n  prod:\n    api_key: ${PROD_CLOUD_API_KEY}\n    user: deploy\n"),
        [
            Diagnostic::error("config/unknown-key", "unknown key \"user\"")
                .with_path(path(&["targets", "prod", "user"]))
                .with_location(at(4, 5))
        ]
    );
    assert_eq!(
        load("targets:\n  prod:\n    api_key: [x]\n"),
        [Diagnostic::error(
            "config/wrong-type",
            "targets.prod.api_key should be a string"
        )
        .with_path(path(&["targets", "prod", "api_key"]))
        .with_location(at(3, 5))]
    );
    assert_eq!(
        load("targets:\n  prod:\n    hosts: [a]\n    api_key: ${K}\n"),
        vec![]
    );
    assert_eq!(load("targets:\n  prod:\n    port: 22\n"), vec![]);
}
