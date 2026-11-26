//! The agentless SSH transport (M2 spec §4). Every operation is one `ssh` invocation running a
//! POSIX `sh` command; nothing is copied to or left on the host except the managed files.

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::Duration;

use escadre_provider::{
    Diagnostic, DirEntry, EntryKind, Error, FileSystem, Probe, ProviderContext, Result,
    VersionOutput,
};

use crate::grammar::is_variable_name;
use crate::probe::{Deadline, Returned, answered, check_tool_name, drain};
use crate::shown::{self, Kind};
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

    /// M7: `run`, with `ssh` killed after `timeout`; `None` when it didn't finish in time. The
    /// default waits as long as `run` does.
    fn run_timed(
        &self,
        args: &[String],
        input: Option<&str>,
        _timeout: Duration,
    ) -> Option<SshOutput> {
        Some(self.run(args, input))
    }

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

    /// `ssh` with `args`, without the hidden variables, its output piped.
    fn spawn(&self, args: &[String], stdin: Stdio) -> std::io::Result<Child> {
        let mut command = Command::new(&self.program);
        for name in &self.hidden {
            command.env_remove(name);
        }
        command
            .args(args)
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
    }
}

/// Feeds `input` (or nothing) to `child`'s stdin from another thread, then closes it, so a large
/// write never waits on a full stdout pipe. ssh may exit before reading it all; that write error
/// is expected.
fn feed(child: &mut Child, input: Option<&str>) -> Option<JoinHandle<()>> {
    child.stdin.take().map(|mut stdin| {
        let input = input.unwrap_or_default().to_string();
        std::thread::spawn(move || {
            let _ = stdin.write_all(input.as_bytes());
        })
    })
}

/// What `ssh` gives when it can't run: exit code 255, so it reads as an unreachable host.
fn cant_run(e: std::io::Error) -> SshOutput {
    SshOutput {
        code: 255,
        stdout: String::new(),
        stderr: format!("can't run ssh: {e}"),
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
        let mut child = match self.spawn(args, Stdio::piped()) {
            Ok(child) => child,
            Err(e) => return cant_run(e),
        };
        let writer = feed(&mut child, input);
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
            Err(e) => cant_run(e),
        }
    }

    /// `run`, with stdin closed when there's no `input`. One deadline covers the run and the read
    /// of its output: `ssh` is killed once it passes, and output still open by then (something
    /// `ssh` started holds it) is `None` too. The stdin writer is never waited for.
    fn run_timed(
        &self,
        args: &[String],
        input: Option<&str>,
        timeout: Duration,
    ) -> Option<SshOutput> {
        let stdin = if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        };
        let mut child = match self.spawn(args, stdin) {
            Ok(child) => child,
            Err(e) => return Some(cant_run(e)),
        };
        let deadline = Deadline::after(timeout);
        feed(&mut child, input);
        let stdout = drain(child.stdout.take());
        let stderr = drain(child.stderr.take());
        let Ok(Some(status)) = deadline.wait(&mut child) else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        Some(SshOutput {
            code: status.code().unwrap_or(255),
            stdout: deadline.collect(&stdout)?,
            stderr: deadline.collect(&stderr)?,
        })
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

