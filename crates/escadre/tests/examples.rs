//! `examples/github-actions` (M9 spec §10, §11): valid under `--strict`, planned offline before
//! its first apply, a workflow that gives pull requests no secret and applies only `main`, a
//! CODEOWNERS file in step with `escadre owners`, kept out of `init`; and the README's Teams
//! section (§12). Nothing here runs the workflow: it's read as YAML, offline.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Arc;

use common::{Project, copy_to_temp, empty_project, system_path, temp_dir};
use escadre_claude_code::ClaudeCode;
use escadre_claude_managed_agents::ClaudeManagedAgents;
use escadre_core::{
    ApiAuth, ApiService, ProviderResolver, Registry, config_keys, load_config, parse_yaml,
    resolve_config,
};
use escadre_openclaw::OpenClaw;
use escadre_provider::{HostInfo, Provider, Result};
use serde_json::{Value, json};
use tempfile::TempDir;

/// What `validate` says of `researcher`, which lists its rights (M6's experimental rights).
const RIGHTS_WARNING: &str = "  ! researcher: Escadre's claude-managed-agents support for rights, which a session can override, is experimental  escadre.yaml:41:5
    → start sessions with the agent's id and no agent_with_overrides, so they use its latest version
";

const NONE_READING: &str = "  ! origin has no state at refs/escadre/state yet, so this starts from nothing  escadre.yaml:1:1
    → if this repository has applied before, find the state before you apply
";

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn example() -> PathBuf {
    repo().join("examples/github-actions")
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap()
}

