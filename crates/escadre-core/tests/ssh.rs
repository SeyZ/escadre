mod common;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::{FakeSsh, home_of};
use escadre_core::{
    Host, SpawnSsh, SshFs, SshOutput, SshRunner, shell_quote, ssh_args, ssh_context, ssh_exit_args,
};
use escadre_provider::{Diagnostic, Error, FileSystem};
use tempfile::TempDir;

fn ci1() -> Host {
    Host::new("ci-1.internal", None, None, None)
}

fn ci2() -> Host {
    Host::new(
        "ci-2.internal",
        Some("deploy"),
        Some(2222),
        Some("/keys/ci"),
    )
}

/// A runner that always answers `code` and `stderr`.
fn fixed(code: i32, stderr: &str) -> Arc<dyn SshRunner> {
    let stderr = stderr.to_string();
    Arc::new(move |_: &[String], _: Option<&str>| SshOutput {
        code,
        stdout: String::new(),
        stderr: stderr.clone(),
    })
}

/// `ci-1.internal` on a `FakeSsh` rooted in a fresh temp dir, and its home.
fn remote() -> (TempDir, std::path::PathBuf, SshFs) {
    let root = TempDir::new().unwrap();
    let home = home_of(root.path(), "ci-1.internal");
    let fs = SshFs::new(ci1(), Arc::new(FakeSsh::new(root.path())), None);
    (root, home, fs)
}

fn error_of<T: std::fmt::Debug>(result: escadre_provider::Result<T>) -> Diagnostic {
    match result {
        Err(Error::Diagnostic(d)) => *d,
        other => panic!("expected a diagnostic, got {other:?}"),
    }
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn builds_ssh_arguments_with_the_host_after_dashes() {
    assert_eq!(
        ssh_args(&ci2(), "true", None).join(" "),
        "-o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -p 2222 -i /keys/ci -l deploy -- ci-2.internal true"
    );
    assert_eq!(
        ssh_args(&ci1(), "true", Some("/tmp/escadre-1-%C")).join(" "),
        "-o BatchMode=yes -o ConnectTimeout=10 -o ServerAliveInterval=15 -o ServerAliveCountMax=4 -o ControlMaster=auto -o ControlPath=/tmp/escadre-1-%C -o ControlPersist=60 -- ci-1.internal true"
    );
    let one = ssh_args(&ci1(), "cat '/a b'", None);
    assert_eq!(
        one[one.len() - 3..],
        args(&["--", "ci-1.internal", "cat '/a b'"])
    );
    assert_eq!(
        ssh_exit_args(&ci2(), "/tmp/escadre-1-%C").join(" "),
        "-o ControlPath=/tmp/escadre-1-%C -O exit -p 2222 -l deploy -- ci-2.internal"
    );
}

#[test]
fn single_quotes_for_sh() {
    assert_eq!(shell_quote("/a b/it's"), r"'/a b/it'\''s'");
}

#[test]
fn round_trips_paths_with_spaces_and_single_quotes() {
    let (_root, home, fs) = remote();
    let path = home.join("My Agents/bob's ws/CLAUDE.md");
    let path = path.to_str().unwrap();
    assert_eq!(fs.read(path), Ok(None));
    fs.write(path, "it's $HOME `id`\nline 2").unwrap();
    assert_eq!(fs.read(path), Ok(Some("it's $HOME `id`\nline 2".into())));
    fs.write(path, "v2\n").unwrap();
    assert_eq!(fs.read(path), Ok(Some("v2\n".into())));
    assert!(!std::path::Path::new(&format!("{path}.escadre-tmp")).exists());
    fs.write(path, "").unwrap();
    assert_eq!(fs.read(path), Ok(Some(String::new())));
}

#[test]
fn replaces_a_link_planted_at_the_temp_path_instead_of_writing_through_it() {
    let (_root, home, fs) = remote();
    let ws = home.join("agents/reviewer");
    std::fs::create_dir_all(&ws).unwrap();
    let victim = home.join("victim");
    std::fs::write(&victim, "mine\n").unwrap();
    let path = ws.join("CLAUDE.md").to_string_lossy().into_owned();
    std::os::unix::fs::symlink("../../victim", format!("{path}.escadre-tmp")).unwrap();
    fs.write(&path, "managed\n").unwrap();
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "mine\n");
    assert_eq!(fs.read(&path), Ok(Some("managed\n".into())));
    assert!(
        std::fs::symlink_metadata(&path)
            .unwrap()
            .file_type()
            .is_file()
    );
    assert!(!std::path::Path::new(&format!("{path}.escadre-tmp")).exists());
}

