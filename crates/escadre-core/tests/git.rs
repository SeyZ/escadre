//! Running git (M9 spec §7.4, DECISIONS 130 (f), 131 (1)): the fixed options and the allowlisted
//! environment of every call, the `<line>` of a git error, and the version, repository and
//! remote checks G1 to G3.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use common::git::{GitFixture, RecordingGit, fake_git, temp_dir};
use escadre_core::{
    GIT_ENV_ALLOWLIST, GitOutput, GitRunner, RepoInfo, SpawnGit, check_git_version, check_remote,
    git_line, repo_info,
};
use escadre_provider::{Diagnostic, Error, Result};
use tempfile::TempDir;

/// What §7.4 puts after `-C <config dir>` in every call.
const FIXED: [&str; 12] = [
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
];

/// What every call adds to the environment, whatever it's handed.
const ADDED: [(&str, &str); 3] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh"),
    ("GIT_PROTOCOL_FROM_USER", "0"),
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
        "install git 2.30 or newer",
    )
}

fn git_version_error(found: &str) -> Diagnostic {
    state_error(
        "state/git-version",
        &format!("state.backend git needs git 2.30 or newer (found {found})"),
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
        ("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z"),
        ("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z"),
    ];
    let mut given = env(&allowed);
    given.extend(env(&[
        // Outside the allowlist: never handed on, whatever it holds.
        ("KEPT", "kept-value"),
        ("USER", "tester"),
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
            "GIT_AUTHOR_",
            "GIT_COMMITTER_",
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
            "fatal: 'git@host:acme/agents.git' does not appear to be a git repository\n",
            "'git@host:acme/agents.git' does not appear to be a git repository",
        ),
    ] {
        let got = git_line(stderr);
        assert_eq!(got, line, "{stderr:?}");
        for secret in ["SECRET", "secret", "hunter2", "token@"] {
            assert!(!got.contains(secret), "{got:?} shows {secret}");
        }
    }
}

#[test]
fn checks_that_git_is_2_30_or_newer() {
    let fixture = GitFixture::new();
    check_git_version(&fixture.spawn()).unwrap();
    for (printed, found) in [
        ("git version 2.25.1", Some("2.25.1")),
        ("git version 2.29.9", Some("2.29.9")),
        ("git version 1.31.0", Some("1.31.0")),
        ("git version 2.30.0", None),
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
    check_remote(&git, "origin").unwrap();
    assert_eq!(
        diagnostic(check_remote(&git, "upstream")),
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
    repo_info(&git, "escadre.yaml").unwrap();
    check_remote(&git, "origin").unwrap();
    // A URL or a path isn't a remote name: nothing to look up.
    for remote in [
        fixture.origin.to_str().unwrap(),
        "../origin.git",
        "https://example.com/acme/agents.git",
        "git@example.com:acme/agents.git",
        ".origin",
        "-origin",
    ] {
        check_remote(&git, remote).unwrap();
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
