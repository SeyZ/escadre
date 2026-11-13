//! The agentless SSH transport (M2 spec §4). Every operation is one `ssh` invocation running a
//! POSIX `sh` command; nothing is copied to or left on the host except the managed files.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use escadre_provider::{Diagnostic, Error, FileSystem, ProviderContext, Result};

use crate::grammar::is_variable_name;
use crate::targets::Host;

/// What one `ssh` invocation gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SshOutput {
    pub code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `ssh` with `args`, writing `input` (or nothing) to its stdin, then closing it.
pub trait SshRunner: Send + Sync {
    fn run(&self, args: &[String], input: Option<&str>) -> SshOutput;

    /// What an error shows of `line`, a line the host wrote on stderr: the line itself unless
    /// the runner masks it. Asked only for a line an error is about to quote.
    fn show(&self, line: &str) -> String {
        line.to_string()
    }
}

impl<F> SshRunner for F
where
    F: Fn(&[String], Option<&str>) -> SshOutput + Send + Sync,
{
    fn run(&self, args: &[String], input: Option<&str>) -> SshOutput {
        self(args, input)
    }
}

/// How a runner shows a line a host wrote on stderr.
pub type ShowLine = Arc<dyn Fn(&str) -> String + Send + Sync>;

/// The system `ssh`, found on `PATH`.
pub struct SpawnSsh {
    program: OsString,
    hidden: Vec<String>,
    show: Option<ShowLine>,
}

impl SpawnSsh {
    /// Runs `program` instead of `ssh`.
    pub fn new(program: impl Into<OsString>) -> SpawnSsh {
        SpawnSsh {
            program: program.into(),
            hidden: Vec::new(),
            show: None,
        }
    }

    /// Starts `ssh` without these variables in its environment, so a `SendEnv` line in your ssh
    /// config can't forward a secret value.
    pub fn without_env(mut self, names: Vec<String>) -> SpawnSsh {
        self.hidden = names;
        self
    }

    /// Shows what a host wrote on stderr through `show`, so an error never quotes a secret value
    /// a host echoes back (M4 spec §2.4).
    pub fn masking(mut self, show: ShowLine) -> SpawnSsh {
        self.show = Some(show);
        self
    }
}

impl Default for SpawnSsh {
    fn default() -> SpawnSsh {
        SpawnSsh::new("ssh")
    }
}

impl SshRunner for SpawnSsh {
    /// A program that can't start gives exit code 255, so it reads as an unreachable host.
    fn run(&self, args: &[String], input: Option<&str>) -> SshOutput {
        let failed = |e: std::io::Error| SshOutput {
            code: 255,
            stdout: String::new(),
            stderr: format!("can't run ssh: {e}"),
        };
        let mut command = Command::new(&self.program);
        for name in &self.hidden {
            command.env_remove(name);
        }
        let mut child = match command
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(child) => child,
            Err(e) => return failed(e),
        };
        // Feed stdin from another thread so a large write never waits on a full stdout pipe.
        // ssh may exit before reading it all; that write error is expected.
        let writer = child.stdin.take().map(|mut stdin| {
            let input = input.unwrap_or_default().to_string();
            std::thread::spawn(move || {
                let _ = stdin.write_all(input.as_bytes());
            })
        });
        let output = child.wait_with_output();
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        match output {
            Ok(out) => SshOutput {
                code: out.status.code().unwrap_or(255),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            },
            Err(e) => failed(e),
        }
    }

    fn show(&self, line: &str) -> String {
        match &self.show {
            Some(show) => show(line),
            None => line.to_string(),
        }
    }
}

/// `s` in single quotes for `sh`, each `'` written as `'\''`.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// `-o BatchMode=yes -o ConnectTimeout=10`, the multiplexing options when `control_path` is set,
/// `-p`, `-i`, `-l` for the parts that are set, then `--`, the bare host and `command`.
pub fn ssh_args(host: &Host, command: &str, control_path: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = ["-o", "BatchMode=yes", "-o", "ConnectTimeout=10"]
        .map(String::from)
        .into();
    if let Some(path) = control_path {
        for option in [
            "ControlMaster=auto".to_string(),
            format!("ControlPath={path}"),
            "ControlPersist=60".to_string(),
        ] {
            args.push("-o".into());
            args.push(option);
        }
    }
    if let Some(port) = host.port {
        args.extend(["-p".into(), port.to_string()]);
    }
    if let Some(identity) = &host.identity {
        args.extend(["-i".into(), identity.clone()]);
    }
    if let Some(user) = &host.user {
        args.extend(["-l".into(), user.clone()]);
    }
    args.extend(["--".into(), host.host.clone(), command.into()]);
    args
}