#[test]
fn prunes_empty_parents_only_up_to_the_boundary() {
    let (_root, home, fs) = remote();
    let ws = home.join("it's ws");
    let at = |p: &str| ws.join(p).to_string_lossy().into_owned();
    let boundary = ws.to_str();
    fs.write(&at(".claude/skills/x/SKILL.md"), "x").unwrap();
    fs.write(&at(".claude/keep.json"), "{}").unwrap();
    fs.remove(&at(".claude/skills/x/SKILL.md"), boundary)
        .unwrap();
    assert!(!ws.join(".claude/skills").exists());
    assert!(ws.join(".claude/keep.json").exists());
    fs.remove(&at(".claude/keep.json"), boundary).unwrap();
    assert!(!ws.join(".claude").exists());
    assert!(ws.exists());
    fs.remove(&at("gone.md"), boundary).unwrap();
    fs.remove(&at("a/b/gone.md"), boundary).unwrap();
    assert!(ws.exists());
}

#[test]
fn reads_the_remote_home_and_only_the_declared_variables_in_one_invocation() {
    let root = TempDir::new().unwrap();
    let run = Arc::new(
        FakeSsh::new(root.path())
            .with_env("ci-1.internal", "CLAUDE_CONFIG_DIR", "/opt/my claude")
            .with_env("ci-1.internal", "MULTI", "a\nb=c")
            .with_env("ci-1.internal", "OTHER", "x"),
    );
    let fs = SshFs::new(ci1(), run.clone(), None);
    let ctx = ssh_context(
        &fs,
        &["CLAUDE_CONFIG_DIR", "MULTI", "UNSET_ONE", "bad-key"].map(String::from),
        &["OTHER", "UNSET_TWO", "bad-key"].map(String::from),
    )
    .unwrap();
    let home = home_of(root.path(), "ci-1.internal");
    assert_eq!(ctx.home, home.to_string_lossy());
    assert_eq!(
        ctx.env.into_iter().collect::<Vec<_>>(),
        [
            (
                "CLAUDE_CONFIG_DIR".to_string(),
                "/opt/my claude".to_string()
            ),
            ("MULTI".to_string(), "a\nb=c".to_string()),
        ]
    );
    assert_eq!(ctx.env_present.into_iter().collect::<Vec<_>>(), ["OTHER"]);
    let calls = run.calls();
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].last().unwrap().contains("bad-key"));
    // The presence check never prints a value.
    assert!(!calls[0].last().unwrap().contains("$OTHER"));
    let file = home.join("x.md").to_string_lossy().into_owned();
    ctx.fs.write(&file, "x").unwrap();
    assert_eq!(ctx.fs.read(&file), Ok(Some("x".into())));
    assert!(fs.contacted());
}

#[test]
fn maps_exit_255_to_ssh_unreachable() {
    let run = fixed(
        255,
        "\nssh: connect to host ci-1.internal port 22: Connection refused\n",
    );
    assert_eq!(
        error_of(SshFs::new(ci1(), run, None).read("/x")),
        Diagnostic::error(
            "ssh/unreachable",
            "can't reach ci-1.internal: ssh: connect to host ci-1.internal port 22: Connection refused",
        )
        .with_fix("check that ssh ci-1.internal works without a password prompt")
        .with_host("ci-1.internal")
    );
}

#[test]
fn names_the_port_and_user_in_the_unreachable_fix() {
    let d = error_of(SshFs::new(ci2(), fixed(255, "Connection timed out\n"), None).read("/x"));
    assert_eq!(
        d.message,
        "can't reach deploy@ci-2.internal:2222: Connection timed out"
    );
    assert_eq!(
        d.fix.as_deref(),
        Some("check that ssh -p 2222 deploy@ci-2.internal works without a password prompt")
    );
}

#[test]
fn tells_you_to_forget_an_unreachable_host_no_target_lists() {
    let host = Host {
        unlisted: true,
        ..ci1()
    };
    let d = error_of(SshFs::new(host, fixed(255, "Connection refused\n"), None).read("/x"));
    assert_eq!(
        (d.message.as_str(), d.fix.as_deref()),
        (
            "can't reach ci-1.internal: Connection refused",
            Some(
                "if ci-1.internal is gone for good, remove its resources from .escadre/state.json"
            )
        )
    );
}

