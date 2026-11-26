//! Running git for the shared state (M9 spec §7.4): every call gets the same fixed options and
//! only an allowlisted environment (DECISIONS 131 (1)), so no secret and no caller's git context
//! reaches it, and its output is captured, never printed. Then the checks every git-backed
//! command starts with: the version (G1), the repository (G2) and the remote (G3).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;

use escadre_provider::kit::import::{NOT_SHOWN, looks_secret};
use escadre_provider::{Diagnostic, Error, Result};

use crate::grammar::is_name;
use crate::probe::find_executable;

mod store;

pub use store::{GitStore, doctor_locked};

/// What one git call gave.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitOutput {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

pub trait GitRunner: Send + Sync {
    /// Runs git with the fixed options and environment of §7.4. Err only when git can't be
    /// started (`state/no-git`).
    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<GitOutput>;
}

impl<R: GitRunner + ?Sized> GitRunner for &R {
    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<GitOutput> {
        (**self).run(args, input)
    }
}

impl<R: GitRunner + ?Sized> GitRunner for Box<R> {
    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<GitOutput> {
        (**self).run(args, input)
    }
}

impl<R: GitRunner + ?Sized> GitRunner for Arc<R> {
    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<GitOutput> {
        (**self).run(args, input)
    }
}

/// The `-c` options of every call: no repository found by discovery unless it's a `.git`
/// (so a committed folder that looks like a git dir is never read, DECISIONS 135), no
/// filesystem monitor command, no local hook, no signing, no maintenance. And git compares every
/// stat field, the change time included, before it takes a file as unchanged without reading
/// it, whatever the local config says (DECISIONS 147 (d)).
const FIXED_OPTIONS: [&str; 10] = [
    "safe.bareRepository=explicit",
    "core.fsmonitor=false",
    "core.hooksPath=/dev/null",
    "gc.auto=0",
    "maintenance.auto=false",
    "commit.gpgSign=false",
    "push.gpgSign=false",
    "protocol.version=2",
    "core.checkStat=default",
    "core.trustctime=true",
];

/// The only variables of the environment it's handed that git gets (DECISIONS 131 (1), 135 (d),
/// (g), 136 (c)). Names are exact, except `LC_`, which stands for every `LC_*`. So no secret, no
/// `ANTHROPIC_*` and none of §7.4's `GIT_DIR`, `GIT_CONFIG_PARAMETERS`, `GIT_CONFIG_KEY_<n>`, …
/// ever reach git, and neither does a variable no hide list can know of.
pub const GIT_ENV_ALLOWLIST: &[&str] = &[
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
];

/// Set on every call over whatever was handed: git fails instead of prompting, and only these
/// transports run, so `ext::` never starts a command (DECISIONS 130 (f)).
/// And in a partial clone, git never fetches a missing object by itself, so a reading command
/// fetches nothing it didn't ask for (DECISIONS 145 (e); git before 2.44 ignores it).
const ALWAYS_SET: [(&str, &str); 4] = [
    ("GIT_TERMINAL_PROMPT", "0"),
    ("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh"),
    ("GIT_PROTOCOL_FROM_USER", "0"),
    ("GIT_NO_LAZY_FETCH", "1"),
];

/// Who `commit-tree` names as author and committer.
const IDENTITY: [(&str, &str); 4] = [
    ("GIT_AUTHOR_NAME", "escadre"),
    ("GIT_AUTHOR_EMAIL", "escadre@invalid"),
    ("GIT_COMMITTER_NAME", "escadre"),
    ("GIT_COMMITTER_EMAIL", "escadre@invalid"),
];

fn allowed(name: &str) -> bool {
    name.starts_with("LC_") || GIT_ENV_ALLOWLIST.contains(&name)
}

/// The `git` found on the `PATH` of the environment it's given, run in the config dir. It never
/// reads this process's environment.
pub struct SpawnGit {
    dir: PathBuf,
    program: Option<PathBuf>,
    env: BTreeMap<String, String>,
}

