//! The local probe against the fake tool (M7 spec §3.1, §13): only `--version`, in an empty home,
//! without the environment, killed when it doesn't answer, and never from the current directory.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use escadre_core::{Host, HostPool, Hosts, LocalFs, LocalProbe, SshOutput};
use escadre_provider::{Probe, ProviderContext, VersionOutput};
use tempfile::TempDir;

/// How long a probe that must get an answer waits: long enough for a freshly copied fake to
/// answer on a loaded machine (DECISIONS 91 (i)). The 5 second deadline itself is pinned by
/// `kills_a_tool_that_doesnt_answer_within_five_seconds`.
const ANSWERS: Duration = Duration::from_secs(60);

/// A temp `bin` holding copies of the fake tool, and the log every copy appends to.
struct Tools {
    bin: TempDir,
    log: PathBuf,
    _log_dir: TempDir,
}

impl Tools {
    fn new(names: &[&str]) -> Tools {
        let bin = TempDir::new().unwrap();
        let log_dir = TempDir::new().unwrap();
        let log = log_dir.path().join("tools.log");
        for name in names {
            // Keep writable executable descriptors out of the multithreaded test process:
            // another test's fork could inherit one and cause ETXTBSY before its exec.
            assert!(
                Command::new("/bin/cp")
                    .env_clear()
                    .arg(env!("CARGO_BIN_EXE_escadre-fake-tool"))
                    .arg(bin.path().join(name))
                    .status()
                    .unwrap()
                    .success()
            );
        }
        std::fs::write(
            bin.path().join("fake-tool.log-path"),
            log.to_string_lossy().as_bytes(),
        )
        .unwrap();
        Tools {
            bin,
            log,
            _log_dir: log_dir,
        }
    }

    fn mode(&self, name: &str, mode: &str) {
        std::fs::write(self.bin.path().join(format!("{name}.mode")), mode).unwrap();
    }

    fn path(&self, name: &str) -> String {
        self.bin.path().join(name).to_string_lossy().into_owned()
    }

    /// The process id of the helper `name` started (`group` and `escape` modes).
    fn helper(&self, name: &str) -> String {
        std::fs::read_to_string(self.bin.path().join(format!("{name}.helper")))
            .unwrap()
            .trim()
            .to_string()
    }

    /// `PATH` with `bin` first, then `/usr/bin:/bin`.
    fn search_path(&self, before: &str) -> std::ffi::OsString {
        format!("{before}{}:/usr/bin:/bin", self.bin.path().display()).into()
    }

    /// Each run: (name, arguments, current directory, variable names, pid).
    fn runs(&self) -> Vec<(String, String, String, String, String)> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let f: Vec<&str> = line.split('\t').collect();
                (
                    f[0].into(),
                    f[1].into(),
                    f[2].into(),
                    f[3].into(),
                    f[4].into(),
                )
            })
            .collect()
    }

    /// Every run was `<name> --version` from a directory that's gone, with only `HOME` and `PATH`.
    fn assert_only_version(&self) {
        let runs = self.runs();
        assert!(!runs.is_empty());
        for (name, args, cwd, vars, _) in runs {
            assert_eq!(args, "--version", "{name} ran with other arguments");
            assert!(
                !Path::new(&cwd).exists(),
                "{name} ran in {cwd}, which still exists"
            );
            assert_eq!(vars, "HOME,PATH", "{name} saw more than HOME and PATH");
        }
    }
}

fn running(pid: &str) -> bool {
    std::process::Command::new("ps")
        .args(["-p", pid, "-o", "pid="])
        .output()
        .unwrap()
        .status
        .success()
}

