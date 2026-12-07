//! The harness every CLI test runs in (M8 spec §13): the read jail, a closed environment with a
//! temp system root, the fake tools on a closed `PATH`, and the `HOME` snapshot.

mod common;

use std::path::{Path, PathBuf};
use std::time::Duration;

use common::{
    Fleet, Project, Snapshot, Tools, empty_project, jail_root_allowed, project_with, system_path,
    temp_dir,
};
use escadre_core::LocalProbe;
use escadre_provider::{Probe, VersionOutput};
use tempfile::TempDir;

/// How long a probe waits for a freshly copied fake tool on a loaded machine (DECISIONS 91 (i)).
const ANSWERS: Duration = Duration::from_secs(60);

/// The variables of §13 that point the six tools at other settings: a CLI test never inherits
/// one, and sets it explicitly when it needs it.
const PROVIDER_VARIABLES: [&str; 13] = [
    "GEMINI_CLI_SYSTEM_SETTINGS_PATH",
    "CURSOR_CONFIG_DIR",
    "XDG_CONFIG_HOME",
    "OPENCODE_CONFIG",
    "OPENCODE_CONFIG_DIR",
    "OPENCODE_CONFIG_CONTENT",
    "OPENCODE_DISABLE_CLAUDE_CODE_PROMPT",
    "PI_CODING_AGENT_DIR",
    "KIMI_CODE_HOME",
    "GROK_HOME",
    "GROK_CONFIG",
    "GROK_CONFIG_PATH",
    "GROK_SANDBOX",
];

/// What `Project::escadre` sets, by name.
const ENVIRONMENT: &str = "ESCADRE_ANTHROPIC_BASE_URL,ESCADRE_SYSTEM_ROOT,ESCADRE_TEST_FS_ROOTS,ESCADRE_TEST_LOOPBACK_ONLY,ESCADRE_TEST_PROBE_TIMEOUT,GITHUB_TOKEN,HOME,NO_COLOR,PATH";

fn executable(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, script).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// A community provider in `sh` rendering `mem:/a/role`. On `inspect`, it appends the request
/// to `@LOG@`, then reads each of `@PATHS@` through `fs/read` and answers with the first error
/// it gets back, if any.
const READER: &str = r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/^{"jsonrpc":"2.0","id":\([0-9]*\),.*/\1/p')
  case "$line" in
    *'"method":"initialize"'*) r='{"name":"reader","protocol":1}' ;;
    *'"method":"inspect"'*)
      printf '%s\n' "$line" >> '@LOG@'
      failed=
      for path in @PATHS@; do
        printf '{"jsonrpc":"2.0","id":1,"method":"fs/read","params":{"path":"%s"}}\n' "$path"
        IFS= read -r reply
        case "$reply" in *'"error"'*) failed=$reply; break ;; esac
      done
      if [ -n "$failed" ]; then
        printf '%s\n' "$failed" | sed "s/\"id\":1,/\"id\":$id,/"
        continue
      fi
      r='{"diagnostics":[]}' ;;
    *'"method":"check"'*) r='{"diagnostics":[]}' ;;
    *'"method":"render"'*) r='{"resources":[{"id":"mem:/a/role","label":"role","content":"Be helpful.\n"}]}' ;;
    *'"method":"read"'*) r='{"content":null}' ;;
    *) printf '{"jsonrpc":"2.0","id":%s,"error":{"code":-32601,"message":"unknown method"}}\n' "$id"; continue ;;
  esac
  printf '{"jsonrpc":"2.0","id":%s,"result":%s}\n' "$id" "$r"
done
"#;

/// The `reader` plugin reading `paths`, in a temp `bin`, and the log of its `inspect` requests.
fn reader(paths: &[&Path]) -> (TempDir, PathBuf) {
    let bin = temp_dir();
    let log = bin.path().join("inspect.log");
    let paths: Vec<String> = paths.iter().map(|p| p.display().to_string()).collect();
    let script = READER
        .replace("@LOG@", &log.display().to_string())
        .replace("@PATHS@", &paths.join(" "));
    executable(&bin.path().join("escadre-provider-reader"), &script);
    (bin, log)
}

const READER_AGENT: &str = "agents:\n  a:\n    provider: reader\n    role: ./reviewer.md\n";

/// `plan` with the `reader` plugin reading `paths`: its exit code and stderr, and how many
/// `inspect` requests it got.
fn plan_reading(p: &Project, paths: &[&Path]) -> (Option<i32>, String, usize) {
    let (bin, log) = reader(paths);
    let out = p
        .escadre()
        .env(
            "PATH",
            format!("{}:{}", bin.path().display(), system_path()),
        )
        .arg("plan")
        .output()
        .unwrap();
    let requests = std::fs::read_to_string(log).unwrap_or_default();
    (
        out.status.code(),
        String::from_utf8(out.stderr).unwrap(),
        requests.lines().count(),
    )
}