impl SpawnGit {
    /// Runs the first `git` on `env`'s `PATH` with the allowlisted part of `env`, minus `scrub`
    /// (the materialized variables and account keys in use).
    pub fn new(config_dir: &Path, env: BTreeMap<String, String>, scrub: Vec<String>) -> SpawnGit {
        let program = env
            .get("PATH")
            .and_then(|path| find_executable(OsStr::new(path), "git"));
        let env = env
            .into_iter()
            .filter(|(name, _)| allowed(name) && !scrub.contains(name))
            .collect();
        SpawnGit {
            dir: config_dir.to_path_buf(),
            program,
            env,
        }
    }
}

impl GitRunner for SpawnGit {
    /// `git -C <dir> -c … <args>` in a new session, stdin the input or empty, stdout and stderr
    /// captured. A run ended by a signal, or one Escadre couldn't wait for, has code -1.
    fn run(&self, args: &[&str], input: Option<&[u8]>) -> Result<GitOutput> {
        let Some(program) = &self.program else {
            return Err(no_git());
        };
        let mut command = Command::new(program);
        command.arg("-C").arg(&self.dir);
        for option in FIXED_OPTIONS {
            command.args(["-c", option]);
        }
        command
            .args(args)
            .env_clear()
            .envs(&self.env)
            .envs(ALWAYS_SET);
        if args.first() == Some(&"commit-tree") {
            command.envs(IDENTITY);
        }
        without_terminal(&mut command);
        let stdin = if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        };
        let mut child = command
            .stdin(stdin)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|_| no_git())?;
        // Fed from another thread so a large input never waits on a full stdout pipe; git may
        // exit before reading it all, and that write error is expected.
        let writer = child.stdin.take().map(|mut stdin| {
            let input = input.unwrap_or_default().to_vec();
            std::thread::spawn(move || {
                let _ = stdin.write_all(&input);
            })
        });
        let output = child.wait_with_output();
        if let Some(writer) = writer {
            let _ = writer.join();
        }
        Ok(match output {
            Ok(out) => GitOutput {
                code: out.status.code().unwrap_or(-1),
                stdout: out.stdout,
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
            },
            Err(e) => GitOutput {
                code: -1,
                stdout: Vec::new(),
                stderr: format!("can't wait for git: {e}"),
            },
        })
    }
}