/// `-o BatchMode=yes -o ConnectTimeout=10`, keepalives that end the run within about a minute
/// when a connected host stops answering (`ServerAliveInterval=15`, `ServerAliveCountMax=4`), the
/// multiplexing options when `control_path` is set, `-p`, `-i`, `-l` for the parts that are set,
/// then `--`, the bare host and `command`.
pub fn ssh_args(host: &Host, command: &str, control_path: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = [
        "-o",
        "BatchMode=yes",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=4",
    ]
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

    /// The host's key as errors name it: a host only the state names (`unlisted`) is shown as
    /// `shown` shows a value read from the state (DECISIONS 160 (b)).
    fn shown_key(&self) -> String {
        match self.host.unlisted {
            true => shown::name(Kind::Host, &self.host.key),
            false => self.host.key.clone(),
        }
    }

    /// A command to try, or for a host no target lists any more, the way to forget it.
    fn unreachable_fix(&self) -> String {
        let host = &self.host;
        if host.unlisted {
            return format!(
                "if {} is gone for good, remove its resources from .escadre/state.json",
                self.shown_key()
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

    /// The unreachable cache, held for one invocation, and the arguments that run `command`.
    /// Fails at once when the host was already unreachable.
    fn begin(&self, command: &str) -> Result<(MutexGuard<'_, Option<Error>>, Vec<String>)> {
        let unreachable = self
            .unreachable
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(error) = &*unreachable {
            return Err(error.clone());
        }
        self.contacted.store(true, Ordering::Relaxed);
        let args = ssh_args(&self.host, command, self.control_path.as_deref());
        Ok((unreachable, args))
    }

    /// Runs `command`; exit codes outside `expected` are errors (255 means unreachable).
    fn exec(&self, command: &str, input: Option<&str>, expected: &[i32]) -> Result<SshOutput> {
        let (mut unreachable, args) = self.begin(command)?;
        let out = self.run.run(&args, input);
        if expected.contains(&out.code) {
            return Ok(out);
        }
        Err(self.failure(&out, &mut unreachable))
    }

    /// M7: `command` with `ssh` killed after `timeout` (`Ok(None)`); exit codes `expected`
    /// refuses are errors (255 means unreachable).
    fn exec_timed(
        &self,
        command: &str,
        expected: impl Fn(i32) -> bool,
        timeout: Duration,
    ) -> Result<Option<SshOutput>> {
        let (mut unreachable, args) = self.begin(command)?;
        match self.run.run_timed(&args, None, timeout) {
            None => Ok(None),
            Some(out) if expected(out.code) => Ok(Some(out)),
            Some(out) => Err(self.failure(&out, &mut unreachable)),
        }
    }

    /// M7: `exec` within `SSH_VERSION_TIMEOUT`. No answer by then is `ssh/failed`, never
    /// remembered: the host may answer the next command.
    fn exec_bounded(&self, command: &str, expected: &[i32]) -> Result<SshOutput> {
        let key = self.shown_key();
        self.exec_timed(
            command,
            |code| expected.contains(&code),
            SSH_VERSION_TIMEOUT,
        )?
        .ok_or_else(|| {
            Diagnostic::error(
                "ssh/failed",
                format!(
                    "command failed on {key}: no answer within {} seconds",
                    SSH_VERSION_TIMEOUT.as_secs()
                ),
            )
            .with_host(&key)
            .into()
        })
    }

    /// `ssh/unreachable` for exit 255 (remembered, so every later call fails the same way),
    /// `ssh/failed` otherwise.
    fn failure(&self, out: &SshOutput, unreachable: &mut Option<Error>) -> Error {
        let line = out
            .stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .map_or_else(
                || format!("ssh exited with code {}", out.code),
                |line| self.run.show(line),
            );
        let key = self.shown_key();
        // ssh repeats the host it was given, which may be one only the state names.
        let line = line.replace(&self.host.key, &key);
        if out.code == 255 {
            let error = Error::from(
                Diagnostic::error("ssh/unreachable", format!("can't reach {key}: {line}"))
                    .with_fix(self.unreachable_fix())
                    .with_host(&key),
            );
            *unreachable = Some(error.clone());
            return error;
        }
        Diagnostic::error("ssh/failed", format!("command failed on {key}: {line}"))
            .with_host(&key)
            .into()
    }

    /// M7: `ssh … true` (`doctor`'s check 4): `Ok` when the host answers in time.
    pub fn answers(&self) -> Result<()> {
        self.exec_bounded("true", &[0]).map(drop)
    }

    /// Writes a file atomically through a temp file created exclusively (so a link planted at the
    /// temp path is never followed), with optional mode 600 and directory 700.
    fn replace(&self, path: &str, content: &str, private: bool) -> Result<()> {
        let path = absolute(path)?;
        let dir = match path.rsplit_once('/') {
            Some(("", _)) | None => "/",
            Some((dir, _)) => dir,
        };
        let p = shell_quote(path);
        let temp = shell_quote(&format!("{path}.escadre-tmp"));
        let error_msg = shell_quote(&format!("{path}: is a directory"));
        // A private file is 600. Any other keeps the mode of the file it replaces, read from
        // `ls` (portable, unlike `stat`) and given to `chmod` in symbolic form: the permission bits
        // only, `s` and `t` read as `x` (DECISIONS 180 (b)).
        let (umask, keep) = match private {
            true => ("umask 077 && ", String::new()),
            false => (
                "",
                format!(
                    " && {{ [ ! -f {p} ] || {{ m=$(ls -lLd -- {p} | cut -c2-10) && chmod \"u=$(printf %s \"$m\" | cut -c1-3 | tr st xx | tr -d 'ST-'),g=$(printf %s \"$m\" | cut -c4-6 | tr st xx | tr -d 'ST-'),o=$(printf %s \"$m\" | cut -c7-9 | tr st xx | tr -d 'ST-')\" {temp}; }}; }}"
                ),
            ),
        };
        let command = format!(
            "if [ -d {p} ]; then echo {error_msg} >&2; exit 1; fi; {umask}mkdir -p {} && rm -f {temp} && (set -C && cat > {temp}){keep} && mv -f {temp} {p} || {{ rm -f {temp}; exit 1; }}",
            shell_quote(dir)
        );
        self.exec(&command, Some(content), &[0]).map(|_| ())
    }
}

/// `absolute`, or `/` itself, where every ancestor walk ends (M8 spec §2.5): for reads only, so
/// nothing ever writes or removes the root.
fn readable(path: &str) -> Result<&str> {
    if path == "/" {
        return Ok(path);
    }
    absolute(path)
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
        let p = shell_quote(readable(path)?);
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
        let p = shell_quote(readable(path)?);
        let out = self.exec(
            &format!("if [ -e {p} ] || [ -L {p} ]; then exit 0; else exit 44; fi"),
            None,
            &[0, 44],
        )?;
        Ok(out.code == 0)
    }

    /// Names come back NUL-separated, hidden ones included, and are sorted here.
    fn list_dir(&self, path: &str) -> Result<Option<Vec<String>>> {
        let p = shell_quote(readable(path)?);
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

    /// M7: kinds come back as `l/`, `d/`, `f/` or `o/` before each NUL-separated name, symlinks
    /// first so they're never followed (broken ones included), and are sorted here. A directory
    /// that can't be read or searched is an error (exit 45), never an empty listing, and so is
    /// output that isn't a listing (a login shell's banner, a name holding `/`).
    fn entries(&self, path: &str) -> Result<Option<Vec<DirEntry>>> {
        let path = readable(path)?;
        let p = shell_quote(path);
        let command = format!(
            r#"if [ -d {p} ]; then {{ [ -r {p} ] && [ -x {p} ]; }} || exit 45; for f in {p}/* {p}/.[!.]* {p}/..?*; do n="${{f##*/}}"; if [ -L "$f" ]; then printf 'l/%s\0' "$n"; elif [ -d "$f" ]; then printf 'd/%s\0' "$n"; elif [ -f "$f" ]; then printf 'f/%s\0' "$n"; elif [ -e "$f" ]; then printf 'o/%s\0' "$n"; fi; done; exit 0; else exit 44; fi"#
        );
        let out = self.exec(&command, None, &[0, 44, 45])?;
        match out.code {
            44 => return Ok(None),
            45 => {
                return Err(Error::Message(format!(
                    "can't list {path}: permission denied"
                )));
            }
            _ => {}
        }
        let unexpected = || Error::Message(format!("can't list {path}: unexpected output"));
        let mut entries = out
            .stdout
            .split('\0')
            .filter(|item| !item.is_empty())
            .map(|item| {
                let (kind, name) = item.split_once('/').ok_or_else(unexpected)?;
                let kind = match kind {
                    "l" => EntryKind::Symlink,
                    "d" => EntryKind::Dir,
                    "f" => EntryKind::File,
                    "o" => EntryKind::Other,
                    _ => return Err(unexpected()),
                };
                if name.is_empty() || name.contains('/') || name == "." || name == ".." {
                    return Err(unexpected());
                }
                Ok(DirEntry::new(name, kind))
            })
            .collect::<Result<Vec<_>>>()?;
        entries.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
        Ok(Some(entries))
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
/// never sent. Its `system_root` is `/`: `HostPool` sets this machine's.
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
        let key = fs.shown_key();
        return Err(Diagnostic::error(
            "ssh/failed",
            format!("command failed on {key}: $HOME isn't an absolute path"),
        )
        .with_host(&key)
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
        system_root: "/".into(),
        state: None,
    })
}

/// How long the SSH probe's `--version` may take, `ssh` included; `which` and `answers` get as
/// long.
pub(crate) const SSH_VERSION_TIMEOUT: Duration = Duration::from_secs(15);

/// One host's probe, for one `detect` (M7 spec §3.1): each call is one `ssh` invocation, and
/// `version` runs only paths `which` returned.
pub struct SshProbe<'a> {
    fs: &'a SshFs,
    returned: Returned,
}

impl<'a> SshProbe<'a> {
    pub fn new(fs: &'a SshFs) -> SshProbe<'a> {
        SshProbe {
            fs,
            returned: Returned::default(),
        }
    }
}

impl Probe for SshProbe<'_> {
    /// `command -v -- <name>`, `name` checked before anything is sent; an output that isn't one
    /// absolute, normalized path is not found, so `version` only ever runs a path M2 would send.
    fn which(&self, name: &str) -> Result<Option<String>> {
        check_tool_name(name)?;
        let out = self
            .fs
            .exec_bounded(&format!("command -v -- {name}"), &[0, 1, 127])?;
        let path = out.stdout.strip_suffix('\n').unwrap_or(&out.stdout);
        let found = (out.code == 0 && !path.contains('\n') && absolute(path).is_ok())
            .then(|| path.to_string());
        Ok(self.returned.remember(found))
    }

    /// `<path> --version` in a fresh temp directory that is its `HOME`, removed on exit, with an
    /// environment of `PATH` and `HOME` only, stdin from `/dev/null` and stderr discarded;
    /// `ssh` is killed after 15 seconds. The tool's own exit 255 comes back as 254, so only
    /// `ssh`'s 255 reads as an unreachable host.
    fn version(&self, path: &str) -> Result<VersionOutput> {
        self.returned.check(path)?;
        let command = format!(
            r#"d=$(mktemp -d) && trap 'cd / && rm -rf "$d"' EXIT HUP INT TERM && cd "$d" && env -i PATH="$PATH" HOME="$d" {} --version </dev/null 2>/dev/null || {{ s=$?; [ "$s" -ne 255 ] || s=254; exit "$s"; }}"#,
            shell_quote(path)
        );
        let any_but_ssh_failing = |code| code != 255;
        Ok(
            match self
                .fs
                .exec_timed(&command, any_but_ssh_failing, SSH_VERSION_TIMEOUT)?
            {
                None => VersionOutput::TimedOut,
                Some(out) if out.code == 0 => answered(&out.stdout),
                Some(out) => VersionOutput::Exited(out.code),
            },
        )
    }
}