/// The test's own `git` in `dir`, isolated as every git test is (§11).
fn git(p: &Project, dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .env_clear()
        .env("PATH", system_path())
        .env("HOME", p.home.path())
        .env("GIT_CONFIG_GLOBAL", p.home.path().join(".gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args([
            "-c",
            "user.name=Escadre Test",
            "-c",
            "user.email=test@example.com",
        ])
        .args(args)
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A copy of the example as a repository with one commit on `main`, and a bare `origin` without
/// any state.
fn repository() -> (Project, TempDir) {
    let p = Project::in_dir(copy_to_temp(&example()));
    std::fs::write(p.home.path().join(".gitconfig"), "").unwrap();
    let remote = temp_dir();
    let origin = remote.path().join("origin.git").display().to_string();
    git(
        &p,
        remote.path(),
        &["init", "-q", "--bare", "-b", "main", &origin],
    );
    git(&p, p.dir.path(), &["init", "-q", "-b", "main"]);
    git(&p, p.dir.path(), &["remote", "add", "origin", &origin]);
    git(&p, p.dir.path(), &["add", "-A"]);
    git(&p, p.dir.path(), &["commit", "-q", "-m", "Add the agents"]);
    git(&p, p.dir.path(), &["push", "-q", "origin", "main"]);
    (p, remote)
}

fn escadre_in_repository(p: &Project) -> assert_cmd::Command {
    let mut cmd = p.escadre();
    cmd.env("GIT_CONFIG_GLOBAL", p.home.path().join(".gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1");
    cmd
}

struct Builtins(Vec<Arc<dyn Provider>>, Registry);

impl ProviderResolver for Builtins {
    fn builtins(&self) -> Vec<String> {
        self.0.iter().map(|p| p.name().to_string()).collect()
    }
    fn resolve(&self, name: &str) -> Result<Option<Arc<dyn Provider>>> {
        Ok(self.0.iter().find(|p| p.name() == name).cloned())
    }
    fn api_service(&self, provider: &str) -> Option<ApiService> {
        self.1.service(provider)
    }
}

/// The variables `apply` resolves for the example, as the core computes them: what its agents
/// materialize, then the key of each account in use.
fn apply_variables() -> Vec<String> {
    let mut registry = Registry::new();
    registry.register_api(ApiService {
        provider: "claude-managed-agents",
        base_url: "https://api.anthropic.com",
        base_url_env: "ESCADRE_ANTHROPIC_BASE_URL",
        key_env: "ANTHROPIC_API_KEY",
        auth: ApiAuth::Bearer,
        routes: &["/v1/agents", "/v1/skills"],
    });
    let providers = Builtins(
        vec![
            Arc::new(ClaudeCode),
            Arc::new(OpenClaw),
            Arc::new(ClaudeManagedAgents::default()),
        ],
        registry,
    );
    let config = load_config(&example().join("escadre.yaml"), "escadre.yaml")
        .config
        .unwrap();
    let host = HostInfo {
        home: "/home/test".into(),
        env: BTreeMap::new(),
    };
    let resolution = resolve_config(&config, &providers, &host);
    let mut names: Vec<String> = resolution
        .agents
        .iter()
        .flat_map(|a| a.materialized.iter().cloned())
        .collect();
    names.extend(
        config_keys(&resolution, &providers)
            .into_iter()
            .map(|k| k.var),
    );
    names
}

#[test]
fn validates_the_example_strictly() {
    let p = Project::in_dir(copy_to_temp(&example()));
    p.escadre()
        .args(["validate", "--strict", "--config"])
        .arg(p.path("escadre.yaml"))
        .assert()
        .code(0)
        .stdout("\n  ✓ escadre.yaml is valid (3 agents)\n")
        .stderr(RIGHTS_WARNING);
}

#[test]
fn plans_the_example_offline_before_its_first_apply() {
    let (p, _remote) = repository();
    let expected =
        read(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/examples/github-actions.plan"));
    escadre_in_repository(&p)
        .args(["plan", "--offline"])
        .assert()
        .code(0)
        .stdout(expected)
        .stderr(format!("{NONE_READING}{RIGHTS_WARNING}"));
}

#[test]
fn gives_pull_requests_no_secret_and_applies_only_main() {
    let text = read(&example().join(".github/workflows/escadre.yml"));
    let workflow = parse_yaml(&text).expect("the core's loader reads the workflow");
    let on = &workflow["on"];
    assert!(on.get("pull_request").is_some());
    assert!(on.get("pull_request_target").is_none());
    assert_eq!(on["push"]["branches"], json!(["main"]));
    let inputs = &on["workflow_dispatch"]["inputs"];
    for (input, kind) in [
        ("handover", "boolean"),
        ("force_unlock", "string"),
        ("init_state", "boolean"),
    ] {
        assert_eq!(inputs[input]["type"], kind, "{input}");
    }
    assert_eq!(workflow["permissions"], json!({}));
    assert_eq!(workflow["defaults"]["run"]["shell"], "bash");
    let (plan, apply) = (&workflow["jobs"]["plan"], &workflow["jobs"]["apply"]);
    assert_eq!(
        workflow["jobs"].as_object().unwrap().len(),
        2,
        "plan and apply"
    );
    assert_eq!(
        plan["permissions"],
        json!({ "contents": "read", "pull-requests": "write" })
    );
    assert!(plan.get("environment").is_none());
    let plan_steps = serde_json::to_string(&plan["steps"]).unwrap();
    assert!(
        !plan_steps.contains("secrets.") && !plan_steps.contains("vars."),
        "{plan_steps}"
    );
    assert_eq!(plan["concurrency"]["cancel-in-progress"], true);
    assert_eq!(apply["environment"], "production");
    assert_eq!(apply["permissions"], json!({ "contents": "write" }));
    assert!(apply["if"].as_str().unwrap().contains("refs/heads/main"));
    assert_eq!(
        apply["concurrency"],
        json!({ "group": "escadre-apply", "cancel-in-progress": false })
    );
    for job in [plan, apply] {
        assert!(job["timeout-minutes"].as_u64().is_some_and(|m| m > 0));
    }
    let steps = |job: &Value| job["steps"].as_array().unwrap().clone();
    let checkout = steps(apply)
        .into_iter()
        .find(|s| {
            s["uses"]
                .as_str()
                .is_some_and(|u| u.starts_with("actions/checkout@"))
        })
        .unwrap();
    assert_eq!(checkout["with"]["fetch-depth"], 0);
    // The plan reads the state from origin and the apply pushes it, with the token the checkout
    // keeps by default.
    for job in [plan, apply] {
        for s in steps(job) {
            assert!(s["with"].get("persist-credentials").is_none(), "{s}");
        }
    }
    assert_eq!(
        text.matches("persist-credentials").count(),
        2,
        "a comment above each checkout says why it stays"
    );
    // A run whose plan step was skipped (validate or CODEOWNERS failed) still replaces the last
    // comment, with the no-plan text, so an outdated plan never stays up.
    let comment = steps(plan)
        .into_iter()
        .find(|s| s["name"] == "Comment")
        .unwrap();
    let when = comment["if"].as_str().unwrap();
    assert!(when.starts_with("always() && "), "{when}");
    assert!(!when.contains("steps.plan"), "{when}");
    let runs = |job: &Value| -> Vec<String> {
        steps(job)
            .iter()
            .filter_map(|s| s["run"].as_str().map(String::from))
            .collect()
    };
    for command in [
        "escadre validate --strict",
        "escadre owners --add",
        "escadre plan --offline --json",
    ] {
        assert!(runs(plan).iter().any(|r| r.contains(command)), "{command}");
    }
    let step = steps(apply)
        .into_iter()
        .find(|s| s["name"] == "Apply")
        .unwrap();
    assert!(step["run"].as_str().unwrap().contains("escadre apply"));
    for job in [plan, apply] {
        for s in steps(job) {
            // Only official actions, pinned by commit.
            if let Some(uses) = s["uses"].as_str() {
                let (action, commit) = uses.split_once('@').unwrap();
                assert!(action.starts_with("actions/"), "{uses}");
                assert!(
                    commit.len() == 40
                        && commit
                            .chars()
                            .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
                    "{uses} isn't pinned by commit"
                );
            }
            // Expressions, secrets and inputs reach the shell through `env` only.
            if let Some(run) = s["run"].as_str() {
                assert!(!run.contains("${{"), "{run}");
            }
        }
    }
    let env = step["env"].as_object().unwrap();
    for name in apply_variables() {
        assert!(env.contains_key(&name), "the Apply step's env lacks {name}");
    }
    let readme = read(&example().join("README.md"));
    for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.')) {
        if let Some(name) = word
            .strip_prefix("secrets.")
            .or_else(|| word.strip_prefix("vars."))
        {
            assert!(
                readme.contains(&format!("`{name}`")),
                "{name} isn't in the README's table"
            );
        }
    }
}

/// The workflow installs the Escadre this repository builds, so the example and the crate move
/// together.
#[test]
fn installs_the_escadre_this_crate_builds() {
    let workflow = parse_yaml(&read(&example().join(".github/workflows/escadre.yml"))).unwrap();
    assert_eq!(
        workflow["env"]["ESCADRE_VERSION"],
        env!("CARGO_PKG_VERSION"),
        "the workflow's ESCADRE_VERSION"
    );
}

/// GitHub's Run workflow form labels each input with its description, so the README names each
/// field by the start of its label, never by the input's name.
#[test]
fn names_the_run_workflow_fields_by_their_labels() {
    let text = read(&example().join(".github/workflows/escadre.yml"));
    let workflow = parse_yaml(&text).unwrap();
    let inputs = &workflow["on"]["workflow_dispatch"]["inputs"];
    let readme = read(&example().join("README.md"));
    for (input, label) in [
        ("init_state", "First apply with shared state"),
        ("handover", "I stopped the old gateways"),
        ("force_unlock", "Remove the lock an interrupted run left"),
    ] {
        let description = inputs[input]["description"].as_str().unwrap();
        assert!(description.starts_with(label), "{input}: {description}");
        assert!(readme.contains(&format!("**{label}**")), "{label}");
        let name = input.replace('_', " ");
        assert!(!readme.contains(&format!("**{name}**")), "{name}");
    }
}

/// A ruleset over the state's branches must leave the apply job able to save and lock.
#[test]
fn says_what_a_ruleset_must_still_allow() {
    let sentence =
        "must still let the apply job update `escadre/state` and create and delete `escadre/lock`";
    for readme in [
        read(&repo().join("README.md")),
        read(&example().join("README.md")),
    ] {
        assert!(readme.contains(sentence), "{sentence}");
    }
}

#[test]
fn keeps_codeowners_in_step_with_escadre_owners() {
    let (p, _remote) = repository();
    let out = escadre_in_repository(&p)
        .args(["owners", "--add", "@acme/platform"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let codeowners = read(&example().join(".github/CODEOWNERS"));
    let generated = &codeowners[codeowners.find("# Generated by escadre owners").unwrap()..];
    assert_eq!(String::from_utf8(out.stdout).unwrap(), generated);
}

#[test]
fn keeps_the_example_out_of_init() {
    let p = empty_project();
    p.escadre()
        .args(["init", "--example", "github-actions"])
        .assert()
        .code(1)
        .stdout("")
        .stderr(
            "  ✕ there's no example named \"github-actions\"\n    → available examples: basic\n",
        );
    assert_eq!(
        std::fs::read_dir(p.dir.path()).unwrap().count(),
        0,
        "writes nothing"
    );
}

#[test]
fn keeps_the_readme_teams_section_as_written() {
    let readme = read(&repo().join("README.md"));
    let start = readme.find("\n## Teams\n").expect("a Teams section");
    let end = readme[start + 1..]
        .find("\n## ")
        .map_or(readme.len(), |i| start + 1 + i);
    let teams = &readme[start..end];
    assert!(
        readme[..start].contains("\n## Channels\n"),
        "after Channels"
    );
    for heading in ["### Shared State", "### Pull Requests"] {
        assert!(teams.contains(heading), "{heading}");
    }
    let mut rest = teams;
    let mut blocks = 0;
    while let Some(at) = rest.find("```yaml\n") {
        let block = &rest[at + "```yaml\n".len()..];
        let end = block.find("```").unwrap();
        assert!(parse_yaml(&block[..end]).is_some(), "{}", &block[..end]);
        blocks += 1;
        rest = &block[end..];
    }
    assert_eq!(blocks, 3);
    assert!(teams.contains("npx escadre plan --offline"));
    assert!(teams.contains("[`examples/github-actions`](examples/github-actions)"));
    assert!(readme.contains(
        "| `escadre destroy` | Remove agents |\n| `escadre owners` | Print CODEOWNERS lines for your agents |\n"
    ));
    assert!(readme.contains(
        "There's no server to run and nothing to host. On a team, the state file lives in your git repository, next to your agents."
    ));
    for text in [readme.clone(), read(&example().join("README.md"))] {
        assert!(!text.contains('\u{2014}'), "no em dashes");
    }
}