#[test]
fn falls_back_to_the_exit_code_without_stderr() {
    let fs = SshFs::new(ci1(), fixed(255, " \n"), None);
    let d = error_of(ssh_context(&fs, &[], &[]).map(|ctx| ctx.home));
    assert_eq!(
        (d.code.as_str(), d.message.as_str()),
        (
            "ssh/unreachable",
            "can't reach ci-1.internal: ssh exited with code 255"
        )
    );
}

#[test]
fn stops_contacting_a_host_once_it_is_unreachable() {
    let root = TempDir::new().unwrap();
    let run = Arc::new(FakeSsh::new(root.path()));
    let fs = SshFs::new(
        Host::new("down.internal", None, None, None),
        run.clone(),
        None,
    );
    assert!(!fs.contacted());
    let first = error_of(fs.read("/a"));
    assert_eq!(error_of(fs.write("/b", "x")), first);
    assert_eq!(first.code, "ssh/unreachable");
    assert_eq!(run.calls().len(), 1);
    assert!(fs.contacted());
}

#[test]
fn maps_other_failures_to_ssh_failed() {
    let fs = SshFs::new(ci1(), fixed(1, "mkdir: /x: Permission denied\n"), None);
    assert_eq!(
        error_of(fs.write("/x/y", "z")),
        Diagnostic::error(
            "ssh/failed",
            "command failed on ci-1.internal: mkdir: /x: Permission denied",
        )
        .with_host("ci-1.internal")
    );
}

#[test]
fn reports_a_real_remote_failure_through_sh() {
    let (_root, home, fs) = remote();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("file"), "x").unwrap();
    let d = error_of(fs.write(home.join("file/x.md").to_str().unwrap(), "x"));
    assert_eq!(d.code, "ssh/failed");
    // The prefix is "command failed on ci-1.internal: " (33 chars) and stderr must follow. Its
    // wording is the system's: not every mkdir names the path it couldn't create.
    assert!(
        d.message.starts_with("command failed on ci-1.internal: ")
            && d.message.contains("mkdir")
            && d.message.len() > 33,
        "{}",
        d.message
    );
}

#[test]
fn refuses_relative_paths() {
    let (_root, _home, fs) = remote();
    assert_eq!(
        fs.read("ws/CLAUDE.md"),
        Err(Error::Message("ws/CLAUDE.md isn't an absolute path".into()))
    );
    assert!(!fs.contacted());
}

#[test]
fn spawns_ssh_passing_arguments_and_stdin() {
    let bin = TempDir::new().unwrap();
    let script = bin.path().join("ssh");
    std::fs::write(&script, "#!/bin/sh\nprintf '%s\\n' \"$@\"\ncat\nexit 3\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = SpawnSsh::new(&script).run(&args(&["a b", "c"]), Some("hi"));
    assert_eq!(
        out,
        SshOutput {
            code: 3,
            stdout: "a b\nc\nhi".into(),
            stderr: String::new()
        }
    );
    let quiet = SpawnSsh::new(&script).run(&args(&["x"]), None);
    assert_eq!(quiet.stdout, "x\n");
}

#[test]
fn refuses_to_write_over_a_directory() {
    let (_root, home, fs) = remote();
    let dir = home.join("dir");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.to_str().unwrap();
    let d = error_of(fs.write(path, "content"));
    assert_eq!(d.code, "ssh/failed");
    assert!(d.message.contains("is a directory"), "{}", d.message);
    assert!(dir.is_dir());
    assert!(
        !dir.join(format!(
            "{}.escadre-tmp",
            dir.file_name().unwrap().to_str().unwrap()
        ))
        .exists()
    );
}

#[test]
fn leaves_no_temp_file_when_write_fails() {
    let (_root, home, fs) = remote();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("file"), "x").unwrap();
    let path = home.join("file/nested.md");
    let _ = fs.write(path.to_str().unwrap(), "content");
    assert!(!home.join("file.escadre-tmp").exists());
    assert!(!home.join("file/nested.md.escadre-tmp").exists());
}

