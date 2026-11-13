//! Directory entries on every file system, and the SSH probe (M7 spec §3.1, §3.4).

mod common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{FakeSsh, home_of};
use escadre_core::{Host, LocalFs, SpawnSsh, SshFs, SshOutput, SshProbe, SshRunner, ssh_args};
use escadre_provider::{DirEntry, EntryKind, Error, FileSystem, Probe, VersionOutput};
use tempfile::TempDir;

fn ci1() -> Host {
    Host::new("ci-1.internal", None, None, None)
}

/// `skills/` with a file, a folder, a symlink to a folder, a broken symlink, a hidden file and
/// a fifo, under `root`.
fn tree(root: &std::path::Path) {
    let skills = root.join("skills");
    std::fs::create_dir_all(skills.join("review")).unwrap();
    std::fs::write(skills.join("review/SKILL.md"), "---\n").unwrap();
    std::fs::write(skills.join("notes.md"), "x").unwrap();
    std::fs::write(skills.join(".hidden"), "x").unwrap();
    std::os::unix::fs::symlink(skills.join("review"), skills.join("linked")).unwrap();
    std::os::unix::fs::symlink("/nowhere/at/all", skills.join("broken")).unwrap();
    let fifo = std::process::Command::new("mkfifo")
        .arg(skills.join("pipe"))
        .status()
        .unwrap();
    assert!(fifo.success());
}

fn expected() -> Vec<DirEntry> {
    vec![
        DirEntry::new(".hidden", EntryKind::File),
        DirEntry::new("broken", EntryKind::Symlink),
        DirEntry::new("linked", EntryKind::Symlink),
        DirEntry::new("notes.md", EntryKind::File),
        DirEntry::new("pipe", EntryKind::Other),
        DirEntry::new("review", EntryKind::Dir),
    ]
}

#[test]
fn lists_local_entries_without_following_symlinks() {
    let dir = TempDir::new().unwrap();
    tree(dir.path());
    let skills = dir.path().join("skills").to_string_lossy().into_owned();
    assert_eq!(LocalFs.entries(&skills).unwrap(), Some(expected()));
    assert_eq!(
        LocalFs.entries(&format!("{skills}/notes.md")).unwrap(),
        None
    );
    assert_eq!(LocalFs.entries(&format!("{skills}/missing")).unwrap(), None);
}

#[test]
fn lists_remote_entries_the_same_way() {
    let root = TempDir::new().unwrap();
    let home = home_of(root.path(), "ci-1.internal");
    std::fs::create_dir_all(&home).unwrap();
    tree(&home);
    let fs = SshFs::new(ci1(), Arc::new(FakeSsh::new(root.path())), None);
    let skills = format!("{}/skills", home.display());
    assert_eq!(fs.entries(&skills).unwrap(), Some(expected()));
    assert!(
        fs.entries(&format!("{skills}/")).is_err(),
        "a remote path is normalized, as every path M2 sends"
    );
    assert_eq!(fs.entries(&format!("{skills}/notes.md")).unwrap(), None);
    std::fs::create_dir(home.join("empty")).unwrap();
    assert_eq!(
        fs.entries(&format!("{}/empty", home.display())).unwrap(),
        Some(vec![])
    );
}

#[test]
fn refuses_to_list_a_directory_it_cant_read() {
    use std::os::unix::fs::PermissionsExt;
    let root = TempDir::new().unwrap();
    let home = home_of(root.path(), "ci-1.internal");
    let locked = home.join("skills");
    std::fs::create_dir_all(locked.join("review")).unwrap();
    let fs = SshFs::new(ci1(), Arc::new(FakeSsh::new(root.path())), None);
    let path = locked.to_string_lossy().into_owned();
    let set_mode =
        |mode| std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode)).unwrap();
    // Without read, the globs don't expand; without search, no entry's kind can be told.
    let mut listed = Vec::new();
    for mode in [0o300, 0o600] {
        set_mode(mode);
        listed.push((fs.entries(&path), LocalFs.entries(&path).is_err()));
    }
    // Readable again before asserting, so the temp dir can always be removed.
    set_mode(0o755);
    for (remote, local) in listed {
        assert_eq!(
            remote,
            Err(Error::Message(format!(
                "can't list {path}: permission denied"
            ))),
            "never an empty listing"
        );
        assert!(local, "and locally too");
    }
}