fn refused(path: &Path) -> String {
    format!(
        "  ✕ a: can't read {}: it's outside ESCADRE_TEST_FS_ROOTS\n",
        path.display()
    )
}

#[test]
fn fails_a_provider_read_outside_the_project_its_home_and_system_root() {
    // A temp file outside the roots stands in for a real system path, so a broken jail reads
    // nothing of this machine's.
    let p = project_with(READER_AGENT);
    let elsewhere = temp_dir();
    let notes = elsewhere.path().join("notes.md");
    std::fs::write(&notes, "not yours\n").unwrap();
    assert_eq!(plan_reading(&p, &[&notes]), (Some(1), refused(&notes), 1));
}

#[test]
fn fails_a_provider_read_of_another_test_s_dot_file() {
    // Every harness dir is `escadre-…`, so a sibling's files sit below a non-dot entry of the
    // temp dir, out of the walk rules' reach.
    let p = project_with(READER_AGENT);
    let sibling = empty_project();
    let gitconfig = sibling.home.path().join(".gitconfig");
    std::fs::write(&gitconfig, "[user]\n").unwrap();
    assert_eq!(
        plan_reading(&p, &[&gitconfig]),
        (Some(1), refused(&gitconfig), 1)
    );
}

#[test]
fn fails_a_provider_read_through_a_symlink_then_dot_dot() {
    // `~/link` leads to `<elsewhere>/deep/inner`, so `~/link/..` is `<elsewhere>/deep`.
    let p = project_with(READER_AGENT);
    let elsewhere = temp_dir();
    std::fs::create_dir_all(elsewhere.path().join("deep/inner")).unwrap();
    std::fs::write(elsewhere.path().join("deep/secret.md"), "not yours\n").unwrap();
    std::os::unix::fs::symlink(
        elsewhere.path().join("deep/inner"),
        p.home.path().join("link"),
    )
    .unwrap();
    let secret = p.home.path().join("link/../secret.md");
    assert_eq!(plan_reading(&p, &[&secret]), (Some(1), refused(&secret), 1));
}

#[test]
fn allows_a_jail_root_only_apart_from_the_checkout_and_the_home() {
    // Fake paths only: the predicate compares paths and reads nothing.
    let checkout = Path::new("/fakework/escadre");
    let home = Some(Path::new("/fakehome"));
    for root in [
        "/fakehome/x",
        "/fakehome",
        "/fakework/escadre",
        "/fakework/escadre/examples/basic",
        "/",
        "/fakework",
    ] {
        assert!(
            !jail_root_allowed(Path::new(root), checkout, home),
            "{root} is refused"
        );
    }
    for root in ["/faketmp/escadre-1", "/fakehomes", "/fakework/escadre-copy"] {
        assert!(
            jail_root_allowed(Path::new(root), checkout, home),
            "{root} is allowed"
        );
    }
    // Without a home, only the checkout counts.
    assert!(jail_root_allowed(Path::new("/fakehome/x"), checkout, None));
    assert!(!jail_root_allowed(Path::new("/fakework"), checkout, None));
}

#[test]
#[should_panic(expected = "can't be a root of the jail: it's inside the checkout or your home")]
fn refuses_a_root_inside_the_checkout() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/basic");
    empty_project().escadre_with_roots(&[&examples]);
}