/// M8 spec §2.5: an ancestor walk ends at `/`, so a host reads it as any directory, while a
/// write or a remove there is still refused before anything runs.
///
/// The fake ssh runs `sh` on this machine, so `list_dir("/")` and `entries("/")` list the real
/// `/` by name. They read no file content and never the real `HOME` (DECISIONS 96).
#[test]
fn reads_the_root_an_ancestor_walk_ends_at() {
    let (_root, _home, fs) = remote();
    assert_eq!(
        fs.write("/", "x"),
        Err(Error::Message("/ isn't a normalized path".into()))
    );
    assert_eq!(
        fs.remove("/", None),
        Err(Error::Message("/ isn't a normalized path".into()))
    );
    assert!(!fs.contacted());
    assert_eq!(fs.read("/"), Ok(None));
    assert_eq!(fs.exists("/"), Ok(true));
    assert!(fs.list_dir("/").unwrap().is_some());
    assert!(fs.entries("/").unwrap().is_some());
    // Only `/` itself: other spellings of the root stay refused before anything runs.
    let (_root, _home, fs) = remote();
    for path in ["//", "/.", "/.."] {
        let refused = Error::Message(format!("{path} isn't a normalized path"));
        assert_eq!(fs.read(path), Err(refused.clone()), "{path}");
        assert_eq!(fs.list_dir(path).err(), Some(refused.clone()), "{path}");
        assert_eq!(fs.entries(path).err(), Some(refused), "{path}");
    }
    assert!(!fs.contacted());
}

#[test]
fn refuses_non_normalized_paths() {
    let (_root, _home, fs) = remote();
    assert_eq!(
        fs.read("/ws//a"),
        Err(Error::Message("/ws//a isn't a normalized path".into()))
    );
    assert_eq!(
        fs.write("/ws/./file", "x"),
        Err(Error::Message("/ws/./file isn't a normalized path".into()))
    );
    assert_eq!(
        fs.remove("/ws/../etc/file", None),
        Err(Error::Message(
            "/ws/../etc/file isn't a normalized path".into()
        ))
    );
    assert_eq!(
        fs.read("/ws/"),
        Err(Error::Message("/ws/ isn't a normalized path".into()))
    );
    assert!(!fs.contacted());
}

#[test]
fn refuses_an_empty_or_relative_home() {
    let root = TempDir::new().unwrap();
    let run = Arc::new(FakeSsh::new(root.path()).with_env("ci-1.internal", "HOME", "relative"));
    let fs = SshFs::new(ci1(), run, None);
    let d = error_of(ssh_context(&fs, &[], &[]).map(|ctx| ctx.home));
    assert_eq!(d.code, "ssh/failed");
    assert_eq!(
        d.message,
        "command failed on ci-1.internal: $HOME isn't an absolute path"
    );
}

#[test]
fn round_trips_content_with_nul_bytes_and_no_trailing_newline() {
    let (_root, home, fs) = remote();
    let path = home.join("file").to_string_lossy().into_owned();
    fs.write(&path, "a\0b").unwrap();
    assert_eq!(fs.read(&path), Ok(Some("a\0b".into())));
    fs.write(&path, "no newline").unwrap();
    assert_eq!(fs.read(&path), Ok(Some("no newline".into())));
}

#[test]
fn handles_a_home_with_spaces() {
    let root = TempDir::new().unwrap();
    let home_with_space = root.path().join("ci-1.internal").join("my home");
    std::fs::create_dir_all(&home_with_space).unwrap();
    let run = Arc::new(FakeSsh::new(root.path()).with_env(
        "ci-1.internal",
        "HOME",
        home_with_space.to_str().unwrap(),
    ));
    let fs = SshFs::new(ci1(), run, None);
    let ctx = ssh_context(&fs, &[], &[]).unwrap();
    assert_eq!(ctx.home, home_with_space.to_string_lossy());
    let file = home_with_space
        .join("test.md")
        .to_string_lossy()
        .into_owned();
    ctx.fs.write(&file, "works").unwrap();
    assert_eq!(ctx.fs.read(&file), Ok(Some("works".into())));
}

#[test]
fn prunes_only_inside_the_boundary_not_siblings_with_matching_prefix() {
    let (_root, home, fs) = remote();
    let ws = home.join("ws");
    let ws_other = home.join("ws-other");
    std::fs::create_dir_all(ws.join("a")).unwrap();
    std::fs::create_dir_all(&ws_other).unwrap();
    let file = ws.join("a/file").to_string_lossy().into_owned();
    fs.write(&file, "x").unwrap();
    fs.remove(&file, ws.to_str()).unwrap();
    assert!(!ws.join("a").exists());
    assert!(ws_other.exists());
}