#[test]
fn gives_a_fake_host_only_the_system_directories_on_its_path() {
    let root = TempDir::new().unwrap();
    let out =
        FakeSsh::new(root.path()).run(&ssh_args(&ci1(), r#"printf '%s' "$PATH""#, None), None);
    assert_eq!(
        out.stdout, "/usr/bin:/bin",
        "a real tool installed elsewhere is never found"
    );
}

/// Answers each command with the next canned output, recording the arguments; `None` stands for
/// a run that timed out.
struct Scripted {
    answers: Mutex<Vec<Option<SshOutput>>>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl Scripted {
    fn new(answers: Vec<Option<(i32, &str)>>) -> Arc<Scripted> {
        Arc::new(Scripted {
            answers: Mutex::new(
                answers
                    .into_iter()
                    .rev()
                    .map(|a| {
                        a.map(|(code, stdout)| SshOutput {
                            code,
                            stdout: stdout.into(),
                            stderr: String::new(),
                        })
                    })
                    .collect(),
            ),
            calls: Mutex::new(Vec::new()),
        })
    }

    /// The command of each invocation, each sent after `--` and the bare host.
    fn commands(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|args| {
                let [.., dashes, host, command] = args.as_slice() else {
                    panic!("{args:?}");
                };
                assert_eq!(
                    (dashes.as_str(), host.as_str()),
                    ("--", "ci-1.internal"),
                    "the host is never an option"
                );
                command.clone()
            })
            .collect()
    }
}

impl SshRunner for Scripted {
    fn run(&self, args: &[String], input: Option<&str>) -> SshOutput {
        self.run_timed(args, input, Duration::MAX).unwrap()
    }

    fn run_timed(
        &self,
        args: &[String],
        _input: Option<&str>,
        _timeout: Duration,
    ) -> Option<SshOutput> {
        self.calls.lock().unwrap().push(args.to_vec());
        self.answers.lock().unwrap().pop().unwrap()
    }
}

const VERSION: &str = r#"d=$(mktemp -d) && trap 'cd / && rm -rf "$d"' EXIT HUP INT TERM && cd "$d" && env -i PATH="$PATH" HOME="$d" '/opt/codex dir/codex' --version </dev/null 2>/dev/null"#;

#[test]
fn probes_a_host_with_one_ssh_invocation_per_call() {
    let run = Scripted::new(vec![
        Some((0, "/opt/codex dir/codex\n")),
        Some((0, "codex-cli 0.167.0\n")),
        Some((1, "")),
        Some((0, "alias claude='x'\n")),
        Some((0, "/opt/tools/../bin/openclaw\n")),
    ]);
    let fs = SshFs::new(ci1(), run.clone(), None);
    let probe = SshProbe::new(&fs);
    assert!(
        probe.version("/opt/codex dir/codex").is_err(),
        "which first"
    );
    assert_eq!(
        probe.which("codex").unwrap().as_deref(),
        Some("/opt/codex dir/codex")
    );
    assert_eq!(
        probe.version("/opt/codex dir/codex").unwrap(),
        VersionOutput::Line("codex-cli 0.167.0".into())
    );
    assert_eq!(probe.which("hermes").unwrap(), None);
    assert_eq!(probe.which("claude").unwrap(), None, "not an absolute path");
    assert_eq!(
        probe.which("openclaw").unwrap(),
        None,
        "not a normalized path"
    );
    assert!(probe.which("Claude; rm -rf ~").is_err(), "never sent");
    assert_eq!(
        run.commands(),
        [
            "command -v -- codex",
            VERSION,
            "command -v -- hermes",
            "command -v -- claude",
            "command -v -- openclaw",
        ]
    );
}

#[test]
fn reads_a_remote_tool_that_fails_prints_nothing_or_times_out() {
    let run = Scripted::new(vec![
        Some((0, "/usr/bin/openclaw\n")),
        Some((1, "")),
        Some((0, " \n")),
        None,
        Some((255, "")),
    ]);
    let fs = SshFs::new(ci1(), run.clone(), None);
    let probe = SshProbe::new(&fs);
    let path = probe.which("openclaw").unwrap().unwrap();
    assert_eq!(probe.version(&path).unwrap(), VersionOutput::Exited(1));
    assert_eq!(probe.version(&path).unwrap(), VersionOutput::Exited(0));
    assert_eq!(probe.version(&path).unwrap(), VersionOutput::TimedOut);
    let d = match probe.version(&path) {
        Err(Error::Diagnostic(d)) => *d,
        other => panic!("{other:?}"),
    };
    assert_eq!(d.code, "ssh/unreachable");
}

#[test]
fn kills_ssh_once_its_time_is_up() {
    let ssh = SpawnSsh::new("/bin/sh");
    let started = Instant::now();
    let out = ssh.run_timed(
        &["-c".into(), "sleep 10".into()],
        None,
        Duration::from_millis(200),
    );
    assert_eq!(out, None);
    assert!(started.elapsed() < Duration::from_secs(5));
    let out = ssh
        .run_timed(
            &["-c".into(), "echo hi; echo oops >&2; exit 3".into()],
            None,
            Duration::from_secs(5),
        )
        .unwrap();
    assert_eq!(
        (out.code, out.stdout.as_str(), out.stderr.as_str()),
        (3, "hi\n", "oops\n")
    );
}
