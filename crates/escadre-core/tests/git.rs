//! Running git (M9 spec §7.4, DECISIONS 130 (f), 131 (1)): the fixed options and the allowlisted
//! environment of every call, the `<line>` of a git error, and the version, repository and
//! remote checks G1 to G3.

mod common;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use common::git::{GitFixture, RecordingGit, fake_git, system_git, temp_dir};
use escadre_core::{
    GIT_ENV_ALLOWLIST, GitOutput, GitRunner, RepoInfo, SpawnGit, check_git_version, check_remote,
    git_line, repo_info, sanitize_line,
};
use escadre_provider::{Diagnostic, Error, Result};
use tempfile::TempDir;

/// What §7.4 puts after `-C <config dir>` in every call.
const FIXED: [&str; 20] = [
    "-c",
    "safe.bareRepository=explicit",
    "-c",
    "core.fsmonitor=false",
    "-c",
    "core.hooksPath=/dev/null",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "-c",
    "commit.gpgSign=false",
    "-c",
    "push.gpgSign=false",
    "-c",
    "protocol.version=2",
    "-c",
    "core.checkStat=default",
    "-c",
    "core.trustctime=true",
];

/// What every call adds to the environment, whatever it's handed.
const ADDED: [(&str, &str); 4] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh"),
    ("GIT_PROTOCOL_FROM_USER", "0"),
    ("GIT_NO_LAZY_FETCH", "1"),
];

/// Variables the shell running a fake `git` exports by itself.
const SHELL_OWN: [&str; 4] = ["PWD", "OLDPWD", "SHLVL", "_"];

/// A fake `git` that logs its arguments (one per line), its environment and its stdin, prints
/// `out` on stdout and `err` on stderr, and exits 3. Its `PATH` holds only itself.
struct LoggingGit {
    bin: TempDir,
    log: TempDir,
}

impl LoggingGit {
    fn new() -> LoggingGit {
        let log = temp_dir();
        let l = log.path().display();
        let bin = fake_git(&format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{l}/argv'\n/usr/bin/env > '{l}/env'\n/bin/cat > '{l}/stdin'\nprintf out\nprintf err >&2\nexit 3\n"
        ));
        LoggingGit { bin, log }
    }

    fn path(&self) -> String {
        self.bin.path().to_str().unwrap().into()
    }

    fn logged(&self, name: &str) -> String {
        std::fs::read_to_string(self.log.path().join(name)).unwrap()
    }

    fn argv(&self) -> Vec<String> {
        self.logged("argv").lines().map(str::to_string).collect()
    }

    /// The last call's environment, without the shell's own variables.
    fn env(&self) -> BTreeMap<String, String> {
        self.logged("env")
            .lines()
            .filter_map(|line| line.split_once('='))
            .filter(|(name, _)| !SHELL_OWN.contains(name))
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect()
    }
}