#[test]
fn reports_a_missing_ssh_as_unreachable() {
    let missing = TempDir::new().unwrap().path().join("ssh");
    let out = SpawnSsh::new(&missing).run(&args(&["x"]), None);
    assert_eq!(out.code, 255);
    assert!(out.stderr.starts_with("can't run ssh: "), "{}", out.stderr);
}

fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

#[test]
fn writes_private_files_with_umask_077_and_noclobber() {
    let root = TempDir::new().unwrap();
    let home = home_of(root.path(), "ci-1.internal");
    let run = Arc::new(FakeSsh::new(root.path()));
    let fs = SshFs::new(ci1(), run.clone(), None);
    let config = home.join(".openclaw/openclaw.json");
    let path = config.to_string_lossy().into_owned();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join(".openclaw.leftover"), "").unwrap();
    fs.write_private(&path, "{}\n").unwrap();
    // A file whose name only starts like the directory's stays.
    assert!(home.join(".openclaw.leftover").exists());
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "{}\n");
    assert_eq!(mode(&config), 0o600);
    assert_eq!(mode(&home.join(".openclaw")), 0o700);
    let dir = home.join(".openclaw").to_string_lossy().into_owned();
    assert_eq!(
        run.calls()[0].last().unwrap(),
        &format!(
            "if [ -d '{path}' ]; then echo '{path}: is a directory' >&2; exit 1; fi; umask 077 && mkdir -p '{dir}' && rm -f '{path}.escadre-tmp' && (set -C && cat > '{path}.escadre-tmp') && mv -f '{path}.escadre-tmp' '{path}' || {{ rm -f '{path}.escadre-tmp'; exit 1; }}"
        )
    );
    // A leftover temp file goes; the file is replaced, still private.
    std::fs::write(format!("{path}.escadre-tmp"), "half").unwrap();
    fs.write_private(&path, "{\"a\": 1}\n").unwrap();
    assert_eq!(std::fs::read_to_string(&config).unwrap(), "{\"a\": 1}\n");
    assert!(!std::path::Path::new(&format!("{path}.escadre-tmp")).exists());
}

#[test]
fn never_writes_through_a_temp_file_that_appears_after_the_rm() {
    // What `(set -C && cat > T)` does when something is already at T.
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("elsewhere");
    let temp = dir.path().join("openclaw.json.escadre-tmp");
    std::os::unix::fs::symlink(&target, &temp).unwrap();
    let out = std::process::Command::new("sh")
        .arg("-c")
        .arg(format!("(set -C && echo secret > '{}')", temp.display()))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(!target.exists());
}

#[test]
fn refuses_to_write_private_over_a_directory() {
    let (_root, home, fs) = remote();
    let dir = home.join("dir");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.to_str().unwrap();
    let d = error_of(fs.write_private(path, "content"));
    assert_eq!(d.code, "ssh/failed");
    assert!(d.message.contains("is a directory"), "{}", d.message);
    assert!(dir.is_dir());
    assert!(
        !dir.join(format!(
            "{}.escadre-tmp",
            dir.file_name().unwrap().to_str().unwrap()
        ))
        .exists()
    );
}

#[test]
fn leaves_no_temp_file_when_private_write_fails_at_mkdir() {
    let (_root, home, fs) = remote();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(home.join("file"), "x").unwrap();
    let path = home.join("file/nested.md");
    let _ = fs.write_private(path.to_str().unwrap(), "content");
    assert!(!home.join("file.escadre-tmp").exists());
    assert!(!home.join("file/nested.md.escadre-tmp").exists());
}