/// Starts the command in a new session, so neither git nor the `ssh` it spawns has a
/// controlling terminal and nothing can prompt on `/dev/tty` (DECISIONS 135 (f)). A remote
/// that never answers is bounded by the CI job's timeout.
#[cfg(unix)]
#[allow(unsafe_code)]
fn without_terminal(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe extern "C" {
        fn setsid() -> i32;
    }
    // SAFETY: the closure runs in the forked child before exec and only calls `setsid`, which
    // is async-signal-safe, and reads errno.
    unsafe {
        command.pre_exec(|| {
            if setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

#[cfg(not(unix))]
fn without_terminal(_command: &mut Command) {}

/// A git-backend state error: path `["state"]`, which the CLI locates in `escadre.yaml`.
fn state_error(code: &str, message: impl Into<String>, fix: impl Into<String>) -> Error {
    Diagnostic::error(code, message)
        .with_fix(fix)
        .with_path(vec!["state".into()])
        .into()
}

/// 40 or 64 lowercase hex digits, as git prints an object id. Every oid read from git's output
/// is checked with it before it becomes an argument (DECISIONS 137 (f)), so a remote can't hand
/// git an option.
fn is_oid(text: &str) -> bool {
    matches!(text.len(), 40 | 64) && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn no_git() -> Error {
    state_error(
        "state/no-git",
        "state.backend is git, but git isn't installed",
        "install git 2.38 or newer",
    )
}

/// The `<line>` of a git failure (§7.4): the first non-empty stderr line that doesn't start with
/// `remote:`, without a leading `fatal: ` or `error: `; when every line starts with `remote:`,
/// the first one, prefix kept; empty when stderr has no line. Every URL's userinfo becomes
/// `***`, and the line is sanitized (`sanitize_line`). Secret values are the CLI masker's to
/// hide: `GitStore::masking` hands it the line before it's cut.
pub fn git_line(stderr: &str) -> String {
    masked_git_line(stderr, &unmasked)
}

/// `git_line`, its text masked with `mask` before it's judged and cut (`shown_line`).
pub(crate) fn masked_git_line(stderr: &str, mask: &dyn Fn(&str) -> String) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let line = match lines.iter().find(|l| !l.starts_with("remote:")) {
        Some(line) => ["fatal: ", "error: "]
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix))
            .unwrap_or(line),
        None => lines.first().copied().unwrap_or_default(),
    };
    shown_line(line, mask)
}

/// What a line is masked with when nothing masks it.
pub(crate) fn unmasked(line: &str) -> String {
    line.to_string()
}

/// One line of git or remote text as messages show it (DECISIONS 135 (e), 136 (d), 140 (a),
/// 145 (d)): without its hidden characters (`sanitize_line`'s), then masked with `mask` (the
/// values Escadre knows, `${NAME}`), every URL's userinfo `***`, and judged whole: a line that
/// still looks like it holds a secret isn't shown. It's judged without its URLs' userinfo, which
/// is hidden already (a URL with one always looks like a credential). Only then is it cut, so
/// neither a value nor a userinfo nor a token across character 200 is shown in part, and a hidden
/// character can't split a value past the masker or a token past `looks_secret`.
pub(crate) fn shown_line(line: &str, mask: &dyn Fn(&str) -> String) -> String {
    let line = mask(&strip_unprintable(line));
    if looks_secret(&replace_userinfo(&line, "")) {
        return format!("what git printed {NOT_SHOWN}");
    }
    hide_userinfo(&line).chars().take(LINE_MAX).collect()
}

/// The most characters a git line keeps.
const LINE_MAX: usize = 200;

/// A line of git or remote text made safe to print (DECISIONS 135 (e), 137 (d), 142 (a)):
/// without C0 and C1 control characters (ESC, CR, BEL, DEL, …), so a remote can't send terminal
/// escapes, without format characters (bidi overrides and isolates, zero-width ones) and the
/// other characters that render as nothing (default-ignorable code points, line and paragraph
/// separators, private use), so it can't reorder or hide text in a log or a comment or split a
/// token past `looks_secret`, and at most 200 characters long, so it can't flood a log.
pub fn sanitize_line(line: &str) -> String {
    strip_unprintable(line).chars().take(LINE_MAX).collect()
}

/// `line` as `sanitize_line` shows it, or `None` when it looks like a secret once its hidden
/// characters are gone. It's judged whole, before the cut, so a token across character 200 isn't
/// shown in part (DECISIONS 136 (d), 145 (d)).
pub(crate) fn shown_unless_secret(line: &str) -> Option<String> {
    let line = strip_unprintable(line);
    (!looks_secret(&line)).then(|| line.chars().take(LINE_MAX).collect())
}

/// An agent name read from the state, which a hand or another run may have written, as
/// messages show it: sanitized, and hidden when it then looks like a secret (DECISIONS 153 (c)).
/// A name the config gives is shown as it is, since its grammar keeps it plain.
pub(crate) fn shown_agent(name: &str) -> String {
    shown_unless_secret(name).unwrap_or_else(|| format!("an agent {NOT_SHOWN}"))
}

/// A provider read from the state, as messages show it: only when it's a provider name
/// (`@escadre/<name>` or a plugin's name), else `another provider` (DECISIONS 153 (e)).
pub(crate) fn shown_provider(provider: &str) -> &str {
    let named = is_name(provider) || provider.strip_prefix("@escadre/").is_some_and(is_name);
    if named { provider } else { "another provider" }
}

/// Whether `text` holds nothing `sanitize_line` strips: no control, format or other invisible
/// character.
pub(crate) fn is_printable(text: &str) -> bool {
    !text
        .chars()
        .any(|c| c.is_control() || is_format(c) || is_invisible(c))
}

fn strip_unprintable(line: &str) -> String {
    line.chars()
        .filter(|c| !c.is_control() && !is_format(*c) && !is_invisible(*c))
        .collect()
}

/// Characters outside Cf that render as nothing: the rest of Unicode's
/// `Default_Ignorable_Code_Point` set (combining grapheme joiner, Hangul fillers, variation
/// selectors, tags, …), the line and paragraph separators (Zl, Zp) and private use (Co).
fn is_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{34f}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{2028}'..='\u{2029}'
            | '\u{2065}'
            | '\u{3164}'
            | '\u{e000}'..='\u{f8ff}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fff8}'
            | '\u{e0000}'..='\u{e0fff}'
            | '\u{f0000}'..='\u{ffffd}'
            | '\u{100000}'..='\u{10fffd}'
    )
}