fn env(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// `pairs` plus what every call adds.
fn env_added(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    let mut all = env(pairs);
    all.extend(env(&ADDED));
    all
}

fn diagnostic<T: std::fmt::Debug>(result: Result<T>) -> Diagnostic {
    match result {
        Err(Error::Diagnostic(diagnostic)) => *diagnostic,
        other => panic!("expected a diagnostic, got {other:?}"),
    }
}

fn state_error(code: &str, message: &str, fix: &str) -> Diagnostic {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_path(vec!["state".into()])
}

fn no_git() -> Diagnostic {
    state_error(
        "state/no-git",
        "state.backend is git, but git isn't installed",
        "install git 2.38 or newer",
    )
}

fn git_version_error(found: &str) -> Diagnostic {
    state_error(
        "state/git-version",
        &format!("state.backend git needs git 2.38 or newer (found {found})"),
        "upgrade git",
    )
}

/// A `SpawnGit` over a fake `git` that prints `printed` as its version.
fn printing_version(printed: &str) -> (TempDir, SpawnGit) {
    let bin = fake_git(&format!("#!/bin/sh\necho '{printed}'\n"));
    let git = SpawnGit::new(
        bin.path(),
        env(&[("PATH", bin.path().to_str().unwrap())]),
        Vec::new(),
    );
    (bin, git)
}

#[test]
fn puts_the_fixed_options_before_every_calls_arguments() {
    let fake = LoggingGit::new();
    let dir = temp_dir();
    let git = SpawnGit::new(dir.path(), env(&[("PATH", &fake.path())]), Vec::new());
    let args = [
        "ls-remote",
        "--refs",
        "origin",
        "refs/escadre/state",
        "refs/escadre/lock",
    ];
    git.run(&args, None).unwrap();
    let mut expected = vec!["-C".to_string(), dir.path().to_str().unwrap().to_string()];
    expected.extend(FIXED.iter().chain(&args).map(|a| a.to_string()));
    assert_eq!(fake.argv(), expected);
}

#[test]
fn hands_git_the_environment_minus_secrets_and_the_callers_git_context() {
    let fake = LoggingGit::new();
    let path = fake.path();
    let allowed = [
        ("PATH", path.as_str()),
        ("HOME", "/home/test"),
        ("GIT_CONFIG_GLOBAL", "/home/test/.gitconfig"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("LANG", "C.UTF-8"),
        ("LC_ALL", "C"),
        ("LC_CTYPE", "UTF-8"),
        ("TMPDIR", "/tmp/test"),
        ("SSH_AUTH_SOCK", "/tmp/test/agent.sock"),
        ("GIT_SSH_COMMAND", "ssh -o BatchMode=yes"),
        ("GIT_SSH", "/usr/bin/ssh"),
        ("GIT_ASKPASS", "/bin/false"),
        ("SSH_ASKPASS", "/bin/false"),
        ("GIT_AUTHOR_NAME", "Someone"),
        ("GIT_AUTHOR_EMAIL", "someone@example.com"),
        ("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z"),
        ("GIT_COMMITTER_NAME", "Someone"),
        ("GIT_COMMITTER_EMAIL", "someone@example.com"),
        ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z"),
        ("HTTPS_PROXY", "http://proxy.example.com:3128"),
        ("HTTP_PROXY", "http://proxy.example.com:3128"),
        ("NO_PROXY", "localhost,.example.com"),
        ("http_proxy", "http://proxy.example.com:3128"),
        ("https_proxy", "http://proxy.example.com:3128"),
        ("no_proxy", "localhost,.example.com"),
        ("GIT_SSL_CAINFO", "/etc/test/ca.pem"),
        ("SSL_CERT_FILE", "/etc/test/ca.pem"),
    ];
    let mut given = env(&allowed);
    given.extend(env(&[
        // Outside the allowlist: never handed on, whatever it holds.
        ("KEPT", "kept-value"),
        ("USER", "tester"),
        // An allowlisted name is exact: one that merely starts with it isn't handed on.
        ("HOMEBREW_GITHUB_API_TOKEN", "ghp-canary"),
        ("PATHEXT", ".COM;.EXE"),
        ("LANGUAGE", "fr"),
        ("TMPDIR_SECRET", "tmp-canary"),
        ("GIT_SSH_KEY_PASSPHRASE", "passphrase-canary"),
        ("SSH_ASKPASS_REQUIRE", "force"),
        ("GIT_CONFIG_GLOBAL_X", "/elsewhere/.gitconfig"),
        ("GIT_AUTHOR_TOKEN", "author-canary"),
        ("GIT_COMMITTER_SECRET", "committer-canary"),
        ("HTTPS_PROXY_PASSWORD", "proxy-canary"),
        ("https_proxy_password", "lower-proxy-canary"),
        // `LC_` is the one prefix: a name that only starts with `LC` isn't handed on.
        ("LCOV_TOKEN", "lcov-canary"),
        ("SLACK_BOT_TOKEN", "xoxb-canary"),
        ("PROD_ANTHROPIC_API_KEY", "sk-ant-canary"),
        ("ANTHROPIC_API_KEY", "sk-ant-default"),
        ("ANTHROPIC_AUTH_TOKEN", "token-canary"),
        ("GIT_DIR", "/elsewhere/.git"),
        ("GIT_WORK_TREE", "/elsewhere"),
        ("GIT_INDEX_FILE", "/elsewhere/.git/index"),
        ("GIT_OBJECT_DIRECTORY", "/elsewhere/.git/objects"),
        ("GIT_ALTERNATE_OBJECT_DIRECTORIES", "/elsewhere/objects"),
        ("GIT_COMMON_DIR", "/elsewhere/.git"),
        ("GIT_NAMESPACE", "other"),
        ("GIT_CEILING_DIRECTORIES", "/"),
        ("GIT_PREFIX", "sub/"),
        (
            "GIT_CONFIG_PARAMETERS",
            "'core.hookspath'='/elsewhere/hooks'",
        ),
        ("GIT_CONFIG_COUNT", "2"),
        ("GIT_CONFIG_KEY_0", "core.hooksPath"),
        ("GIT_CONFIG_VALUE_0", "/elsewhere/hooks"),
        ("GIT_CONFIG_KEY_12", "commit.gpgSign"),
        ("GIT_CONFIG_VALUE_12", "true"),
        // Allowlisted by its prefix, but scrubbed: the caller names it as a secret.
        ("LC_BOT_TOKEN", "xoxb-lc-canary"),
        // Replaced by what every call sets.
        ("GIT_TERMINAL_PROMPT", "1"),
        ("GIT_ALLOW_PROTOCOL", "ext:file"),
        ("GIT_PROTOCOL_FROM_USER", "1"),
        ("GIT_NO_LAZY_FETCH", "0"),
    ]));
    let scrub = vec![
        "SLACK_BOT_TOKEN".into(),
        "PROD_ANTHROPIC_API_KEY".into(),
        "LC_BOT_TOKEN".into(),
    ];
    SpawnGit::new(&PathBuf::from("/work"), given, scrub)
        .run(&["version"], None)
        .unwrap();
    assert_eq!(fake.env(), env_added(&allowed));
}

#[test]
fn the_allowlist_names_exactly_what_git_may_get() {
    assert_eq!(
        GIT_ENV_ALLOWLIST,
        [
            "PATH",
            "HOME",
            "LANG",
            "LC_",
            "TMPDIR",
            "SSH_AUTH_SOCK",
            "GIT_SSH_COMMAND",
            "GIT_SSH",
            "GIT_ASKPASS",
            "SSH_ASKPASS",
            "GIT_CONFIG_GLOBAL",
            "GIT_CONFIG_NOSYSTEM",
            "GIT_AUTHOR_NAME",
            "GIT_AUTHOR_EMAIL",
            "GIT_AUTHOR_DATE",
            "GIT_COMMITTER_NAME",
            "GIT_COMMITTER_EMAIL",
            "GIT_COMMITTER_DATE",
            "HTTPS_PROXY",
            "HTTP_PROXY",
            "NO_PROXY",
            "http_proxy",
            "https_proxy",
            "no_proxy",
            "GIT_SSL_CAINFO",
            "SSL_CERT_FILE",
        ]
    );
}

#[test]
fn names_escadre_as_author_and_committer_for_commit_tree_only() {
    let fake = LoggingGit::new();
    let path = fake.path();
    let given = env(&[
        ("PATH", &path),
        ("GIT_AUTHOR_NAME", "Someone Else"),
        ("GIT_COMMITTER_EMAIL", "someone@example.com"),
    ]);
    let git = SpawnGit::new(&PathBuf::from("/work"), given, Vec::new());
    let tree = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    git.run(
        &["commit-tree", tree, "-F", "-"],
        Some(b"escadre lock 3f9a1c07b2de\n"),
    )
    .unwrap();
    assert_eq!(
        fake.env(),
        env_added(&[
            ("PATH", &path),
            ("GIT_AUTHOR_NAME", "escadre"),
            ("GIT_AUTHOR_EMAIL", "escadre@invalid"),
            ("GIT_COMMITTER_NAME", "escadre"),
            ("GIT_COMMITTER_EMAIL", "escadre@invalid"),
        ])
    );
    git.run(&["hash-object", "-w", "--stdin"], Some(b"{}\n"))
        .unwrap();
    assert_eq!(
        fake.env(),
        env_added(&[
            ("PATH", &path),
            ("GIT_AUTHOR_NAME", "Someone Else"),
            ("GIT_COMMITTER_EMAIL", "someone@example.com"),
        ])
    );
}

#[test]
fn feeds_the_input_and_captures_what_git_prints() {
    let fake = LoggingGit::new();
    let git = SpawnGit::new(
        &PathBuf::from("/work"),
        env(&[("PATH", &fake.path())]),
        Vec::new(),
    );
    let input = b"100644 blob 9b20c4d17e55\tstate.json\n";
    let out = git.run(&["mktree"], Some(input)).unwrap();
    assert_eq!(fake.logged("stdin").as_bytes(), input);
    assert_eq!(
        out,
        GitOutput {
            code: 3,
            stdout: b"out".to_vec(),
            stderr: "err".into()
        }
    );
    git.run(&["version"], None).unwrap();
    assert_eq!(fake.logged("stdin"), "");
}

#[test]
fn a_run_a_signal_ends_has_code_minus_one() {
    let bin = fake_git("#!/bin/sh\nkill -9 $$\n");
    let git = SpawnGit::new(
        bin.path(),
        env(&[("PATH", bin.path().to_str().unwrap())]),
        Vec::new(),
    );
    assert_eq!(git.run(&["version"], None).unwrap().code, -1);
}

#[test]
fn real_git_gets_the_fixed_options_over_the_repositorys_config_and_ignores_git_dir() {
    let fixture = GitFixture::new();
    let work = &fixture.work;
    fixture.git(work, &["config", "commit.gpgSign", "true"]);
    fixture.git(work, &["config", "push.gpgSign", "true"]);
    fixture.git(work, &["config", "core.hooksPath", ".githooks"]);
    fixture.git(work, &["config", "gc.auto", "1"]);
    fixture.git(work, &["config", "safe.bareRepository", "all"]);
    let ran = fixture.dir.path().join("fsmonitor-ran");
    let monitor = format!("/usr/bin/touch {}", ran.display());
    fixture.git(work, &["config", "core.fsmonitor", &monitor]);
    let other = fixture.dir.path().join("other");
    fixture.git(fixture.dir.path(), &["init", "-q", "other"]);
    let mut given = fixture.env();
    given.insert(
        "GIT_DIR".into(),
        other.join(".git").to_str().unwrap().into(),
    );
    given.insert("GIT_WORK_TREE".into(), other.to_str().unwrap().into());
    let git = SpawnGit::new(work, given, Vec::new());
    let stdout = |args: &[&str]| {
        let out = git.run(args, None).unwrap();
        assert_eq!(out.code, 0, "git {args:?}: {}", out.stderr);
        String::from_utf8(out.stdout).unwrap()
    };
    assert_eq!(
        stdout(&["rev-parse", "--absolute-git-dir"]),
        format!("{}/.git\n", work.display())
    );
    for (key, value) in [
        ("safe.bareRepository", "explicit"),
        ("core.fsmonitor", "false"),
        ("core.hooksPath", "/dev/null"),
        ("gc.auto", "0"),
        ("maintenance.auto", "false"),
        ("commit.gpgSign", "false"),
        ("push.gpgSign", "false"),
        ("protocol.version", "2"),
    ] {
        assert_eq!(
            stdout(&["config", "--get", key]),
            format!("{value}\n"),
            "{key}"
        );
    }
    stdout(&["status", "--porcelain=v1"]);
    assert!(!ran.exists(), "status ran the repository's fsmonitor");
}

#[test]
fn real_git_never_runs_the_ext_transport_even_when_the_repository_allows_it() {
    let fixture = GitFixture::new();
    fixture.git(&fixture.work, &["config", "protocol.allow", "always"]);
    fixture.git(&fixture.work, &["config", "protocol.ext.allow", "always"]);
    let ran = fixture.dir.path().join("ext-ran");
    let remote = format!("ext::/usr/bin/touch {}", ran.display());
    let out = fixture.spawn().run(&["ls-remote", &remote], None).unwrap();
    assert_ne!(out.code, 0);
    assert!(
        out.stderr.contains("transport 'ext' not allowed"),
        "{}",
        out.stderr
    );
    assert!(!ran.exists(), "the ext transport ran its command");
}

#[test]
fn git_line_takes_the_first_line_that_isnt_a_remote_one() {
    for (stderr, line) in [
        (
            "fatal: not a git repository (or any of the parent directories): .git\n",
            "not a git repository (or any of the parent directories): .git",
        ),
        (
            "remote: no pushes on Fridays\nremote: ask #ops\nerror: failed to push some refs to '/srv/origin.git'\n",
            "failed to push some refs to '/srv/origin.git'",
        ),
        (
            "\n   \nhint: see git help push\nfatal: later\n",
            "hint: see git help push",
        ),
        ("fatal: error: twice\r\n", "error: twice"),
        (
            "remote: no pushes on Fridays\nremote: ask #ops\n",
            "remote: no pushes on Fridays",
        ),
        ("\n\n", ""),
        ("", ""),
    ] {
        assert_eq!(git_line(stderr), line, "{stderr:?}");
    }
}

#[test]
fn git_line_replaces_the_userinfo_of_every_url() {
    for (stderr, line) in [
        (
            "fatal: unable to access 'https://x-access-token:SECRET@example.com/': Could not resolve host\n",
            "unable to access 'https://***@example.com/': Could not resolve host",
        ),
        (
            "fatal: repository 'https://x:secret@host/acme/agents.git/' not found\n",
            "repository 'https://***@host/acme/agents.git/' not found",
        ),
        (
            "fatal: can't reach ssh://git@host:2222/x or https://token@host",
            "can't reach ssh://***@host:2222/x or https://***@host",
        ),
        (
            "remote: see https://ci:hunter2@ci.example.com/run/7\n",
            "remote: see https://***@ci.example.com/run/7",
        ),
        (
            "fatal: unable to access 'https://example.com/@acme/agents/': not found\n",
            "unable to access 'https://example.com/@acme/agents/': not found",
        ),
        (
            "fatal: unable to access 'https://u:p@ss@host/': not found\n",
            "unable to access 'https://***@host/': not found",
        ),
        (
            "fatal: 'git@host:acme/agents.git' does not appear to be a git repository\n",
            "'git@host:acme/agents.git' does not appear to be a git repository",
        ),
    ] {
        let got = git_line(stderr);
        assert_eq!(got, line, "{stderr:?}");
        for secret in ["SECRET", "secret", "hunter2", "token@", "ss@"] {
            assert!(!got.contains(secret), "{got:?} shows {secret}");
        }
    }
}

#[test]
fn checks_that_git_is_2_38_or_newer() {
    let fixture = GitFixture::new();
    check_git_version(&fixture.spawn()).unwrap();
    for (printed, found) in [
        ("git version 2.25.1", Some("2.25.1")),
        ("git version 2.29.9", Some("2.29.9")),
        ("git version 1.31.0", Some("1.31.0")),
        ("git version 2.30.0", Some("2.30.0")),
        ("git version 2.37.9", Some("2.37.9")),
        ("git version 2.38.0", None),
        ("git version 2.39.5 (Apple Git-154)", None),
        ("git version 2.45.1.windows.1", None),
        ("git version 3.0.0", None),
    ] {
        let (_bin, git) = printing_version(printed);
        let result = check_git_version(&git);
        match found {
            None => assert_eq!(result, Ok(()), "{printed}"),
            Some(version) => {
                assert_eq!(diagnostic(result), git_version_error(version), "{printed}")
            }
        }
    }
}

#[test]
fn reads_the_version_word_of_apples_git_and_ignores_the_rest() {
    let (_bin, git) = printing_version("git version 2.50.1 (Apple Git-155)");
    assert_eq!(check_git_version(&git), Ok(()));
    let (_bin, git) = printing_version("git version 2.29.2 (Apple Git-128)");
    assert_eq!(
        diagnostic(check_git_version(&git)),
        git_version_error("2.29.2")
    );
}

#[test]
fn a_git_that_cant_run_or_doesnt_answer_its_version_is_state_no_git() {
    let empty = temp_dir();
    let not_executable = temp_dir();
    std::fs::write(
        not_executable.path().join("git"),
        "#!/bin/sh\necho 'git version 2.51.1'\n",
    )
    .unwrap();
    let garbage = fake_git("#!/bin/sh\necho 'not git'\n");
    let failing = fake_git("#!/bin/sh\necho 'git version 2.51.1'\nexit 1\n");
    let dir = |bin: &TempDir| bin.path().to_str().unwrap().to_string();
    for path in [
        None,
        Some(dir(&empty)),
        Some(format!("relative:{}", dir(&not_executable))),
        Some(dir(&garbage)),
        Some(dir(&failing)),
    ] {
        let given = path
            .iter()
            .map(|p| ("PATH".to_string(), p.clone()))
            .collect();
        let git = SpawnGit::new(empty.path(), given, Vec::new());
        assert_eq!(diagnostic(check_git_version(&git)), no_git(), "{path:?}");
    }
    let missing = SpawnGit::new(empty.path(), BTreeMap::new(), Vec::new());
    assert_eq!(diagnostic(missing.run(&["status"], None)), no_git());
}

#[test]
fn repo_info_gives_the_top_level_the_config_dirs_prefix_and_shallowness() {
    let fixture = GitFixture::new();
    let fleet = fixture.work.join("fleets/us");
    std::fs::create_dir_all(&fleet).unwrap();
    let origin = format!("file://{}", fixture.origin.display());
    fixture.git(
        fixture.dir.path(),
        &["clone", "-q", "--depth", "1", &origin, "shallow"],
    );
    let shallow = fixture.dir.path().canonicalize().unwrap().join("shallow");
    for (dir, expected) in [
        (
            &fixture.work,
            RepoInfo {
                top_level: fixture.work.clone(),
                prefix: String::new(),
                shallow: false,
            },
        ),
        (
            &fleet,
            RepoInfo {
                top_level: fixture.work.clone(),
                prefix: "fleets/us/".into(),
                shallow: false,
            },
        ),
        (
            &shallow,
            RepoInfo {
                top_level: shallow.clone(),
                prefix: String::new(),
                shallow: true,
            },
        ),
    ] {
        let info = repo_info(&fixture.spawn_in(dir), "escadre.yaml");
        assert_eq!(info, Ok(expected), "{}", dir.display());
    }
}

#[test]
fn a_config_outside_a_repository_is_state_not_a_repo() {
    let fixture = GitFixture::new();
    let outside = fixture.home.join("fleet");
    std::fs::create_dir_all(&outside).unwrap();
    let silent = fake_git("#!/bin/sh\nexit 0\n");
    let says_nothing = SpawnGit::new(
        &outside,
        env(&[("PATH", silent.path().to_str().unwrap())]),
        Vec::new(),
    );
    for git in [fixture.spawn_in(&outside), says_nothing] {
        assert_eq!(
            diagnostic(repo_info(&git, "fleet.yaml")),
            state_error(
                "state/not-a-repo",
                "fleet.yaml isn't in a git repository, so its state can't be kept in git",
                "run Escadre from a checkout of your repository, or remove state from fleet.yaml",
            )
        );
    }
}

#[test]
fn an_unknown_remote_name_is_state_unknown_remote() {
    let fixture = GitFixture::new();
    let git = fixture.spawn();
    let info = repo_info(&git, "escadre.yaml").unwrap();
    check_remote(&git, &info, "origin").unwrap();
    assert_eq!(
        diagnostic(check_remote(&git, &info, "upstream")),
        state_error(
            "state/unknown-remote",
            "this repository has no remote named \"upstream\"",
            "add it with git remote add upstream <url>, or set state.remote",
        )
    );
}

#[test]
fn runs_g1_to_g3_with_exactly_their_arguments() {
    let fixture = GitFixture::new();
    let git = RecordingGit::new(fixture.spawn());
    check_git_version(&git).unwrap();
    let info = repo_info(&git, "escadre.yaml").unwrap();
    check_remote(&git, &info, "origin").unwrap();
    // A URL or a path isn't a remote name: nothing to look up.
    for remote in [
        fixture.origin.to_str().unwrap(),
        "../origin.git",
        "https://example.com/acme/agents.git",
        "git@example.com:acme/agents.git",
    ] {
        check_remote(&git, &info, remote).unwrap();
    }
    // Not remote names either: paths inside the checkout, refused without a call.
    for remote in [".origin", "-origin"] {
        assert_eq!(
            diagnostic(check_remote(&git, &info, remote)),
            remote_inside()
        );
    }
    assert_eq!(
        git.calls(),
        [
            vec!["version"],
            vec![
                "rev-parse",
                "--git-dir",
                "--show-toplevel",
                "--show-prefix",
                "--is-shallow-repository"
            ],
            vec!["remote", "get-url", "origin"],
        ]
    );
}

#[test]
fn the_recording_runner_fails_or_pauses_the_chosen_occurrence() {
    let fixture = GitFixture::new();
    let git = RecordingGit::new(fixture.spawn());
    git.fail(&["rev-parse"], 2, 128, "fatal: unable to access\n");
    let work = fixture.work.clone();
    git.pause(&["status"], 1, move || {
        std::fs::write(work.join("new.md"), "").unwrap();
    });
    let head = git.run(&["rev-parse", "HEAD"], None).unwrap();
    assert_eq!(head.code, 0);
    assert_eq!(
        git.run(&["rev-parse", "--show-toplevel"], None).unwrap(),
        GitOutput {
            code: 128,
            stdout: Vec::new(),
            stderr: "fatal: unable to access\n".into()
        }
    );
    assert_eq!(git.run(&["rev-parse", "HEAD"], None).unwrap(), head);
    // The callback ran before `status`, which sees its file.
    let status = git.run(&["status", "--porcelain"], None).unwrap();
    assert_eq!(String::from_utf8(status.stdout).unwrap(), "?? new.md\n");
    assert_eq!(
        git.calls(),
        [
            vec!["rev-parse", "HEAD"],
            vec!["rev-parse", "--show-toplevel"],
            vec!["rev-parse", "HEAD"],
            vec!["status", "--porcelain"],
        ]
    );
}

/// Commits, in `fixture.work`, a folder `fleet/` that looks like a git dir (`HEAD`, `config`,
/// `objects/`, `refs/`) beside an `escadre.yaml`, as a pull request can (M9 Task 9 review I-1).
/// Its `config` makes `fleet/` a work tree and points `core.fsmonitor`, `uploadpack` and
/// `receivepack` at commands that create a file in `markers`. Returns the `fleet` dir.
fn commit_a_fake_git_dir(fixture: &GitFixture, markers: &Path) -> PathBuf {
    let fleet = fixture.work.join("fleet");
    for dir in ["objects", "refs/heads"] {
        std::fs::create_dir_all(fleet.join(dir)).unwrap();
        std::fs::write(fleet.join(dir).join(".keep"), "").unwrap();
    }
    std::fs::write(fleet.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(fleet.join("escadre.yaml"), "agents: {}\n").unwrap();
    let touch = |name: &str| format!("/usr/bin/touch {}", markers.join(name).display());
    std::fs::write(
        fleet.join("config"),
        format!(
            "[core]\n\trepositoryformatversion = 0\n\tbare = false\n\tworktree = {}\n\tfsmonitor = {}\n[remote \"origin\"]\n\turl = {}\n\tuploadpack = {}\n\treceivepack = {}\n",
            fleet.display(),
            touch("fsmonitor"),
            fixture.origin.display(),
            touch("uploadpack"),
            touch("receivepack"),
        ),
    )
    .unwrap();
    fixture.commit(&fixture.work, "Add a fleet");
    fleet
}

/// Every G call of §7.4, with the arguments Escadre gives it, and its input.
fn every_g_call(oid: &str) -> Vec<(Vec<String>, Option<Vec<u8>>)> {
    let empty_tree = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
    let empty_blob = "e69de29bb2d1d6434b8b29ae775ad8c2e48c5391";
    let (state, lock) = ("refs/escadre/state", "refs/escadre/lock");
    let calls: Vec<(String, Option<String>)> = vec![
        ("version".into(), None),
        (
            "rev-parse --git-dir --show-toplevel --show-prefix --is-shallow-repository".into(),
            None,
        ),
        ("remote get-url origin".into(), None),
        (format!("ls-remote --refs origin {state} {lock}"), None),
        (format!("cat-file -e {oid}^{{commit}}"), None),
        (
            format!(
                "fetch --no-tags --no-write-fetch-head --no-recurse-submodules --quiet origin {oid}"
            ),
            None,
        ),
        (format!("cat-file commit {oid}"), None),
        (format!("cat-file blob {oid}:state.json"), None),
        ("hash-object -w --stdin".into(), Some("{}\n".into())),
        (
            "mktree".into(),
            Some(format!("100644 blob {empty_blob}\tstate.json\n")),
        ),
        (
            format!("commit-tree {empty_tree} -F -"),
            Some("escadre state\n".into()),
        ),
        (
            format!("push --porcelain --force-with-lease={lock}: origin {oid}:{lock}"),
            None,
        ),
        (
            format!("push --porcelain --force-with-lease={state}: origin {oid}:{state}"),
            None,
        ),
        (
            format!("push --porcelain --force-with-lease={lock}:{oid} origin :{lock}"),
            None,
        ),
        (
            "status --porcelain=v1 -z --untracked-files=all --ignored=matching -- escadre.yaml"
                .into(),
            None,
        ),
        ("symbolic-ref -q HEAD".into(), None),
        ("rev-parse --verify HEAD^{commit}".into(), None),
        (format!("merge-base --is-ancestor {oid} HEAD"), None),
    ];
    calls
        .into_iter()
        .map(|(args, input)| {
            (
                args.split(' ').map(str::to_string).collect(),
                input.map(String::into_bytes),
            )
        })
        .collect()
}

#[test]
fn real_git_never_trusts_a_committed_folder_that_looks_like_a_git_dir() {
    let fixture = GitFixture::new();
    let markers = fixture.dir.path().join("markers");
    std::fs::create_dir_all(&markers).unwrap();
    let fleet = commit_a_fake_git_dir(&fixture, &markers);
    let oid = fixture.git(&fixture.work, &["rev-parse", "HEAD"]);
    let git = fixture.spawn_in(&fleet);
    for (args, input) in every_g_call(oid.trim_end()) {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        git.run(&args, input.as_deref()).unwrap();
        let ran: Vec<_> = std::fs::read_dir(&markers)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert!(ran.is_empty(), "git {args:?} ran the folder's {ran:?}");
    }
    assert_eq!(
        diagnostic(repo_info(&git, "escadre.yaml")),
        not_a_repo("escadre.yaml")
    );
}

fn not_a_repo(config_file: &str) -> Diagnostic {
    state_error(
        "state/not-a-repo",
        &format!("{config_file} isn't in a git repository, so its state can't be kept in git"),
        &format!(
            "run Escadre from a checkout of your repository, or remove state from {config_file}"
        ),
    )
}

/// The system's git run in `dir` with the fixture's environment plus `extra`, without any of
/// Escadre's options: what a git older than 2.38, which ignores `safe.bareRepository`, finds.
struct PlainGit {
    dir: PathBuf,
    env: BTreeMap<String, String>,
}

impl PlainGit {
    fn new(fixture: &GitFixture, dir: &Path, extra: &[(&str, &Path)]) -> PlainGit {
        let mut env = fixture.env();
        for (name, value) in extra {
            env.insert(name.to_string(), value.to_str().unwrap().into());
        }
        PlainGit {
            dir: dir.to_path_buf(),
            env,
        }
    }
}

impl GitRunner for PlainGit {
    fn run(&self, args: &[&str], _input: Option<&[u8]>) -> Result<GitOutput> {
        let out = Command::new(system_git())
            .arg("-C")
            .arg(&self.dir)
            .args(args)
            .env_clear()
            .envs(&self.env)
            .output()
            .unwrap();
        Ok(GitOutput {
            code: out.status.code().unwrap_or(-1),
            stdout: out.stdout,
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        })
    }
}

#[test]
fn repo_info_accepts_a_linked_worktree() {
    let fixture = GitFixture::new();
    let root = fixture.dir.path().canonicalize().unwrap();
    let linked = root.join("linked");
    fixture.git(
        &fixture.work,
        &["worktree", "add", "-q", linked.to_str().unwrap()],
    );
    let sub = linked.join("fleets/us");
    std::fs::create_dir_all(&sub).unwrap();
    for (dir, prefix) in [(&linked, ""), (&sub, "fleets/us/")] {
        let expected = RepoInfo {
            top_level: linked.clone(),
            prefix: prefix.into(),
            shallow: false,
        };
        assert_eq!(
            repo_info(&fixture.spawn_in(dir), "escadre.yaml"),
            Ok(expected.clone()),
            "{}",
            dir.display()
        );
        assert_eq!(
            repo_info(&PlainGit::new(&fixture, dir, &[]), "escadre.yaml"),
            Ok(expected),
            "{}",
            dir.display()
        );
    }
}

#[test]
fn repo_info_refuses_a_git_dir_that_isnt_the_work_trees_own() {
    let fixture = GitFixture::new();
    let root = fixture.dir.path().canonicalize().unwrap();
    let markers = root.join("markers");
    std::fs::create_dir_all(&markers).unwrap();
    let fleet = commit_a_fake_git_dir(&fixture, &markers);
    let linked = root.join("linked");
    let other = root.join("other");
    for worktree in [&linked, &other] {
        fixture.git(
            &fixture.work,
            &["worktree", "add", "-q", worktree.to_str().unwrap()],
        );
    }
    let others_git_dir = fixture.work.join(".git/worktrees/other");
    // A `.git` file that points outside `<common dir>/worktrees/`.
    let separate = root.join("separate");
    let separate_git = root.join("separate.git");
    fixture.git(
        &root,
        &[
            "init",
            "-q",
            "--separate-git-dir",
            separate_git.to_str().unwrap(),
            separate.to_str().unwrap(),
        ],
    );
    for (label, git) in [
        ("the folder itself", PlainGit::new(&fixture, &fleet, &[])),
        (
            "the folder, for the work tree's top level",
            PlainGit::new(
                &fixture,
                &fixture.work,
                &[("GIT_DIR", &fleet), ("GIT_WORK_TREE", &fixture.work)],
            ),
        ),
        (
            "the folder, for a linked worktree",
            PlainGit::new(
                &fixture,
                &linked,
                &[("GIT_DIR", &fleet), ("GIT_WORK_TREE", &linked)],
            ),
        ),
        (
            "another linked worktree's git dir",
            PlainGit::new(
                &fixture,
                &linked,
                &[("GIT_DIR", &others_git_dir), ("GIT_WORK_TREE", &linked)],
            ),
        ),
        (
            "a separate git dir",
            PlainGit::new(&fixture, &separate, &[]),
        ),
    ] {
        assert_eq!(
            diagnostic(repo_info(&git, "escadre.yaml")),
            not_a_repo("escadre.yaml"),
            "{label}"
        );
    }
    assert_eq!(
        diagnostic(repo_info(&fixture.spawn_in(&separate), "escadre.yaml")),
        not_a_repo("escadre.yaml")
    );
}

#[test]
fn sanitize_line_strips_control_characters_and_caps_the_length() {
    for (line, clean) in [
        ("plain text stays", "plain text stays".to_string()),
        (
            "\u{1b}[31mred\u{1b}[0m and\r back\t tab\u{7}bell",
            "[31mred[0m and back tabbell".to_string(),
        ),
        (
            "c1\u{9b}2J and \u{85}next \u{7f}del",
            "c12J and next del".to_string(),
        ),
        ("nul\0byte", "nulbyte".to_string()),
        ("ünïcödé stays", "ünïcödé stays".to_string()),
        // Format characters (category Cf) can reorder or hide text in a log or a comment.
        (
            "bidi \u{202a}a\u{202b}b\u{202c}c\u{202d}d\u{202e}e isolates \u{2066}f\u{2067}g\u{2068}h\u{2069}i",
            "bidi abcde isolates fghi".to_string(),
        ),
        (
            "zero\u{200b}width\u{200c}non\u{200d}joiner\u{200e}marks\u{200f} bom\u{feff} wj\u{2060} shy\u{ad} tag\u{e0041}\u{e007f} arabic\u{61c}\u{600}",
            "zerowidthnonjoinermarks bom wj shy tag arabic".to_string(),
        ),
        // So can the other default-ignorable code points, line and paragraph separators and
        // private use (DECISIONS 142 (a)).
        (
            "cgj\u{34f} hangul\u{115f}\u{1160}\u{3164}\u{ffa0} khmer\u{17b4}\u{17b5} mongolian\u{180b}\u{180f} vs\u{fe00}\u{fe0f}\u{e0100}\u{e01ef} tags\u{e0000}\u{e0fff} music\u{1d173} short\u{1bca0} spare\u{fff0}\u{fff8} invisible\u{2065} lines\u{2028}\u{2029} private\u{e000}\u{f8ff}\u{f0000}\u{ffffd}\u{100000}\u{10fffd}",
            "cgj hangul khmer mongolian vs tags music short spare invisible lines private"
                .to_string(),
        ),
        (
            "kept \u{2027}\u{202f}\u{3163}\u{ffa1}\u{f900}\u{ffef}\u{fffc}\u{1d172}",
            "kept \u{2027}\u{202f}\u{3163}\u{ffa1}\u{f900}\u{ffef}\u{fffc}\u{1d172}".to_string(),
        ),
        ("✓ café, 日本語 stay", "✓ café, 日本語 stay".to_string()),
        (&"x".repeat(200), "x".repeat(200)),
        (&"é".repeat(250), "é".repeat(200)),
        (&format!("\u{1b}{}", "y".repeat(205)), "y".repeat(200)),
    ] {
        assert_eq!(sanitize_line(line), clean, "{line:?}");
    }
}

#[test]
fn git_line_is_sanitized_and_controls_cant_hide_a_userinfo() {
    assert_eq!(
        git_line("fatal: \u{1b}]0;owned\u{7}unable to access 'https://u:SECRET\r@host/'\n"),
        "]0;ownedunable to access 'https://***@host/'"
    );
    assert_eq!(
        git_line("fatal: unable to access 'https://u:SECRET\u{200b}\u{202e}@host/'\n"),
        "unable to access 'https://***@host/'"
    );
    let long = format!("fatal: {}\n", "z".repeat(300));
    assert_eq!(git_line(&long), "z".repeat(200));
    // The cap can't cut a userinfo off its `@` and so show it.
    let near_the_cap = format!(
        "fatal: {} https://u:SECRETSECRETSECRET@host/\n",
        "a".repeat(180)
    );
    assert_eq!(
        git_line(&near_the_cap),
        format!("{} https://***@host/", "a".repeat(180))
    );
    assert_eq!(
        git_line(&format!("remote: \u{1b}[2J{}\n", "w".repeat(300))),
        format!("remote: [2J{}", "w".repeat(189))
    );
}

#[test]
fn git_runs_in_a_new_session_without_a_controlling_terminal() {
    let log = temp_dir();
    let l = log.path().display();
    let bin = fake_git(&format!(
        "#!/bin/sh\n/bin/ps -o stat= -p $$ > '{l}/stat'\nif (: < /dev/tty) 2>/dev/null; then echo yes; else echo no; fi > '{l}/tty'\n"
    ));
    let git = SpawnGit::new(
        bin.path(),
        env(&[("PATH", bin.path().to_str().unwrap())]),
        Vec::new(),
    );
    assert_eq!(git.run(&["version"], None).unwrap().code, 0);
    let stat = std::fs::read_to_string(log.path().join("stat")).unwrap();
    assert!(stat.contains('s'), "git isn't a session leader: {stat:?}");
    let tty = std::fs::read_to_string(log.path().join("tty")).unwrap();
    assert_eq!(tty, "no\n", "git could open /dev/tty");
}

/// Makes `dir` a bare repository written as plain files, as a pull request can commit one, whose
/// `pre-receive`, `update`, `reference-transaction`, `post-receive` and `post-update` hooks and
/// `core.alternateRefsCommand` each create a file of that name in `markers` (M9 Task 9 fix
/// review I-1).
fn hooked_bare_repo(dir: &Path, markers: &Path, alternate: &Path) {
    for sub in ["objects/info", "refs/heads", "refs/tags"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
        std::fs::write(dir.join(sub).join(".keep"), "").unwrap();
    }
    std::fs::write(dir.join("HEAD"), "ref: refs/heads/main\n").unwrap();
    let touch = |name: &str| format!("/usr/bin/touch {}", markers.join(name).display());
    std::fs::write(
        dir.join("config"),
        format!(
            "[core]\n\trepositoryformatversion = 0\n\tbare = true\n\talternateRefsCommand = {}\n",
            touch("alternate-refs"),
        ),
    )
    .unwrap();
    std::fs::write(
        dir.join("objects/info/alternates"),
        format!("{}\n", alternate.join("objects").display()),
    )
    .unwrap();
    std::fs::create_dir_all(dir.join("hooks")).unwrap();
    for hook in REMOTE_HOOKS {
        let script = dir.join("hooks").join(hook);
        std::fs::write(&script, format!("#!/bin/sh\n{}\n", touch(hook))).unwrap();
        let mut mode = std::fs::metadata(&script).unwrap().permissions();
        std::os::unix::fs::PermissionsExt::set_mode(&mut mode, 0o755);
        std::fs::set_permissions(&script, mode).unwrap();
    }
}

const REMOTE_HOOKS: [&str; 5] = [
    "pre-receive",
    "update",
    "reference-transaction",
    "post-receive",
    "post-update",
];

fn markers_in(dir: &Path) -> Vec<String> {
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    found.sort();
    found
}

/// What a store does with `remote`: G1 to G3, which stop at the first error, then every later G
/// call of §7.4 with `remote` in place of `origin` (the lock, save and unlock pushes included).
fn run_like_a_store(git: &SpawnGit, remote: &str) -> Result<()> {
    check_git_version(git)?;
    let info = repo_info(git, "escadre.yaml")?;
    check_remote(git, &info, remote)?;
    let oid = git.run(&["rev-parse", "HEAD"], None)?.stdout;
    let oid = String::from_utf8(oid).unwrap();
    for (args, input) in every_g_call(oid.trim_end()).into_iter().skip(3) {
        let args: Vec<&str> = args
            .iter()
            .map(|arg| if arg == "origin" { remote } else { arg })
            .collect();
        git.run(&args, input.as_deref())?;
    }
    Ok(())
}

fn remote_inside() -> Diagnostic {
    state_error(
        "state/bad-remote",
        "state.remote is inside your checkout, so a pull request could change the hooks git runs when it pushes there",
        "keep that repository outside your checkout, or use a remote name like origin",
    )
}

#[test]
fn a_state_remote_committed_in_the_checkout_is_refused_before_its_hooks_can_run() {
    let fixture = GitFixture::new();
    let root = fixture.dir.path().canonicalize().unwrap();
    let (markers, outside_markers) = (root.join("markers"), root.join("outside-markers"));
    std::fs::create_dir_all(&markers).unwrap();
    std::fs::create_dir_all(&outside_markers).unwrap();
    let evil = fixture.work.join("evil.git");
    hooked_bare_repo(&evil, &markers, &fixture.origin);
    fixture.commit(&fixture.work, "Add a fixture repository");
    let git = fixture.spawn();
    for remote in [
        "./evil.git".to_string(),
        format!("file://{}", evil.display()),
    ] {
        assert_eq!(
            diagnostic(run_like_a_store(&git, &remote)),
            remote_inside(),
            "{remote}"
        );
        assert_eq!(markers_in(&markers), Vec::<String>::new(), "{remote}");
    }
    // The same repository outside the checkout belongs to whoever runs Escadre: it keeps working,
    // hooks included (§13's tests rely on them).
    let outside = root.join("outside.git");
    hooked_bare_repo(&outside, &outside_markers, &fixture.origin);
    run_like_a_store(&git, outside.to_str().unwrap()).unwrap();
    let mut ran: Vec<String> = REMOTE_HOOKS.iter().map(|hook| hook.to_string()).collect();
    ran.push("alternate-refs".into());
    ran.sort();
    assert_eq!(markers_in(&outside_markers), ran);
    assert_eq!(markers_in(&markers), Vec::<String>::new());
}

#[test]
fn a_local_state_remote_is_judged_by_where_it_really_is() {
    let fixture = GitFixture::new();
    let root = fixture.dir.path().canonicalize().unwrap();
    let (work, outside) = (fixture.work.clone(), root.join("outside.git"));
    fixture.git(&root, &["init", "-q", "--bare", outside.to_str().unwrap()]);
    fixture.git(&work, &["init", "-q", "--bare", "evil.git"]);
    // A link inside the checkout to a repository outside it, one outside to a repository inside
    // it, and a second name for the checkout.
    std::os::unix::fs::symlink(&outside, work.join("link.git")).unwrap();
    std::os::unix::fs::symlink(work.join("evil.git"), root.join("back.git")).unwrap();
    std::os::unix::fs::symlink(&work, root.join("alias")).unwrap();
    let fleet = work.join("fleets/us");
    std::fs::create_dir_all(&fleet).unwrap();
    let git = RecordingGit::new(fixture.spawn_in(&fleet));
    let info = repo_info(&git, "escadre.yaml").unwrap();
    let (w, r) = (work.display(), root.display());
    let encoded = work.to_str().unwrap()[1..].replace('/', "%2F");
    let refused = [
        "../../evil.git".to_string(),
        "../../../work/evil.git".into(),
        "../../../back.git".into(),
        format!("{r}/alias/evil.git"),
        format!("{r}/back.git"),
        format!("file://{r}/back.git"),
        format!("file://localhost{w}/evil.git"),
        format!("file://{w}/%65vil.git"),
        format!("file://host%2F{encoded}/evil.git"),
        // Not there yet: judged by the nearest folder that is.
        "./not-yet/state.git".into(),
        "../../missing/../evil.git".into(),
        format!("file://{w}/not-yet.git"),
        format!("FILE://{w}/evil.git"),
        "./odd:name.git".into(),
        ".".into(),
        "../../.git".into(),
        w.to_string(),
    ];
    for remote in &refused {
        assert_eq!(
            diagnostic(check_remote(&git, &info, remote)),
            remote_inside(),
            "{remote}"
        );
    }
    let accepted = [
        "../../link.git".to_string(),
        "../../../outside.git".into(),
        outside.to_str().unwrap().into(),
        format!("file://{r}/outside.git"),
        format!("file://{w}/link.git"),
        format!("file://localhost{r}/outside.git"),
        "../../../not-yet/state.git".into(),
        "../../missing/../../outside.git".into(),
        "https://example.com/acme/agents.git".into(),
        format!("ssh://example.com{w}/evil.git"),
        "git@example.com:evil.git".into(),
    ];
    for remote in &accepted {
        check_remote(&git, &info, remote).unwrap_or_else(|e| panic!("{remote}: {e:?}"));
    }
    // The top level counts by where it really is too.
    let through_alias = RepoInfo {
        top_level: root.join("alias"),
        prefix: String::new(),
        shallow: false,
    };
    assert_eq!(
        diagnostic(check_remote(&git, &through_alias, &format!("{w}/evil.git"))),
        remote_inside()
    );
    // Judging a path runs no git.
    assert_eq!(git.calls().len(), 1);
}

fn remote_with_a_tilde() -> Diagnostic {
    state_error(
        "state/bad-remote",
        "state.remote starts with ~, and git expands that to a folder Escadre can't check",
        "write the full path, or use a remote name like origin",
    )
}

#[test]
fn a_state_remote_starting_with_a_tilde_is_refused_before_git_expands_it() {
    let fixture = GitFixture::new();
    let root = fixture.dir.path().canonicalize().unwrap();
    let markers = root.join("markers");
    std::fs::create_dir_all(&markers).unwrap();
    let evil = fixture.work.join("evil.git");
    hooked_bare_repo(&evil, &markers, &fixture.origin);
    fixture.commit(&fixture.work, "Add a fixture repository");
    // Taken by name, `~/..` climbs out of the checkout, but git reads `~` as HOME, climbs from
    // there to `/` and lands on the committed repository (M9 Task 9 fix round 2 review C-1).
    let depth = fixture.home.components().count() - 1;
    let climb = format!("~/{}{}", "../".repeat(depth), &evil.to_str().unwrap()[1..]);
    let git = fixture.spawn();
    assert_eq!(
        diagnostic(run_like_a_store(&git, &climb)),
        remote_with_a_tilde(),
        "{climb}"
    );
    assert_eq!(markers_in(&markers), Vec::<String>::new());
    let git = RecordingGit::new(fixture.spawn());
    let info = repo_info(&git, "escadre.yaml").unwrap();
    for remote in ["~", "~/", "~/state.git", "~user/state.git", "~user"] {
        assert_eq!(
            diagnostic(check_remote(&git, &info, remote)),
            remote_with_a_tilde(),
            "{remote}"
        );
    }
    // git expands `~` only at the start of a path, never in a `file://` URL.
    let r = root.display();
    for remote in [
        format!("{r}/~tilde.git"),
        format!("file://~{r}/outside.git"),
        format!("file://{r}/~/outside.git"),
        "~host:state.git".into(),
    ] {
        check_remote(&git, &info, &remote).unwrap_or_else(|e| panic!("{remote}: {e:?}"));
    }
    assert_eq!(git.calls().len(), 1);
}