#[test]
fn cleans_up_temp_file_when_private_write_fails_after_cat() {
    struct FailingRunner {
        root: PathBuf,
    }
    impl FailingRunner {
        fn new(root: &Path) -> Arc<Self> {
            Arc::new(FailingRunner {
                root: root.to_path_buf(),
            })
        }
    }
    impl SshRunner for FailingRunner {
        fn run(&self, args: &[String], input: Option<&str>) -> SshOutput {
            let command = args.last().unwrap();
            // Inject failure after temp file is created: make mv fail
            let modified = command.replace("mv -f ", "false && mv -f ");
            let mut child = std::process::Command::new("sh")
                .arg("-c")
                .arg(&modified)
                .current_dir(&self.root)
                .env(
                    "HOME",
                    home_of(&self.root, "ci-1.internal").to_str().unwrap(),
                )
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap();
            if let Some(content) = input {
                use std::io::Write;
                child
                    .stdin
                    .as_mut()
                    .unwrap()
                    .write_all(content.as_bytes())
                    .unwrap();
            }
            drop(child.stdin.take());
            let output = child.wait_with_output().unwrap();
            SshOutput {
                code: output.status.code().unwrap_or(1),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            }
        }
    }
    let root = TempDir::new().unwrap();
    let home = home_of(root.path(), "ci-1.internal");
    std::fs::create_dir_all(&home).unwrap();
    let target = home.join("config.json");
    std::fs::write(&target, "original").unwrap();
    let run = FailingRunner::new(root.path());
    let fs = SshFs::new(ci1(), run, None);
    let path = target.to_string_lossy().into_owned();
    let d = error_of(fs.write_private(&path, "secret"));
    assert_eq!(d.code, "ssh/failed");
    assert!(!std::path::Path::new(&format!("{}.escadre-tmp", path)).exists());
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
}

#[test]
fn verifies_private_write_creates_mode_600_files_and_700_directories() {
    let root = TempDir::new().unwrap();
    let home = home_of(root.path(), "ci-1.internal");
    let run = Arc::new(FakeSsh::new(root.path()));
    let fs = SshFs::new(ci1(), run, None);
    std::fs::create_dir_all(&home).unwrap();
    let nested = home.join("nested/deep/config.json");
    let path = nested.to_string_lossy().into_owned();
    fs.write_private(&path, "{}\n").unwrap();
    assert_eq!(mode(&nested), 0o600);
    assert_eq!(mode(&home.join("nested")), 0o700);
    assert_eq!(mode(&home.join("nested/deep")), 0o700);
}

#[test]
fn tells_whether_remote_paths_exist() {
    let (_root, home, fs) = remote();
    std::fs::create_dir_all(home.join("ws")).unwrap();
    std::fs::write(home.join("ws/SOUL.md"), "x").unwrap();
    std::os::unix::fs::symlink(home.join("gone"), home.join("dangling")).unwrap();
    let at = |p: &str| home.join(p).to_string_lossy().into_owned();
    assert_eq!(fs.exists(&at("ws/SOUL.md")), Ok(true));
    assert_eq!(fs.exists(&at("ws")), Ok(true));
    assert_eq!(fs.exists(&at("dangling")), Ok(true));
    assert_eq!(fs.exists(&at("ws/USER.md")), Ok(false));
    assert_eq!(fs.exists(&at("it's here")), Ok(false));
}

#[test]
fn lists_remote_directories_hidden_entries_included() {
    let (_root, home, fs) = remote();
    for dir in [".openclaw", ".openclaw-dev", "..odd", "empty"] {
        std::fs::create_dir_all(home.join(dir)).unwrap();
    }
    std::fs::write(home.join("a b"), "").unwrap();
    std::fs::write(home.join(".x"), "").unwrap();
    std::os::unix::fs::symlink(home.join("gone"), home.join("link")).unwrap();
    let at = |p: &str| home.join(p).to_string_lossy().into_owned();
    assert_eq!(
        fs.list_dir(&home.to_string_lossy()),
        Ok(Some(
            [
                "..odd",
                ".openclaw",
                ".openclaw-dev",
                ".x",
                "a b",
                "empty",
                "link"
            ]
            .map(String::from)
            .to_vec()
        ))
    );
    assert_eq!(fs.list_dir(&at("empty")), Ok(Some(vec![])));
    assert_eq!(fs.list_dir(&at("a b")), Ok(None));
    assert_eq!(fs.list_dir(&at("missing")), Ok(None));
}

#[test]
fn refuses_an_unreadable_directory() {
    use std::os::unix::fs::PermissionsExt;
    let (_root, home, fs) = remote();
    let unreadable = home.join("unreadable");
    std::fs::create_dir_all(&unreadable).unwrap();
    let set_mode = |mode| {
        std::fs::set_permissions(&unreadable, std::fs::Permissions::from_mode(mode)).unwrap()
    };
    set_mode(0o000);
    let listed = fs.list_dir(&unreadable.to_string_lossy());
    // Readable again before asserting, so the temp dir can always be removed.
    set_mode(0o755);
    assert_eq!(listed, Ok(None));
}