/// Closes the multiplexed connection to `host`. `-p` and `-l` are passed because `%C` in the
/// control path hashes the port and the user.
pub fn ssh_exit_args(host: &Host, control_path: &str) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "-o".into(),
        format!("ControlPath={control_path}"),
        "-O".into(),
        "exit".into(),
    ];
    if let Some(port) = host.port {
        args.extend(["-p".into(), port.to_string()]);
    }
    if let Some(user) = &host.user {
        args.extend(["-l".into(), user.clone()]);
    }
    args.extend(["--".into(), host.host.clone()]);
    args
}

/// The files of one host, reached over `ssh`. Paths must be absolute.
pub struct SshFs {
    host: Host,
    run: Arc<dyn SshRunner>,
    control_path: Option<String>,
    contacted: AtomicBool,
    /// Set once the host is unreachable, so later operations fail fast instead of waiting
    /// for another connection timeout.
    unreachable: Mutex<Option<Error>>,
}

impl SshFs {
    pub fn new(host: Host, run: Arc<dyn SshRunner>, control_path: Option<String>) -> SshFs {
        SshFs {
            host,
            run,
            control_path,
            contacted: AtomicBool::new(false),
            unreachable: Mutex::new(None),
        }
    }

    pub fn host(&self) -> &Host {
        &self.host
    }

    /// Whether `ssh` ran for this host at least once.
    pub fn contacted(&self) -> bool {
        self.contacted.load(Ordering::Relaxed)
    }

    /// A command to try, or for a host no target lists any more, the way to forget it.
    fn unreachable_fix(&self) -> String {
        let host = &self.host;
        if host.unlisted {
            return format!(
                "if {} is gone for good, remove its resources from .escadre/state.json",
                host.key
            );
        }
        let mut dest = String::new();
        if let Some(port) = host.port {
            dest.push_str(&format!("-p {port} "));
        }
        if let Some(user) = &host.user {
            dest.push_str(&format!("{user}@"));
        }
        dest.push_str(&host.host);
        format!("check that ssh {dest} works without a password prompt")
    }

    /// Runs `command`; exit codes outside `expected` are errors (255 means unreachable).
    fn exec(&self, command: &str, input: Option<&str>, expected: &[i32]) -> Result<SshOutput> {
        let mut unreachable = self
            .unreachable
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(error) = &*unreachable {
            return Err(error.clone());
        }
        self.contacted.store(true, Ordering::Relaxed);
        let args = ssh_args(&self.host, command, self.control_path.as_deref());
        let out = self.run.run(&args, input);
        if expected.contains(&out.code) {
            return Ok(out);
        }
        let line = out
            .stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map_or_else(
                || format!("ssh exited with code {}", out.code),
                |line| self.run.show(line),
            );
        let key = &self.host.key;
        if out.code == 255 {
            let error = Error::from(
                Diagnostic::error("ssh/unreachable", format!("can't reach {key}: {line}"))
                    .with_fix(self.unreachable_fix())
                    .with_host(key),
            );
            *unreachable = Some(error.clone());
            return Err(error);
        }
        Err(
            Diagnostic::error("ssh/failed", format!("command failed on {key}: {line}"))
                .with_host(key)
                .into(),
        )
    }

    /// Writes a file atomically through a temp file, with optional mode 600 and directory 700.
    fn replace(&self, path: &str, content: &str, private: bool) -> Result<()> {
        let path = absolute(path)?;
        let dir = match path.rsplit_once('/') {
            Some(("", _)) | None => "/",
            Some((dir, _)) => dir,
        };
        let p = shell_quote(path);
        let temp = shell_quote(&format!("{path}.escadre-tmp"));
        let error_msg = shell_quote(&format!("{path}: is a directory"));
        let command = if private {
            format!(
                "if [ -d {p} ]; then echo {error_msg} >&2; exit 1; fi; umask 077 && mkdir -p {} && rm -f {temp} && (set -C && cat > {temp}) && mv -f {temp} {p} || {{ rm -f {temp}; exit 1; }}",
                shell_quote(dir)
            )
        } else {
            format!(
                "if [ -d {p} ]; then echo {error_msg} >&2; exit 1; fi; mkdir -p {} && cat > {temp} && mv -f {temp} {p} || {{ rm -f {temp}; exit 1; }}",
                shell_quote(dir)
            )
        };
        self.exec(&command, Some(content), &[0]).map(|_| ())
    }
}

fn absolute(path: &str) -> Result<&str> {
    if !path.starts_with('/') {
        return Err(Error::Message(format!("{path} isn't an absolute path")));
    }
    if path.ends_with('/') || path.contains("//") {
        return Err(Error::Message(format!("{path} isn't a normalized path")));
    }
    if path.split('/').any(|s| s == "." || s == "..") {
        return Err(Error::Message(format!("{path} isn't a normalized path")));
    }
    Ok(path)
}

