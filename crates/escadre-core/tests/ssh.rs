mod common;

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
        "-o BatchMode=yes -o ConnectTimeout=10 -p 2222 -i /keys/ci -l deploy -- ci-2.internal true"
    );
    assert_eq!(
        ssh_args(&ci1(), "true", Some("/tmp/escadre-1-%C")).join(" "),
        "-o BatchMode=yes -o ConnectTimeout=10 -o ControlMaster=auto -o ControlPath=/tmp/escadre-1-%C -o ControlPersist=60 -- ci-1.internal true"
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
    let ctx = ssh_context(&fs, &["CLAUDE_CONFIG_DIR", "MULTI", "UNSET_ONE", "bad-key"]).unwrap();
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
    let calls = run.calls();
    assert_eq!(calls.len(), 1);
    assert!(!calls[0].last().unwrap().contains("bad-key"));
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
fn falls_back_to_the_exit_code_without_stderr() {
    let fs = SshFs::new(ci1(), fixed(255, " \n"), None);
    let d = error_of(ssh_context(&fs, &[]).map(|ctx| ctx.home));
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
    assert!(
        d.message.starts_with("command failed on ci-1.internal: ") && d.message.len() > 34,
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
fn reports_a_missing_ssh_as_unreachable() {
    let missing = TempDir::new().unwrap().path().join("ssh");
    let out = SpawnSsh::new(&missing).run(&args(&["x"]), None);
    assert_eq!(out.code, 255);
    assert!(out.stderr.starts_with("can't run ssh: "), "{}", out.stderr);
}