#[test]
fn lets_providers_read_the_project_its_home_and_the_system_root() {
    let p = project_with(READER_AGENT);
    let hosts = p.system_path("/etc/hosts");
    std::fs::create_dir_all(hosts.parent().unwrap()).unwrap();
    std::fs::write(&hosts, "127.0.0.1 localhost\n").unwrap();
    std::fs::write(p.home.path().join(".gitconfig"), "[user]\n").unwrap();
    let (bin, log) = reader(&[
        &p.path("reviewer.md"),
        &p.home.path().join(".gitconfig"),
        &hosts,
    ]);
    p.escadre()
        .env(
            "PATH",
            format!("{}:{}", bin.path().display(), system_path()),
        )
        .arg("plan")
        .assert()
        .code(0)
        .stderr("")
        .stdout("\n  + a  reader  create\n\n  1 to create\n");
    let request = std::fs::read_to_string(log).unwrap();
    let root = format!(r#""systemRoot":"{}""#, p.system.path().display());
    assert!(request.contains(&root), "{request}");
}

#[test]
fn gives_hosts_behind_the_fake_ssh_the_same_system_root() {
    let f = Fleet::new(
        "targets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n  a:\n    provider: reader\n    on: ci\n    workspace: ~/a\n    role: ./reviewer.md\n",
    );
    let (bin, log) = reader(&[]);
    f.escadre()
        .env(
            "PATH",
            format!(
                "{}:{}:{}",
                bin.path().display(),
                f.bin_path(),
                system_path()
            ),
        )
        .arg("plan")
        .assert()
        .code(0)
        .stderr("");
    let request = std::fs::read_to_string(log).unwrap();
    let home = format!(r#""home":"{}""#, f.home("ci-1.internal").display());
    let root = format!(r#""systemRoot":"{}""#, f.project.system.path().display());
    assert!(request.contains(&home), "{request}");
    assert!(request.contains(&root), "{request}");
}

/// A `claude-code` agent on `ci-1.internal`, so `plan` starts the fake `ssh`.
const ON_A_HOST: &str = "targets:\n  ci:\n    hosts: [ci-1.internal]\nagents:\n  a:\n    provider: claude-code\n    on: ci\n    workspace: ~/a\n    role: ./reviewer.md\n";

/// The names of the variables the fake `ssh` got, which is everything escadre itself got but
/// API keys (M6 spec §3.6), less those `sh` sets itself, sorted and joined with commas.
fn escadre_variables(f: &Fleet) -> String {
    let names: std::collections::BTreeSet<String> = f
        .ssh_env()
        .into_iter()
        .filter(|name| !["PWD", "OLDPWD", "SHLVL", "_"].contains(&name.as_str()))
        .collect();
    names.into_iter().collect::<Vec<_>>().join(",")
}

#[test]
fn runs_escadre_with_only_the_harness_environment() {
    // Plugins and probes get only `PATH` (and `HOME`), so the fake `ssh`, which escadre starts
    // with its own environment, is what shows that environment.
    let f = Fleet::new(ON_A_HOST);
    f.escadre().arg("plan").assert().code(0);
    let given = escadre_variables(&f);
    assert_eq!(
        given,
        ENVIRONMENT.replace(
            "ESCADRE_SYSTEM_ROOT",
            "ESCADRE_FAKE_SSH_ROOT,ESCADRE_SYSTEM_ROOT"
        )
    );
    for name in PROVIDER_VARIABLES {
        assert!(!given.contains(name), "{name}");
    }
    // A test that needs one of the tools' variables sets it explicitly.
    let f = Fleet::new(ON_A_HOST);
    f.escadre()
        .env("XDG_CONFIG_HOME", f.project.home.path().join(".config"))
        .arg("plan")
        .assert()
        .code(0);
    assert_eq!(escadre_variables(&f), format!("{given},XDG_CONFIG_HOME"));
}

#[test]
fn finds_a_fake_tool_in_home_local_bin_or_elsewhere_on_path() {
    let p = empty_project();
    // Elsewhere on `PATH`: the tools' own `bin`.
    let tools = Tools::new(&["agent"]);
    // Cursor's run-it case: `~/.local/bin/agent`.
    let local = tools.install_local_bin(p.home.path(), "agent");
    assert_eq!(local, p.home.path().join(".local/bin"));
    let first = format!("{}:", local.display());
    let probe = LocalProbe::new(Some(tools.search_path(&first))).with_timeout(ANSWERS);
    let found = probe.which("agent").unwrap().unwrap();
    assert_eq!(Path::new(&found), local.join("agent"));
    assert_eq!(
        probe.version(&found).unwrap(),
        VersionOutput::Line("2026.11.06-1a2b3c4".into())
    );
    let elsewhere = LocalProbe::new(Some(tools.search_path(""))).with_timeout(ANSWERS);
    let found = elsewhere.which("agent").unwrap().unwrap();
    assert_eq!(Path::new(&found), tools.bin.path().join("agent"));
    // A variant applies to the copy in the directory it's set for.
    tools.mode_in(&local, "agent", "as:grok");
    let probe = LocalProbe::new(Some(tools.search_path(&first))).with_timeout(ANSWERS);
    let found = probe.which("agent").unwrap().unwrap();
    assert_eq!(
        probe.version(&found).unwrap(),
        VersionOutput::Line("grok 1.0.77 (50ca579fa996)".into())
    );
    tools.assert_only_version();
    assert_eq!(tools.runs().len(), 2);
}

#[test]
fn runs_escadre_with_home_local_bin_first_on_path() {
    let p = empty_project();
    let tools = Tools::new(&[]);
    tools.install_local_bin(p.home.path(), "claude");
    let before = p.home_snapshot();
    p.escadre_with_local_bin(&tools)
        .arg("init")
        .assert()
        .code(0);
    assert!(
        p.read("escadre.yaml")
            .contains("    provider: claude-code\n")
    );
    let runs: Vec<(String, String)> = tools.runs().into_iter().map(|r| (r.name, r.args)).collect();
    assert_eq!(runs, [("claude".to_string(), "--version".to_string())]);
    tools.assert_only_version();
    assert_eq!(before.changed(&p.home_snapshot()), Vec::<PathBuf>::new());
}

#[test]
#[should_panic(expected = "agent ran with other arguments")]
fn fails_when_a_fake_tool_ran_with_anything_but_version() {
    let tools = Tools::new(&["agent"]);
    let mut command = std::process::Command::new(tools.bin.path().join("agent"));
    command.arg("--help");
    let started = std::time::Instant::now();
    let out = loop {
        match command.output() {
            // Linux may briefly keep a freshly copied executable busy. Retry only before
            // the fake starts; its exit status and the harness assertion must still hold.
            Err(error)
                if error.kind() == std::io::ErrorKind::ExecutableFileBusy
                    && started.elapsed() < Duration::from_secs(5) =>
            {
                std::thread::sleep(Duration::from_millis(10));
            }
            result => break result.unwrap(),
        }
    };
    assert_eq!(out.status.code(), Some(64));
    tools.assert_only_version();
}

/// A home holding settings of its own, and `W` at `~/agents/reviewer`, not there yet.
fn home_tree() -> (TempDir, PathBuf) {
    let home = temp_dir();
    std::fs::write(home.path().join(".gitconfig"), "[user]\n").unwrap();
    std::fs::create_dir_all(home.path().join(".codex")).unwrap();
    std::fs::write(home.path().join(".codex/config.toml"), "model = \"o3\"\n").unwrap();
    std::os::unix::fs::symlink(".gitconfig", home.path().join("gitconfig-link")).unwrap();
    let w = home.path().join("agents/reviewer");
    (home, w)
}

#[test]
fn snapshots_a_home_and_names_every_path_that_changed() {
    let (home, w) = home_tree();
    let before = Snapshot::of(home.path());
    assert_eq!(
        before.changed(&Snapshot::of(home.path())),
        Vec::<PathBuf>::new()
    );
    std::fs::create_dir_all(w.join(".cursor")).unwrap();
    std::fs::write(w.join("AGENTS.md"), "You review pull requests.\n").unwrap();
    std::fs::write(w.join(".cursor/cli.json"), "{}\n").unwrap();
    std::fs::write(home.path().join(".codex/config.toml"), "model = \"o4\"\n").unwrap();
    std::fs::remove_file(home.path().join("gitconfig-link")).unwrap();
    std::os::unix::fs::symlink(".codex", home.path().join("gitconfig-link")).unwrap();
    std::fs::create_dir(home.path().join("empty")).unwrap();
    let after = Snapshot::of(home.path());
    // Directories count only through what they hold.
    assert_eq!(
        before.changed(&after),
        [
            home.path().join(".codex/config.toml"),
            w.join(".cursor/cli.json"),
            w.join("AGENTS.md"),
            home.path().join("gitconfig-link"),
        ]
    );
    // The codex switch tests also allow `~/.codex/config.toml`.
    let config = home.path().join(".codex/config.toml");
    before.assert_changed_only_under(&after, &[&w, &config, &home.path().join("gitconfig-link")]);
    std::fs::remove_dir_all(&w).unwrap();
    let destroyed = Snapshot::of(home.path());
    assert_eq!(
        after.changed(&destroyed),
        [w.join(".cursor/cli.json"), w.join("AGENTS.md")]
    );
    after.assert_changed_only_under(&destroyed, &[&w]);
}

#[test]
#[should_panic(expected = "/.codex/config.toml")]
fn fails_when_a_path_outside_the_allowed_ones_changed() {
    let (home, w) = home_tree();
    let before = Snapshot::of(home.path());
    std::fs::create_dir_all(&w).unwrap();
    std::fs::write(w.join("AGENTS.md"), "You review pull requests.\n").unwrap();
    std::fs::write(home.path().join(".codex/config.toml"), "model = \"o4\"\n").unwrap();
    before.assert_changed_only_under(&Snapshot::of(home.path()), &[&w]);
}

#[test]
fn gives_each_project_its_own_system_root() {
    let (a, b): (Project, Project) = (empty_project(), empty_project());
    assert_ne!(a.system.path(), b.system.path());
    assert_eq!(
        a.system_path("/etc/opencode/opencode.json"),
        a.system.path().join("etc/opencode/opencode.json")
    );
}