#[test]
fn starts_ssh_without_the_variables_it_must_not_forward() {
    let bin = TempDir::new().unwrap();
    let script = bin.path().join("ssh");
    std::fs::write(&script, "#!/bin/sh\nprintf '%s' \"${HOME-unset}\"\n").unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let out = SpawnSsh::new(&script)
        .without_env(vec!["HOME".into()])
        .run(&args(&["x"]), None);
    assert_eq!(out.stdout, "unset");
    let out = SpawnSsh::new(&script)
        .without_env(vec!["HOME".into()])
        .run_timed(&args(&["x"]), None, std::time::Duration::from_secs(5))
        .unwrap();
    assert_eq!(out.stdout, "unset", "the probe's ssh too");
    let out = SpawnSsh::new(&script).run(&args(&["x"]), None);
    assert_ne!(out.stdout, "unset");
}

/// Fails every command with `code` and a stderr line holding a value, shows that line masked,
/// and counts the lines it was asked to show.
struct Masking {
    code: i32,
    shown: std::sync::atomic::AtomicUsize,
}

impl Masking {
    fn new(code: i32) -> Arc<Masking> {
        Arc::new(Masking {
            code,
            shown: Default::default(),
        })
    }
}

impl SshRunner for Masking {
    fn run(&self, _: &[String], _: Option<&str>) -> SshOutput {
        SshOutput {
            code: self.code,
            stdout: String::new(),
            stderr: "cat: wrote xoxb-test-shown-0001\n".into(),
        }
    }

    fn show(&self, line: &str) -> String {
        self.shown.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        line.replace("xoxb-test-shown-0001", "${SLACK_BOT_TOKEN}")
    }
}

#[test]
fn shows_what_a_host_wrote_on_stderr_only_as_its_runner_does() {
    for (code, kind) in [(1, "ssh/failed"), (255, "ssh/unreachable")] {
        let fs = SshFs::new(ci1(), Masking::new(code), None);
        let d = error_of(fs.write("/a", "x"));
        assert_eq!(d.code, kind);
        assert!(
            d.message
                .ends_with("ci-1.internal: cat: wrote ${SLACK_BOT_TOKEN}"),
            "{}",
            d.message
        );
    }
    // A command that answers as expected shows nothing, whatever it wrote on stderr.
    let run = Masking::new(44);
    let fs = SshFs::new(ci1(), run.clone(), None);
    assert_eq!(fs.read("/a").unwrap(), None);
    assert_eq!(run.shown.load(std::sync::atomic::Ordering::SeqCst), 0);
    // `SpawnSsh` shows a line as it is, or through what it's given.
    assert_eq!(SpawnSsh::default().show("xoxb-1"), "xoxb-1");
    let masking = SpawnSsh::default().masking(Arc::new(|line: &str| line.replace("xoxb", "<x>")));
    assert_eq!(masking.show("xoxb-1"), "<x>-1");
}

#[test]
fn keeps_the_mode_of_the_file_a_remote_write_replaces() {
    use std::os::unix::fs::PermissionsExt;
    let (_root, home, fs) = remote();
    let path = home.join("ws/run.sh");
    std::fs::create_dir_all(home.join("ws")).unwrap();
    std::fs::write(&path, "old\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o750)).unwrap();
    let shown = path.to_string_lossy().into_owned();
    fs.write(&shown, "new\n").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o750);
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    fs.write(&shown, "again\n").unwrap();
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

#[test]
fn keeps_only_the_permission_bits_of_the_file_a_remote_write_replaces() {
    use std::os::unix::fs::PermissionsExt;
    let (_root, home, fs) = remote();
    std::fs::create_dir_all(home.join("ws")).unwrap();
    for (before, after) in [
        (0o4755, 0o755),
        (0o2755, 0o755),
        (0o1755, 0o755),
        (0o2750, 0o750),
    ] {
        let path = home.join("ws/run.sh");
        std::fs::write(&path, "old\n").unwrap();
        if std::fs::set_permissions(&path, std::fs::Permissions::from_mode(before)).is_err() {
            continue;
        }
        let shown = path.to_string_lossy().into_owned();
        assert_eq!(fs.write(&shown, "new\n"), Ok(()), "{before:o}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new\n");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, after, "{before:o}");
    }
}