/// The parents of `path` strictly inside `boundary`, nearest first.
fn parents_inside<'a>(path: &'a str, boundary: &str) -> Vec<&'a str> {
    let prefix = format!("{}/", boundary.trim_end_matches('/'));
    let mut parents = Vec::new();
    let mut current = path;
    while let Some((parent, _)) = current.rsplit_once('/') {
        if !parent.starts_with(&prefix) {
            break;
        }
        parents.push(parent);
        current = parent;
    }
    parents
}

impl FileSystem for SshFs {
    fn read(&self, path: &str) -> Result<Option<String>> {
        let p = shell_quote(absolute(path)?);
        let out = self.exec(
            &format!("if [ -f {p} ]; then cat {p}; else exit 44; fi"),
            None,
            &[0, 44],
        )?;
        Ok((out.code == 0).then_some(out.stdout))
    }

    fn write(&self, path: &str, content: &str) -> Result<()> {
        self.replace(path, content, false)
    }

    /// `umask 077` makes the file 600 and new directories 700; `set -C` makes the redirection
    /// fail if something (a planted symlink) appears at the temp path after the `rm`.
    fn write_private(&self, path: &str, content: &str) -> Result<()> {
        self.replace(path, content, true)
    }

    fn exists(&self, path: &str) -> Result<bool> {
        let p = shell_quote(absolute(path)?);
        let out = self.exec(
            &format!("if [ -e {p} ] || [ -L {p} ]; then exit 0; else exit 44; fi"),
            None,
            &[0, 44],
        )?;
        Ok(out.code == 0)
    }

    /// Names come back NUL-separated, hidden ones included, and are sorted here.
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        let p = shell_quote(absolute(path)?);
        let command = format!(
            r#"if [ -d {p} ] && [ -r {p} ]; then for f in {p}/* {p}/.[!.]* {p}/..?*; do [ -e "$f" ] || [ -L "$f" ] && printf '%s\0' "${{f##*/}}"; done; exit 0; else exit 44; fi"#
        );
        let out = self.exec(&command, None, &[0, 44])?;
        if out.code == 44 {
            return Ok(None);
        }
        let mut names: Vec<String> = out
            .stdout
            .split('\0')
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .collect();
        names.sort();
        Ok(Some(names))
    }

    fn remove(&self, path: &str, prune_up_to: Option<&str>) -> Result<()> {
        let path = absolute(path)?;
        let mut command = format!("rm -f {}", shell_quote(path));
        let parents = prune_up_to.map_or_else(Vec::new, |b| parents_inside(path, b));
        if !parents.is_empty() {
            let rmdirs: Vec<String> = parents
                .iter()
                .map(|dir| format!("rmdir {} 2>/dev/null", shell_quote(dir)))
                .collect();
            command = format!("{command} || exit 1; {}; exit 0", rmdirs.join(" && "));
        }
        self.exec(&command, None, &[0]).map(|_| ())
    }
}

/// The context of `fs`'s host, from one invocation: `$HOME`, then `K=<value>` for each key of
/// `env_keys` that is set there, then `?K` for each key of `presence_keys` that is set, so those
/// values never cross the connection. NUL-separated. Keys that aren't `^[A-Z_][A-Z0-9_]*$` are
/// never sent.
pub fn ssh_context<'a>(
    fs: &'a SshFs,
    env_keys: &[String],
    presence_keys: &[String],
) -> Result<ProviderContext<'a>> {
    let mut command = String::from(r#"printf '%s\0' "$HOME""#);
    for key in env_keys.iter().filter(|key| is_variable_name(key)) {
        command.push_str(&format!(
            r#"; if [ "${{{key}+x}}" = x ]; then printf '%s\0' "{key}=${key}"; fi"#
        ));
    }
    for key in presence_keys.iter().filter(|key| is_variable_name(key)) {
        command.push_str(&format!(
            r#"; if [ "${{{key}+x}}" = x ]; then printf '%s\0' '?{key}'; fi"#
        ));
    }
    let out = fs.exec(&command, None, &[0])?;
    let mut parts = out.stdout.split('\0');
    let home = parts.next().unwrap_or_default().to_string();
    if home.is_empty() || !home.starts_with('/') {
        return Err(Diagnostic::error(
            "ssh/failed",
            format!(
                "command failed on {}: $HOME isn't an absolute path",
                fs.host.key
            ),
        )
        .with_host(&fs.host.key)
        .into());
    }
    let mut env = BTreeMap::new();
    let mut env_present = BTreeSet::new();
    for part in parts {
        if let Some(key) = part.strip_prefix('?') {
            env_present.insert(key.to_string());
        } else if let Some((key, value)) = part.split_once('=') {
            env.insert(key.to_string(), value.to_string());
        }
    }
    Ok(ProviderContext {
        fs,
        home,
        env,
        env_present,
        http: None,
        account: None,
    })
}