/// Unicode's format characters (general category Cf).
fn is_format(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{600}'..='\u{605}'
            | '\u{61c}'
            | '\u{6dd}'
            | '\u{70f}'
            | '\u{890}'..='\u{891}'
            | '\u{8e2}'
            | '\u{180e}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{110bd}'
            | '\u{110cd}'
            | '\u{13430}'..='\u{1343f}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0001}'
            | '\u{e0020}'..='\u{e007f}'
    )
}

/// `scheme://user:password@host/…` becomes `scheme://***@host/…`. The authority ends at the
/// first `/`, `?` or `#` (RFC 3986), whitespace or a quote.
fn hide_userinfo(line: &str) -> String {
    replace_userinfo(line, "***@")
}

/// `line` with every URL's userinfo and its `@` replaced by `with`.
fn replace_userinfo(line: &str, with: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(at) = rest.find("://") {
        let (before, after) = rest.split_at(at + 3);
        out.push_str(before);
        let end = after
            .find(|c: char| {
                matches!(c, '/' | '?' | '#' | '\'' | '"' | '`' | '<' | '>') || c.is_whitespace()
            })
            .unwrap_or(after.len());
        let (authority, tail) = after.split_at(end);
        match authority.rfind('@') {
            Some(i) if i > 0 => {
                out.push_str(with);
                out.push_str(&authority[i + 1..]);
            }
            _ => out.push_str(authority),
        }
        rest = tail;
    }
    out.push_str(rest);
    out
}

/// G1, once per run: `git version` must print `git version X.Y…` with `X.Y` at least 2.38
/// (`state/git-version`). Only the word after `git version ` counts, so Apple's
/// `git version 2.50.1 (Apple Git-155)` is 2.50.1. A git that fails or prints anything else is
/// `state/no-git`.
pub fn check_git_version(run: &dyn GitRunner) -> Result<()> {
    let out = run.run(&["version"], None)?;
    if out.code != 0 {
        return Err(no_git());
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let version = stdout
        .lines()
        .next()
        .and_then(|line| line.strip_prefix("git version "))
        .and_then(|rest| rest.split_whitespace().next());
    let Some((version, found)) = version.and_then(|v| Some((v, major_minor(v)?))) else {
        return Err(no_git());
    };
    // 2.38 is the first git that knows `safe.bareRepository`.
    if found < (2, 38) {
        return Err(state_error(
            "state/git-version",
            format!("state.backend git needs git 2.38 or newer (found {version})"),
            "upgrade git",
        ));
    }
    Ok(())
}

/// The leading numbers of the first two dot-separated parts: `2.39.5` and `2.39rc0` give 2, 39.
fn major_minor(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.split('.');
    let mut number = || {
        let part = parts.next()?;
        let digits = part.bytes().take_while(u8::is_ascii_digit).count();
        part[..digits].parse().ok()
    };
    Some((number()?, number()?))
}

/// Where the config dir sits in its repository (G2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoInfo {
    /// The working tree's top level, as git prints it (symlinks resolved).
    pub top_level: PathBuf,
    /// The config dir's path from the top level, with a trailing `/`; empty at the top.
    pub prefix: String,
    /// Whether the clone is shallow.
    pub shallow: bool,
}