/// Whether `pid` is gone within 2 seconds (a killed helper waits a moment to be reaped).
fn ends_soon(pid: &str) -> bool {
    let started = Instant::now();
    while running(pid) {
        if started.elapsed() > Duration::from_secs(2) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Kills `pid`, so a test leaves nothing behind even when it fails.
fn kill(pid: &str) {
    let _ = Command::new("/bin/kill").args(["-KILL", pid]).status();
}

/// Runs the ignored test `name` in a new process of this test binary, set up by `setup`, with
/// its stdin a pipe held open until it ends, and asserts that it ran and passed.
fn rerun(name: &str, setup: impl FnOnce(&mut Command)) {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", name, "--ignored", "--nocapture"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    setup(&mut command);
    let mut child = command.spawn().unwrap();
    let stdin = child.stdin.take();
    let out = child.wait_with_output().unwrap();
    drop(stdin);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success() && stdout.contains("1 passed"),
        "{name}:\n{stdout}{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn answers_version_and_nothing_else() {
    let tools = Tools::new(&["claude", "codex", "openclaw", "hermes"]);
    let out = std::process::Command::new(tools.path("claude"))
        .args(["mcp", "list"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(64));
    assert!(out.stdout.is_empty());
    for (name, line) in [
        ("claude", "2.1.322 (Claude Code)\n"),
        ("codex", "codex-cli 0.167.0\n"),
        ("openclaw", "OpenClaw 2026.11.2 (abc1234)\n"),
        ("hermes", "Hermes Agent v0.23.1\n"),
    ] {
        let out = std::process::Command::new(tools.path(name))
            .arg("--version")
            .output()
            .unwrap();
        assert_eq!(
            (out.status.code(), String::from_utf8(out.stdout).unwrap()),
            (Some(0), line.to_string())
        );
    }
    let runs = tools.runs();
    assert_eq!(runs.len(), 5);
    assert_eq!(
        (runs[0].0.as_str(), runs[0].1.as_str()),
        ("claude", "mcp list")
    );
}

#[test]
fn runs_only_version_in_an_empty_home_without_the_environment() {
    let tools = Tools::new(&["claude", "codex", "openclaw", "hermes"]);
    let probe = LocalProbe::new(Some(tools.search_path(""))).with_timeout(ANSWERS);
    for (name, line) in [
        ("claude", "2.1.322 (Claude Code)"),
        ("codex", "codex-cli 0.167.0"),
        ("openclaw", "OpenClaw 2026.11.2 (abc1234)"),
        ("hermes", "Hermes Agent v0.23.1"),
    ] {
        let path = probe.which(name).unwrap();
        assert_eq!(path.as_deref(), Some(tools.path(name).as_str()));
        assert_eq!(
            probe.version(&tools.path(name)).unwrap(),
            VersionOutput::Line(line.into())
        );
    }
    assert_eq!(probe.which("gemini").unwrap(), None);
    tools.assert_only_version();
    let runs = tools.runs();
    assert_eq!(runs.len(), 4);
    assert!(
        runs.iter().all(|r| r.2 != runs[0].2 || r.0 == "claude"),
        "every run gets its own home"
    );
}

#[test]
fn kills_a_tool_that_doesnt_answer_within_five_seconds() {
    let tools = Tools::new(&["openclaw"]);
    tools.mode("openclaw", "sleep");
    let probe = LocalProbe::new(Some(tools.search_path("")));
    let path = probe.which("openclaw").unwrap().unwrap();
    let started = Instant::now();
    assert_eq!(probe.version(&path).unwrap(), VersionOutput::TimedOut);
    let took = started.elapsed();
    assert!(
        took >= Duration::from_secs(5) && took < Duration::from_secs(9),
        "{took:?}"
    );
    tools.assert_only_version();
    assert!(!running(&tools.runs()[0].4), "nothing is left behind");
}

#[test]
fn gives_no_version_when_a_tool_prints_none_fails_or_waits_for_input() {
    // A tool can't tell a stdin the probe closed from a closed one it inherited, so the probe
    // runs where its own stdin stays open.
    rerun("gives_no_version_with_its_own_stdin_left_open", |_| {});
}

#[test]
#[ignore = "run by gives_no_version_when_a_tool_prints_none_fails_or_waits_for_input"]
fn gives_no_version_with_its_own_stdin_left_open() {
    let tools = Tools::new(&["hermes", "openclaw", "codex"]);
    tools.mode("hermes", "silent");
    tools.mode("openclaw", "fail");
    tools.mode("codex", "stdin");
    let probe = LocalProbe::new(Some(tools.search_path(""))).with_timeout(ANSWERS);
    let started = Instant::now();
    for (name, output) in [
        ("hermes", VersionOutput::Exited(0)),
        ("openclaw", VersionOutput::Exited(1)),
        ("codex", VersionOutput::Exited(0)),
    ] {
        let path = probe.which(name).unwrap().unwrap();
        assert_eq!(probe.version(&path).unwrap(), output, "{name}");
    }
    // A tool waiting for input would only end at the deadline, as `TimedOut`.
    assert!(
        started.elapsed() < ANSWERS / 2,
        "stdin is closed, so a tool waiting for input ends at once"
    );
    tools.assert_only_version();
    assert!(tools.runs().iter().all(|r| !running(&r.4)));
}

#[test]
fn leaves_nothing_the_tool_started_behind() {
    let tools = Tools::new(&["claude", "openclaw"]);
    tools.mode("claude", "group");
    tools.mode("openclaw", "group sleep");
    // Long enough for a freshly copied fake to start its helper, even under a loaded test run.
    let probe = LocalProbe::new(Some(tools.search_path(""))).with_timeout(Duration::from_secs(3));
    for (name, output) in [
        (
            "claude",
            VersionOutput::Line("2.1.322 (Claude Code)".into()),
        ),
        ("openclaw", VersionOutput::TimedOut),
    ] {
        let path = probe.which(name).unwrap().unwrap();
        let version = probe.version(&path);
        // Killed before asserting, so a failure never leaves the helper behind.
        let helper = tools.helper(name);
        let gone = ends_soon(&helper);
        kill(&helper);
        assert_eq!(version.unwrap(), output, "{name}");
        assert!(gone, "{name}'s helper outlived the probe");
    }
    tools.assert_only_version();
}

#[test]
fn kills_the_group_with_the_system_kill_before_any_on_path() {
    // Run through npx, PATH starts with node_modules/.bin directories, which may hold a `kill`.
    let tools = Tools::new(&["claude"]);
    tools.mode("claude", "group");
    let early = TempDir::new().unwrap();
    let ran = early.path().join("kill.ran");
    let planted = early.path().join("kill");
    std::fs::write(
        &planted,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", ran.display()),
    )
    .unwrap();
    std::fs::set_permissions(&planted, std::fs::Permissions::from_mode(0o755)).unwrap();
    let probe = LocalProbe::new(Some(
        tools.search_path(&format!("{}:", early.path().display())),
    ))
    .with_timeout(ANSWERS);
    let path = probe.which("claude").unwrap().unwrap();
    let version = probe.version(&path);
    let helper = tools.helper("claude");
    let gone = ends_soon(&helper);
    kill(&helper);
    assert_eq!(
        version.unwrap(),
        VersionOutput::Line("2.1.322 (Claude Code)".into())
    );
    assert!(gone, "the group kill didn't run");
    assert!(!ran.exists(), "the kill on PATH ran");
}

#[test]
fn stops_waiting_at_the_deadline_for_a_helper_that_keeps_stdout_open() {
    let tools = Tools::new(&["claude"]);
    tools.mode("claude", "escape");
    // Long enough for a freshly copied fake to start its helper, even under a loaded test run.
    let probe = LocalProbe::new(Some(tools.search_path(""))).with_timeout(Duration::from_secs(3));
    let path = probe.which("claude").unwrap().unwrap();
    let started = Instant::now();
    let output = probe.version(&path).unwrap();
    let took = started.elapsed();
    // The helper left the tool's group, so only its process id reaches it.
    let helper = tools.helper("claude");
    let escaped = running(&helper);
    kill(&helper);
    assert_eq!(output, VersionOutput::TimedOut);
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert!(escaped, "the helper was outside the group kill's reach");
    assert!(ends_soon(&helper));
    tools.assert_only_version();
}

#[test]
fn never_runs_a_kill_from_the_current_directory() {
    let trap = TempDir::new().unwrap();
    let ran = trap.path().join("kill.ran");
    let kill = trap.path().join("kill");
    std::fs::write(
        &kill,
        format!("#!/bin/sh\necho \"$@\" >> '{}'\n", ran.display()),
    )
    .unwrap();
    std::fs::set_permissions(&kill, std::fs::Permissions::from_mode(0o755)).unwrap();
    rerun(
        "kills_the_group_with_a_kill_from_an_absolute_path",
        |command| {
            command
                .current_dir(trap.path())
                .env("PATH", ":.:/usr/bin:/bin");
        },
    );
    assert!(!ran.exists(), "./kill ran");
}

#[test]
#[ignore = "run by never_runs_a_kill_from_the_current_directory, in a directory holding a kill"]
fn kills_the_group_with_a_kill_from_an_absolute_path() {
    let tools = Tools::new(&["claude"]);
    tools.mode("claude", "group");
    let probe = LocalProbe::new(Some(tools.search_path(":.:"))).with_timeout(ANSWERS);
    let path = probe.which("claude").unwrap().unwrap();
    let version = probe.version(&path);
    // Killed before asserting, so a failure never leaves the helper behind.
    let helper = tools.helper("claude");
    let gone = ends_soon(&helper);
    kill(&helper);
    assert_eq!(
        version.unwrap(),
        VersionOutput::Line("2.1.322 (Claude Code)".into())
    );
    assert!(gone, "the group kill didn't run");
}

#[test]
fn never_runs_a_file_from_the_current_directory() {
    let tools = Tools::new(&["claude"]);
    // `.`, an empty entry and a relative one are skipped; the fake comes from the absolute entry.
    for before in [":", ".:", "bin:", "./:"] {
        let probe = LocalProbe::new(Some(tools.search_path(before)));
        assert_eq!(
            probe.which("claude").unwrap().as_deref(),
            Some(tools.path("claude").as_str()),
            "PATH {before}..."
        );
    }
    let probe = LocalProbe::new(Some(".:bin".into()));
    assert_eq!(probe.which("claude").unwrap(), None);
    assert_eq!(LocalProbe::new(None).which("claude").unwrap(), None);
}

#[test]
fn finds_only_executable_regular_files_without_resolving_symlinks() {
    let tools = Tools::new(&["claude"]);
    let first = TempDir::new().unwrap();
    std::fs::write(first.path().join("claude"), "not executable").unwrap();
    std::fs::create_dir(first.path().join("codex")).unwrap();
    let links = TempDir::new().unwrap();
    std::os::unix::fs::symlink(tools.path("claude"), links.path().join("hermes")).unwrap();
    let path = format!(
        "{}:{}:{}",
        first.path().display(),
        links.path().display(),
        tools.bin.path().display()
    );
    let probe = LocalProbe::new(Some(path.into()));
    assert_eq!(
        probe.which("claude").unwrap().as_deref(),
        Some(tools.path("claude").as_str())
    );
    assert_eq!(probe.which("codex").unwrap(), None);
    let link = links.path().join("hermes").to_string_lossy().into_owned();
    assert_eq!(
        probe.which("hermes").unwrap().as_deref(),
        Some(link.as_str())
    );
    assert!(probe.which("Claude").is_err() && probe.which("../claude").is_err());
}

#[test]
fn runs_only_paths_which_returned() {
    let tools = Tools::new(&["claude"]);
    let probe = LocalProbe::new(Some(tools.search_path("")));
    assert!(probe.version(&tools.path("claude")).is_err(), "which first");
    assert!(probe.version("/bin/sh").is_err());
    probe.which("claude").unwrap();
    assert!(probe.version("/bin/sh").is_err());
    assert!(tools.runs().is_empty(), "nothing ran");
}

#[test]
fn gives_each_detect_a_fresh_probe() {
    let tools = Tools::new(&["claude"]);
    let sent = Arc::new(Mutex::new(Vec::new()));
    let run = {
        let sent = sent.clone();
        move |args: &[String], _: Option<&str>| {
            sent.lock().unwrap().push(args.last().unwrap().clone());
            SshOutput {
                code: 0,
                stdout: "/usr/local/bin/claude\n".into(),
                stderr: String::new(),
            }
        }
    };
    let home = TempDir::new().unwrap();
    let local = ProviderContext {
        fs: &LocalFs,
        home: home.path().to_string_lossy().into_owned(),
        env: BTreeMap::new(),
        env_present: BTreeSet::new(),
        http: None,
        account: None,
        system_root: "/".into(),
        state: None,
    };
    let pool = HostPool::new(
        local,
        vec![Host::new("ci-1.internal", None, None, None)],
        Arc::new(run),
        None,
    )
    .with_path(Some(tools.search_path("")))
    .with_probe_timeout(ANSWERS);
    let detect = pool.probe(None).unwrap();
    let path = detect.which("claude").unwrap().unwrap();
    assert!(
        pool.probe(None).unwrap().version(&path).is_err(),
        "another detect never runs what this one found"
    );
    assert_eq!(
        detect.version(&path).unwrap(),
        VersionOutput::Line("2.1.322 (Claude Code)".into())
    );
    let detect = pool.probe(Some("ci-1.internal")).unwrap();
    let path = detect.which("claude").unwrap().unwrap();
    assert!(
        pool.probe(Some("ci-1.internal"))
            .unwrap()
            .version(&path)
            .is_err()
    );
    assert_eq!(*sent.lock().unwrap(), ["command -v -- claude"]);
    assert!(pool.probe(Some("ci-2.internal")).is_err());
    assert_eq!(tools.runs().len(), 1);
    tools.assert_only_version();
}

#[test]
fn answers_version_as_each_of_the_six_m8_tools_and_exits_64_on_anything_else() {
    let tools = Tools::new(&["gemini", "agent", "opencode", "pi", "kimi", "grok"]);
    let probe = LocalProbe::new(Some(tools.search_path(""))).with_timeout(ANSWERS);
    for (name, line) in [
        ("gemini", "0.67.0"),
        ("agent", "2026.11.06-1a2b3c4"),
        ("opencode", "1.1.53"),
        ("pi", "1.5.1"),
        ("kimi", "2.5.2"),
        ("grok", "grok 1.0.77 (50ca579fa996)"),
    ] {
        let path = probe.which(name).unwrap().unwrap();
        assert_eq!(
            probe.version(&path).unwrap(),
            VersionOutput::Line(line.into()),
            "{name}"
        );
        let out = std::process::Command::new(&path)
            .args(["mcp", "list"])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(64), "{name}");
        assert!(out.stdout.is_empty(), "{name}");
    }
    let runs: Vec<(String, String)> = tools.runs().into_iter().map(|r| (r.0, r.1)).collect();
    let mut expected = Vec::new();
    for name in ["gemini", "agent", "opencode", "pi", "kimi", "grok"] {
        expected.push((name.to_string(), "--version".to_string()));
        expected.push((name.to_string(), "mcp list".to_string()));
    }
    assert_eq!(runs, expected);
}

#[test]
fn gives_an_agent_that_answers_as_grok_and_a_pi_that_prints_nothing() {
    let tools = Tools::new(&["agent", "pi"]);
    tools.mode("agent", "as:grok");
    tools.mode("pi", "silent");
    let probe = LocalProbe::new(Some(tools.search_path(""))).with_timeout(ANSWERS);
    let agent = probe.which("agent").unwrap().unwrap();
    assert_eq!(
        probe.version(&agent).unwrap(),
        VersionOutput::Line("grok 1.0.77 (50ca579fa996)".into())
    );
    let pi = probe.which("pi").unwrap().unwrap();
    assert_eq!(probe.version(&pi).unwrap(), VersionOutput::Exited(0));
    tools.assert_only_version();
    let names: Vec<String> = tools.runs().into_iter().map(|r| r.0).collect();
    assert_eq!(names, ["agent", "pi"], "each logs its own name");
    // The grok variant still answers nothing but --version, and works next to another variant.
    let out = std::process::Command::new(&agent)
        .arg("-p")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(64));
    tools.mode("agent", "group as:grok");
    assert_eq!(
        probe.version(&agent).unwrap(),
        VersionOutput::Line("grok 1.0.77 (50ca579fa996)".into())
    );
}