/// G2, once: `rev-parse --git-dir --show-toplevel --show-prefix --is-shallow-repository`. A
/// failure, an answer that isn't those four lines, or a git dir that isn't the work tree's own
/// `.git` (`own_git_dir`) is `state/not-a-repo`, naming `config_file` (the config file's name).
pub fn repo_info(run: &dyn GitRunner, config_file: &str) -> Result<RepoInfo> {
    let out = run.run(
        &[
            "rev-parse",
            "--git-dir",
            "--show-toplevel",
            "--show-prefix",
            "--is-shallow-repository",
        ],
        None,
    )?;
    if out.code != 0 {
        return Err(not_a_repo(config_file));
    }
    let mut lines = out.stdout.split(|b| *b == b'\n');
    let (Some(git_dir), Some(top_level), Some(prefix), Some(shallow)) =
        (lines.next(), lines.next(), lines.next(), lines.next())
    else {
        return Err(not_a_repo(config_file));
    };
    let shallow = match shallow {
        b"true" => true,
        b"false" => false,
        _ => return Err(not_a_repo(config_file)),
    };
    if top_level.is_empty() {
        return Err(not_a_repo(config_file));
    }
    let top_level = PathBuf::from(OsStr::from_bytes(top_level));
    let prefix = String::from_utf8_lossy(prefix).into_owned();
    // A relative git dir is relative to the config dir, the top level plus the prefix.
    let git_dir = top_level.join(&prefix).join(OsStr::from_bytes(git_dir));
    if !own_git_dir(&top_level, &git_dir) {
        return Err(not_a_repo(config_file));
    }
    Ok(RepoInfo {
        top_level,
        prefix,
        shallow,
    })
}

/// Whether `git_dir` is the work tree's own: `<top level>/.git` when that's a directory, or the
/// directory in `<common dir>/worktrees/` a `.git` file names (a linked worktree). Anything else,
/// such as a committed folder an older git took for a repository, is refused (DECISIONS 135 (c)).
fn own_git_dir(top_level: &Path, git_dir: &Path) -> bool {
    let Ok(git_dir) = git_dir.canonicalize() else {
        return false;
    };
    let dot_git = top_level.join(".git");
    if dot_git.is_dir() {
        return dot_git.canonicalize().is_ok_and(|own| own == git_dir);
    }
    let Ok(file) = std::fs::read_to_string(&dot_git) else {
        return false;
    };
    let Some(target) = file.trim_end().strip_prefix("gitdir: ") else {
        return false;
    };
    top_level
        .join(target)
        .canonicalize()
        .is_ok_and(|named| named == git_dir)
        && git_dir.parent().and_then(Path::file_name) == Some(OsStr::new("worktrees"))
}

fn not_a_repo(config_file: &str) -> Error {
    state_error(
        "state/not-a-repo",
        format!("{config_file} isn't in a git repository, so its state can't be kept in git"),
        format!(
            "run Escadre from a checkout of your repository, or remove state from {config_file}"
        ),
    )
}

/// G3, once, before any call that talks to the remote: when `remote` is a remote name
/// (`/^[A-Za-z0-9][A-Za-z0-9._-]*$/`), `remote get-url <remote>` must succeed
/// (`state/unknown-remote`). A path or a `file://` URL runs nothing, and must not lie inside
/// `repo`'s work tree (`state/bad-remote`, DECISIONS 137 (a)): git doesn't hand its `-c` options
/// to a local `receive-pack`, so pushing there would run hooks a pull request can commit. A path
/// starting with `~` is refused too (DECISIONS 138), since git expands it where Escadre can't
/// check. Any other URL runs nothing.
pub fn check_remote(run: &dyn GitRunner, repo: &RepoInfo, remote: &str) -> Result<()> {
    if !is_remote_name(remote) {
        return match local_path(remote) {
            Some(path) if starts_with_a_tilde(&path) => Err(state_error(
                "state/bad-remote",
                "state.remote starts with ~, and git expands that to a folder Escadre can't check",
                "write the full path, or use a remote name like origin",
            )),
            Some(path) if inside_work_tree(repo, &path) => Err(state_error(
                "state/bad-remote",
                "state.remote is inside your checkout, so a pull request could change the hooks git runs when it pushes there",
                "keep that repository outside your checkout, or use a remote name like origin",
            )),
            _ => Ok(()),
        };
    }
    let out = run.run(&["remote", "get-url", remote], None)?;
    if out.code != 0 {
        return Err(state_error(
            "state/unknown-remote",
            format!("this repository has no remote named \"{remote}\""),
            format!("add it with git remote add {remote} <url>, or set state.remote"),
        ));
    }
    Ok(())
}

fn is_remote_name(remote: &str) -> bool {
    let mut bytes = remote.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// The path git uses for a local `remote`, as git reads it: a `file://` URL's path (percent-decoded,
/// from the first `/` after the host, which git ignores), or a path (no `:`, or a `/` before the
/// first one). `None` for any other URL, a `host:path` or a `<transport>::` address.
fn local_path(remote: &str) -> Option<PathBuf> {
    if remote
        .get(..7)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file://"))
    {
        let decoded = percent_decode(&remote[7..]);
        let slash = decoded.iter().position(|b| *b == b'/')?;
        return Some(PathBuf::from(OsStr::from_bytes(&decoded[slash..])));
    }
    let local = match (remote.find(':'), remote.find('/')) {
        (None, _) => true,
        (Some(colon), slash) => slash.is_some_and(|slash| slash < colon),
    };
    local.then(|| PathBuf::from(remote))
}

/// Whether git expands `path` as `~` (HOME) or `~user` (that user's home), which Escadre doesn't
/// try to match (DECISIONS 138). A `file://` path starts with `/`, which git never expands.
fn starts_with_a_tilde(path: &Path) -> bool {
    path.as_os_str().as_bytes().starts_with(b"~")
}

/// `%XX` (two hex digits) becomes its byte; anything else stays.
fn percent_decode(text: &str) -> Vec<u8> {
    let digit = |b: u8| (b as char).to_digit(16).unwrap_or_default() as u8;
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes();
    loop {
        match rest {
            [b'%', hi, lo, tail @ ..] if hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit() => {
                out.push((digit(*hi) << 4) | digit(*lo));
                rest = tail;
            }
            [byte, tail @ ..] => {
                out.push(*byte);
                rest = tail;
            }
            [] => return out,
        }
    }
}

/// Whether `path` (relative to the config dir) really lies in `repo`'s work tree, both resolved
/// with symlinks followed (`resolve`).
fn inside_work_tree(repo: &RepoInfo, path: &Path) -> bool {
    let top_level = resolve(&repo.top_level);
    resolve(&repo.top_level.join(&repo.prefix).join(path)).starts_with(top_level)
}

/// `path` with every symlink resolved: the canonical form of its longest part that exists, then
/// the rest, whose `..` steps are taken by name since nothing there exists to follow.
fn resolve(path: &Path) -> PathBuf {
    let parts: Vec<Component> = path.components().collect();
    for n in (1..=parts.len()).rev() {
        let Ok(mut found) = parts[..n].iter().collect::<PathBuf>().canonicalize() else {
            continue;
        };
        for part in &parts[n..] {
            match part {
                Component::ParentDir => {
                    found.pop();
                }
                Component::Normal(name) => found.push(name),
                _ => {}
            }
        }
        return found;
    }
    path.to_path_buf()
}
