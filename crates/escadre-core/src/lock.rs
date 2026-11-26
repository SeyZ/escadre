//! The local state lock (M7 spec §10): `apply`, `destroy`, `import --yes` and `state push` hold
//! `<config dir>/.escadre/state.lock` while they read and write state, so two of them on one
//! machine never write it at once. M9 spec §7.2 and §7.3: the record also says who took it, when
//! and on which machine, a lock taken on another machine is never judged by a local pid, and a
//! run removes only its own lock.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use escadre_provider::kit::import::looks_secret;
use escadre_provider::{Diagnostic, Error, Result};

use crate::git::shown_unless_secret;
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

use crate::probe::{Deadline, drain, system_tool};

/// Whether a process is running: `Some(true)` live, `Some(false)` gone, `None` when it can't be
/// told, which counts as live.
pub trait ProcessCheck {
    fn is_running(&self, pid: u32) -> Option<bool>;
}

/// `/proc/<pid>`, on Linux. Where `/proc` isn't there, nothing can be told.
pub struct ProcFs;

impl ProcessCheck for ProcFs {
    fn is_running(&self, pid: u32) -> Option<bool> {
        match std::fs::symlink_metadata(format!("/proc/{pid}")) {
            Ok(_) => Some(true),
            Err(e) if e.kind() == ErrorKind::NotFound && Path::new("/proc/self").exists() => {
                Some(false)
            }
            Err(_) => None,
        }
    }
}

/// How long `ps` may take before Escadre stops waiting and counts the lock as live.
const PS_TIMEOUT: Duration = Duration::from_secs(5);

/// `ps -p <pid> -o pid=`, with no environment and nothing read from it: exit 0 is running, exit 1
/// is gone. Any other exit, a `ps` that can't run or doesn't finish in time, and one at a
/// relative path, can't be told.
pub struct Ps {
    path: Option<PathBuf>,
    timeout: Duration,
}

impl Ps {
    /// The system's `ps` (`/bin/ps`, `/usr/bin/ps`), else the first in an absolute entry of
    /// `path`, so a `ps` in the current directory or one a package puts first on `PATH` never
    /// runs. Without one, nothing can be told.
    pub fn find(path: Option<&OsStr>) -> Ps {
        Ps {
            path: system_tool("ps", path),
            timeout: PS_TIMEOUT,
        }
    }

    /// The `ps` at `path`.
    pub fn at(path: impl Into<PathBuf>) -> Ps {
        Ps {
            path: Some(path.into()),
            timeout: PS_TIMEOUT,
        }
    }

    /// A `ps` that may take `timeout` instead of 5 seconds.
    pub fn with_timeout(mut self, timeout: Duration) -> Ps {
        self.timeout = timeout;
        self
    }
}

impl ProcessCheck for Ps {
    fn is_running(&self, pid: u32) -> Option<bool> {
        let path = self.path.as_deref().filter(|path| path.is_absolute())?;
        let mut child = Command::new(path)
            .args(["-p", &pid.to_string(), "-o", "pid="])
            .env_clear()
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let waited = Deadline::after(self.timeout).wait(&mut child);
        if !matches!(waited, Ok(Some(_))) {
            let _ = child.kill();
            let _ = child.wait();
        }
        match waited.ok()??.code() {
            Some(0) => Some(true),
            Some(1) => Some(false),
            _ => None,
        }
    }
}

/// This system's check: `/proc` on Linux, elsewhere `ps` as `Ps::find` finds it on this process's
/// `PATH`.
pub fn system_processes() -> Box<dyn ProcessCheck> {
    if cfg!(target_os = "linux") {
        Box::new(ProcFs)
    } else {
        Box::new(Ps::find(std::env::var_os("PATH").as_deref()))
    }
}

/// Who holds a lock that can't be read.
const SOMEONE: &str = "an escadre command";

/// A `who` that can't be told, or one that looks like a secret (DECISIONS 129 R7).
const UNKNOWN_USER: &str = "an unknown user";

/// A `host` that can't be told: it never matches another (DECISIONS 129 R4).
const UNKNOWN_HOST: &str = "unknown";

/// How long `uname` or `ioreg` may take before Escadre stops waiting and goes without it.
const TOOL_TIMEOUT: Duration = Duration::from_secs(5);

/// A lock record (M9 spec §7.2), the same for both backends: M7's `pid` and `command`, then who
/// took the lock, when, and where. Written by `to_json`, read by `parse`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockInfo {
    pub pid: u32,
    /// `apply`, `destroy`, `import` or `state push`.
    pub command: String,
    /// 12 lowercase hex digits, the name `--force-unlock` and `state unlock` take.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "text"
    )]
    pub id: Option<String>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "text"
    )]
    pub who: Option<String>,
    /// `2026-11-10T14:03:22Z`.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "text"
    )]
    pub when: Option<String>,
    /// `uname -n`, for people.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "text"
    )]
    pub host: Option<String>,
    /// The machine id, for stale checks.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "text"
    )]
    pub machine: Option<String>,
    /// The version of Escadre that took the lock.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "text"
    )]
    pub escadre: Option<String>,
}

/// A lock record as `--json` shows it (DECISIONS 141): a record read back may come from another
/// run or a hand, so `host` and `machine` lose control and format characters and are `null` when
/// they look like a secret, `who` is `holder()`, `command` is `null` unless Escadre has it and
/// `when` is `null` unless it's RFC 3339. A field the record doesn't have is left out.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShownLock {
    pid: u32,
    command: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    who: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    when: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    machine: Option<Option<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    escadre: Option<Option<String>>,
}

/// Whether `text` is a lock id (§7.2): 12 lowercase hex digits.
pub fn is_lock_id(text: &str) -> bool {
    text.len() == 12 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Whether `text` is a version: 1 to 64 of `0-9`, `A-Z`, `a-z`, `.`, `+` and `-` (DECISIONS 141
/// (b)), and not one that looks like a secret (`sk-proj-…` has that shape too).
fn is_version(text: &str) -> bool {
    (1..=64).contains(&text.len())
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'+' | b'-'))
        && !looks_secret(text)
}

/// One of M9's optional fields: a string, or absent when it holds anything else, so a record from
/// another version still names its holder.
fn text<'de, D: Deserializer<'de>>(d: D) -> std::result::Result<Option<String>, D::Error> {
    Ok(match serde_json::Value::deserialize(d)? {
        serde_json::Value::String(text) => Some(text),
        _ => None,
    })
}

impl LockInfo {
    /// This run's record (§7.2): `when` is `now` in UTC, `id` the first 12 hex digits of
    /// `sha256("<pid>:<unix time in nanoseconds>:<who>")`, `escadre` this crate's version. Pass
    /// `who(env, &host)`, `host_name()` and `machine_id()` for a real run.
    pub fn new(
        command: &str,
        who: String,
        host: String,
        machine: Option<String>,
        now: SystemTime,
        pid: u32,
    ) -> LockInfo {
        // A clock set before 1970 counts as the epoch.
        let since = now.duration_since(UNIX_EPOCH).unwrap_or_default();
        let digest = Sha256::digest(format!("{pid}:{}:{who}", since.as_nanos()).as_bytes());
        let id = digest.iter().take(6).map(|b| format!("{b:02x}")).collect();
        LockInfo {
            pid,
            command: command.into(),
            id: Some(id),
            who: Some(who),
            when: Some(utc(since.as_secs())),
            host: Some(host),
            machine,
            escadre: Some(env!("CARGO_PKG_VERSION").into()),
        }
    }

    /// This run's record for `command`, taken now on this machine by `who(env, &host_name())`.
    pub fn this_run(command: &str, env: &BTreeMap<String, String>) -> LockInfo {
        let host = host_name();
        let who = who(env, &host);
        LockInfo::new(
            command,
            who,
            host,
            machine_id(),
            SystemTime::now(),
            std::process::id(),
        )
    }

    /// The record in `bytes`, when they're a JSON object with an integer `pid` and a string
    /// `command` (§7.2). M9's fields are optional, and one that isn't a string reads as absent.
    pub fn parse(bytes: &[u8]) -> Option<LockInfo> {
        let value: serde_json::Value = serde_json::from_slice(bytes).ok()?;
        // serde reads a struct from an array too.
        if !value.is_object() {
            return None;
        }
        serde_json::from_value(value).ok()
    }

    /// The record as a file holds it: `serde_json::to_string_pretty` and `\n`, fields in §7.2's
    /// order, absent ones left out.
    pub fn to_json(&self) -> String {
        // Invariant: an integer and strings always serialize.
        serde_json::to_string_pretty(self).expect("a lock record serializes") + "\n"
    }

    /// `when` as messages show it, in UTC: `2026-11-10 14:03 UTC`. A record read back may come
    /// from a hand, so only an RFC 3339 time is shown; `None` for anything else.
    pub fn time(&self) -> Option<String> {
        let when = utc(rfc3339(self.when.as_deref()?)?);
        Some(format!("{} {} UTC", &when[..10], &when[11..16]))
    }

    /// `who` without control or format characters, or `an unknown user` when the record has
    /// none, a blank one, or one that looks like a secret (§4.2, DECISIONS 134, 140 (a)): a record
    /// read back may come from another run or a hand, and a hidden character can split a token.
    pub fn holder(&self) -> String {
        shown_who(self.who.as_deref())
    }

    /// The run that holds the lock: `escadre apply`, or `another command` when the record's
    /// `command` isn't one Escadre has (DECISIONS 140 (d)), so a record can't put words in a
    /// message.
    pub fn run(&self) -> String {
        match self.known_command() {
            true => format!("escadre {}", self.command),
            false => "another command".into(),
        }
    }

    /// Whether the record's `command` is one Escadre has (DECISIONS 140 (d)).
    fn known_command(&self) -> bool {
        COMMANDS.contains(&self.command.as_str())
    }

    /// The record as `--json` shows it (DECISIONS 141).
    pub fn shown(&self) -> ShownLock {
        ShownLock {
            pid: self.pid,
            command: self.known_command().then(|| self.command.clone()),
            id: self.id.as_ref().map(|_| self.lock_id().map(str::to_string)),
            who: self.who.as_ref().map(|_| self.holder()),
            when: self
                .when
                .as_ref()
                .map(|when| rfc3339(when).map(|_| when.clone())),
            host: self.host.as_deref().map(shown_unless_secret),
            machine: self.machine.as_deref().map(shown_unless_secret),
            escadre: self
                .escadre
                .as_ref()
                .map(|v| is_version(v).then(|| v.clone())),
        }
    }

    /// The record's `id` when it is a lock id (DECISIONS 141 (b)): a record read back may come
    /// from a hand, and any other `id` reads as none.
    pub fn lock_id(&self) -> Option<&str> {
        self.id.as_deref().filter(|id| is_lock_id(id))
    }

    /// M7's name for the holder: `escadre apply (pid 4242)`, or `another command (pid 4242)`
    /// when the record's `command` isn't one Escadre has, as `run` (DECISIONS 140 (d), 154).
    fn process(&self) -> String {
        format!("{} (pid {})", self.run(), self.pid)
    }

    /// `taken by alice@laptop for escadre apply at 2026-11-10 14:03 UTC`, without ` at …` when
    /// the record has no `when`.
    pub fn taken(&self) -> String {
        let at = self.time().map(|t| format!(" at {t}")).unwrap_or_default();
        format!("taken by {} for {}{at}", self.holder(), self.run())
    }
}

/// The commands a lock record names (§7.2), and `plan`.
const COMMANDS: [&str; 5] = ["plan", "apply", "destroy", "import", "state push"];

/// The seconds after the epoch of the RFC 3339 time `text` (`2026-11-10T16:03:22.5+02:00`),
/// to the second; `None` for anything else or a time before the epoch.
fn rfc3339(text: &str) -> Option<u64> {
    let b = text.as_bytes();
    let num = |at: usize, len: usize| -> Option<i64> {
        let digits = b.get(at..at + len)?;
        if !digits.iter().all(u8::is_ascii_digit) {
            return None;
        }
        std::str::from_utf8(digits).ok()?.parse().ok()
    };
    let at = |i: usize, c: &[u8]| b.get(i).is_some_and(|x| c.contains(x));
    let shape = at(4, b"-") && at(7, b"-") && at(10, b"Tt") && at(13, b":") && at(16, b":");
    let (year, month, day) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let (hour, minute, second) = (num(11, 2)?, num(14, 2)?, num(17, 2)?);
    let mut rest = &b[19.min(b.len())..];
    if let Some(fraction) = rest.strip_prefix(b".") {
        let digits = fraction.iter().take_while(|c| c.is_ascii_digit()).count();
        // DECISIONS 142 (c): nanoseconds at most, so `--json` can't carry a run of digits.
        if !(1..=9).contains(&digits) {
            return None;
        }
        rest = &fraction[digits..];
    }
    let offset = match rest {
        b"Z" | b"z" => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let (h, m) = (num(b.len() - 5, 2)?, num(b.len() - 2, 2)?);
            if h >= 24 || m >= 60 {
                return None;
            }
            let east = (h * 60 + m) * 60;
            if *sign == b'-' { -east } else { east }
        }
        _ => return None,
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days_in_month = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let valid = shape
        && (1..=12).contains(&month)
        && (1..=days_in_month).contains(&day)
        && hour < 24
        && minute < 60
        // A leap second counts in its minute.
        && second <= 60;
    if !valid {
        return None;
    }
    let secs = days(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second.min(59);
    u64::try_from(secs - offset).ok()
}

/// The days from 1970-01-01 to `year`-`month`-`day`, [`civil`]'s inverse.
fn days(year: i64, month: i64, day: i64) -> i64 {
    let year = year - i64::from(month <= 2);
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let march_month = (month + 9) % 12;
    let day_of_year = (153 * march_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    era * 146_097 + day_of_era - 719_468
}

/// `YYYY-MM-DDTHH:MM:SSZ` for `secs` seconds after the epoch.
fn utc(secs: u64) -> String {
    let (year, month, day) = civil(secs / 86_400);
    let rest = secs % 86_400;
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rest / 3_600,
        rest / 60 % 60,
        rest % 60
    )
}

/// The date `days` days after 1970-01-01, in the proleptic Gregorian calendar. Counts in eras of
/// 400 years from 0000-03-01, so leap days fall at the end of each counted year and the century
/// rule needs no table.
fn civil(days: u64) -> (u64, u64, u64) {
    let z = days + 719_468;
    let era = z / 146_097;
    let day_of_era = z % 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let march_month = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * march_month + 2) / 5 + 1;
    let month = if march_month < 10 {
        march_month + 3
    } else {
        march_month - 9
    };
    (era * 400 + year_of_era + u64::from(month <= 2), month, day)
}

/// A `who` read back from a lock record or a state commit's `Who` trailer, as messages show it:
/// without control or format characters, or `an unknown user` when there's none, it's blank, or
/// it then looks like a secret (DECISIONS 134, 140 (a)).
pub(crate) fn shown_who(who: Option<&str>) -> String {
    match who.and_then(shown_unless_secret) {
        Some(who) if !who.trim().is_empty() => who,
        _ => UNKNOWN_USER.into(),
    }
}

/// Who takes a lock (§7.2): `ESCADRE_WHO`, else `<user>@<host>` with the user from `USER`, then
/// `LOGNAME`, else `unknown`. Control characters become spaces, then the text is trimmed and cut
/// to 200 characters; a variable left empty by that counts as unset. One that looks like a secret
/// is `an unknown user`, so it never reaches a lock record (DECISIONS 129 R7).
pub fn who(env: &BTreeMap<String, String>, host: &str) -> String {
    let var = |name: &str| env.get(name).map(|v| clean(v)).filter(|v| !v.is_empty());
    let who = var("ESCADRE_WHO").unwrap_or_else(|| {
        let user = var("USER")
            .or_else(|| var("LOGNAME"))
            .unwrap_or_else(|| "unknown".into());
        clean(&format!("{user}@{host}"))
    });
    // Judged whole, before the cut, so a token across it isn't kept in part (DECISIONS 145 (d)).
    match looks_secret(&who) {
        true => UNKNOWN_USER.into(),
        false => {
            let cut: String = who.chars().take(200).collect();
            cut.trim_end().to_string()
        }
    }
}

/// `text` with control characters as spaces, trimmed.
fn clean(text: &str) -> String {
    let spaced: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    spaced.trim().to_string()
}

/// What `tool` prints to stdout when it exits 0, run with `args`, no environment and stdin
/// closed, within `TOOL_TIMEOUT`; `None` otherwise (DECISIONS 129 R4).
fn system_output(tool: &Path, args: &[&str]) -> Option<String> {
    let mut child = Command::new(tool)
        .args(args)
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let deadline = Deadline::after(TOOL_TIMEOUT);
    let stdout = drain(child.stdout.take());
    let waited = deadline.wait(&mut child);
    if !matches!(waited, Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
    }
    waited.ok()??.success().then_some(())?;
    deadline.collect(&stdout)
}

/// This machine's name, for people (§7.2): the system's `uname -n` (`/bin`, `/usr/bin`), trimmed,
/// else `unknown`.
pub fn host_name() -> String {
    system_tool("uname", None)
        .and_then(|uname| system_output(&uname, &["-n"]))
        .map(|out| out.trim().to_string())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| UNKNOWN_HOST.into())
}

/// This machine's id, for stale checks (§7.2): the first line of `/etc/machine-id` (Linux), else
/// the `IOPlatformUUID` that `/usr/sbin/ioreg -rd1 -c IOPlatformExpertDevice` prints (macOS),
/// else `None`.
pub fn machine_id() -> Option<String> {
    let file = std::fs::read_to_string("/etc/machine-id").ok();
    machine_id_from(file.as_deref(), &|| {
        if !cfg!(target_os = "macos") {
            return None;
        }
        system_output(
            Path::new("/usr/sbin/ioreg"),
            &["-rd1", "-c", "IOPlatformExpertDevice"],
        )
    })
}

/// `machine_id` from the text of `/etc/machine-id`, else from the output `ioreg` gives (or
/// `None`), asked for only when that text has no id.
pub fn machine_id_from(
    machine_id_file: Option<&str>,
    ioreg: &dyn Fn() -> Option<String>,
) -> Option<String> {
    let first = machine_id_file
        .and_then(|text| text.lines().next())
        .map(str::trim)
        .filter(|id| !id.is_empty());
    if let Some(id) = first {
        return Some(id.to_string());
    }
    ioreg()?.lines().find_map(|line| {
        let value = line.trim().strip_prefix("\"IOPlatformUUID\"")?;
        let value = value.trim_start().strip_prefix('=')?.trim();
        let id = value.strip_prefix('"')?.strip_suffix('"')?;
        (!id.is_empty()).then(|| id.to_string())
    })
}

/// Who the lock whose bytes are `bytes` names (`escadre apply (pid 4242)`), and its record: none
/// for one that doesn't parse.
fn holder(bytes: &[u8]) -> (String, Option<LockInfo>) {
    match LockInfo::parse(bytes) {
        Some(record) => (record.process(), Some(record)),
        None => (SOMEONE.into(), None),
    }
}

/// Who holds the lock at `path` now.
fn holding(path: &Path) -> String {
    std::fs::read(path).map_or(SOMEONE.into(), |bytes| holder(&bytes).0)
}

/// Whether `record`'s holder is gone: never for one taken on another machine (§7.3), else M7's
/// pid rule. `here` is this run's record; without one (M7's callers), this machine is asked only
/// for a record that says where it was taken, so M7's records keep M7's rule.
fn is_gone(record: &LockInfo, here: Option<&LockInfo>, check: &dyn ProcessCheck) -> bool {
    let away = match here {
        Some(here) => elsewhere(record, here.host.as_deref(), here.machine.as_deref()),
        None if record.host.is_none() && record.machine.is_none() => false,
        None => elsewhere(record, Some(&host_name()), machine_id().as_deref()),
    };
    !away && check.is_running(record.pid) == Some(false)
}

/// §7.3: `record` was taken on another machine than the one named `host` with id `machine`.
/// Machine ids decide when both are known; else a `host` the record has that differs, or is
/// `unknown` (which never matches, DECISIONS 129 R4).
fn elsewhere(record: &LockInfo, host: Option<&str>, machine: Option<&str>) -> bool {
    match (record.machine.as_deref(), machine) {
        (Some(theirs), Some(ours)) => theirs != ours,
        _ => record
            .host
            .as_deref()
            .is_some_and(|theirs| theirs == UNKNOWN_HOST || host != Some(theirs)),
    }
}

/// Who holds the lock whose bytes are `bytes`, and whether that process is gone. A lock that
/// can't be read is never gone.
fn judge(bytes: &[u8], check: &dyn ProcessCheck) -> (String, bool) {
    let (who, record) = holder(bytes);
    let gone = record.is_some_and(|record| is_gone(&record, None, check));
    (who, gone)
}

/// What `doctor` sees (§9.1): no lock, one held by a running command, or one left behind.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LockStatus {
    Free,
    /// `escadre apply (pid 4242)`, or `an escadre command` for a lock that can't be read.
    Live(String),
    Stale(String),
}

fn lock_path(dir: &Path) -> PathBuf {
    dir.join(".escadre").join("state.lock")
}

/// The lock of the state in `dir`, as `doctor` reports it. Never takes or removes it.
pub fn lock_status(dir: &Path, check: &dyn ProcessCheck) -> LockStatus {
    match std::fs::read(lock_path(dir)) {
        Ok(bytes) => match judge(&bytes, check) {
            (who, true) => LockStatus::Stale(who),
            (who, false) => LockStatus::Live(who),
        },
        Err(e) if e.kind() == ErrorKind::NotFound => LockStatus::Free,
        Err(_) => LockStatus::Live(SOMEONE.into()),
    }
}

/// What `doctor` sees of `.escadre/state.lock.takeover` (DECISIONS 76): none, one a running
/// command holds (or one that can't be read, which no command removes), or one a takeover that
/// didn't finish left, judged as the next command holding the lock judges it before removing it.
/// Never removes it.
pub fn takeover_status(dir: &Path, check: &dyn ProcessCheck) -> LockStatus {
    match std::fs::read(takeover_path(&dir.join(".escadre"))) {
        Ok(bytes) if dead_taker(&bytes, None, check) => LockStatus::Stale(holder(&bytes).0),
        Ok(bytes) => LockStatus::Live(holder(&bytes).0),
        Err(e) if e.kind() == ErrorKind::NotFound => LockStatus::Free,
        Err(_) => LockStatus::Live(SOMEONE.into()),
    }
}

/// Whether the takeover file holding `bytes` was left by a taker that's gone: one that doesn't
/// parse, or whose process `check` says isn't running. One taken on another machine is never
/// gone (DECISIONS 129 R3); `here` is as `is_gone` takes it.
fn dead_taker(bytes: &[u8], here: Option<&LockInfo>, check: &dyn ProcessCheck) -> bool {
    holder(bytes)
        .1
        .is_none_or(|record| is_gone(&record, here, check))
}

const LOCKED_FIX: &str =
    "wait for it to finish, or delete .escadre/state.lock if no escadre is running";

/// `state/locked` for a lock `who` holds.
pub fn locked(who: &str) -> Diagnostic {
    Diagnostic::error(
        "state/locked",
        format!("{who} is using .escadre/state.json"),
    )
    .with_fix(LOCKED_FIX)
}

/// `state/locked` for a lock that still isn't a record after the wait (M9 §4.2).
fn unreadable() -> Diagnostic {
    Diagnostic::error(
        "state/locked",
        ".escadre/state.lock can't be read, so Escadre treats it as in use",
    )
    .with_fix(LOCKED_FIX)
}

/// `state/no-lock`: `--force-unlock` or `state unlock` found no lock to remove (§4.2).
pub fn no_lock() -> Diagnostic {
    Diagnostic::warning("state/no-lock", "there's no lock to remove")
}

/// `state/unlock-mismatch`: the lock isn't `id` (§4.2). A record without an id can't be named, so
/// it gets `without_id` as its fix: how to delete it by hand.
pub fn unlock_mismatch(lock: &LockInfo, id: &str, without_id: &str) -> Diagnostic {
    let taken = lock.taken();
    match lock.lock_id() {
        Some(theirs) => Diagnostic::error(
            "state/unlock-mismatch",
            format!("the lock is {theirs}, {taken}, not {id}"),
        )
        .with_fix(format!("if that run is gone, rerun with {theirs}")),
        None => Diagnostic::error(
            "state/unlock-mismatch",
            format!("the lock {taken} has no id, so it isn't {id}"),
        )
        .with_fix(without_id),
    }
}

/// `state/force-unlocked`: `lock` was removed by its id (§4.2).
pub fn force_unlocked(lock: &LockInfo) -> Diagnostic {
    Diagnostic::warning(
        "state/force-unlocked",
        format!(
            "removed lock {}, {}",
            lock.lock_id().unwrap_or_default(),
            lock.taken()
        ),
    )
}

/// `state/lock-lost`, the warning of an unlock that finds this run's lock `id` gone or replaced
/// (§4.2).
pub fn lock_lost(id: &str) -> Diagnostic {
    Diagnostic::warning(
        "state/lock-lost",
        format!("this run's lock ({id}) was removed while it ran"),
    )
    .with_fix("run escadre plan to check the state")
}

fn unlock_failed(e: &std::io::Error) -> Error {
    Diagnostic::error(
        "state/unlock-failed",
        format!("can't remove .escadre/state.lock: {e}"),
    )
    .with_fix("delete .escadre/state.lock")
    .into()
}

/// §7.3's `force_unlock`: removes the lock of the state in `dir` when its record's id is `id`,
/// and returns that record (`force_unlocked` names it); `None` when there's no lock (`no_lock`).
/// Err: `state/unlock-mismatch` for another or no id, `state/locked` for a lock that can't be
/// read, `state/unlock-failed` when it can't be removed. Never creates `.escadre`, and never
/// removes a lock that isn't `id`, even one another run takes while this looks.
pub fn force_unlock(dir: &Path, id: &str) -> Result<Option<LockInfo>> {
    force_unlock_with(dir, id, &|| {})
}

/// `force_unlock`, calling `paused` once the lock was read and found to be `id`, before it's
/// removed: a test hook.
pub fn force_unlock_with(dir: &Path, id: &str, paused: &dyn Fn()) -> Result<Option<LockInfo>> {
    let path = lock_path(dir);
    let fix = "if no escadre is running, delete .escadre/state.lock";
    let named = |bytes: &[u8]| -> Result<LockInfo> {
        let lock = LockInfo::parse(bytes).ok_or_else(unreadable)?;
        if lock.id.as_deref() != Some(id) {
            return Err(unlock_mismatch(&lock, id, fix).into());
        }
        Ok(lock)
    };
    match std::fs::read(&path) {
        Ok(bytes) => named(&bytes).map(drop)?,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(unreadable().into()),
    }
    paused();
    // The lock read may have been released and another taken since: move whichever is there
    // aside, where no run creates or removes it, and remove it only if it's still `id`.
    let aside = path.with_file_name(format!("state.lock.unlock-{}", std::process::id()));
    match std::fs::rename(&path, &aside) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(unlock_failed(&e)),
    }
    let found = std::fs::read(&aside)
        .map_err(|_| unreadable().into())
        .and_then(|bytes| named(&bytes));
    match &found {
        Ok(_) => std::fs::remove_file(&aside).map_err(|e| unlock_failed(&e))?,
        // Not `id`: put it back, without replacing a lock taken since.
        Err(_) => {
            if std::fs::hard_link(&aside, &path).is_ok() {
                let _ = std::fs::remove_file(&aside);
            }
        }
    }
    found.map(Some)
}

/// The lock, held until dropped, on every path where Rust drops it (an early return, an error, a
/// panic that unwinds). Then `state.lock` goes, and so does the `.escadre` directory when this
/// command made it and left it empty, so a refused `apply` leaves the project as it found it.
#[derive(Debug)]
pub struct StateLock {
    // Fields drop in order: the file, then the directory it was in.
    _file: Owned,
    _dir: MadeDir,
    /// This run's id (`take`); `None` for M7's record (`acquire`).
    id: Option<String>,
}

/// One try at creating the lock.
enum Attempt {
    Taken(StateLock),
    /// Another command's lock, as its bytes were read.
    Held(Vec<u8>),
    /// Another command's lock, which can't be read.
    Unreadable,
    /// The lock, or `.escadre` with it, went away between two steps.
    Gone,
}

impl StateLock {
    /// Takes the lock for `command` (`apply`, `destroy`, `import`, `state push`), before state is
    /// read, with `create_new`. A live lock is `state/locked`; a stale one is taken over (and the
    /// warning `state/stale-lock` returned) only while holding `state.lock.takeover`, so two
    /// commands that find the same stale lock can't both take it.
    pub fn acquire(
        dir: &Path,
        command: &str,
        check: &dyn ProcessCheck,
    ) -> Result<(StateLock, Option<Diagnostic>)> {
        StateLock::acquire_with(dir, command, check, &|| {})
    }

    /// `acquire`, calling `paused` while holding the takeover file, before the stale lock is read
    /// again: a test hook.
    pub fn acquire_with(
        dir: &Path,
        command: &str,
        check: &dyn ProcessCheck,
        paused: &dyn Fn(),
    ) -> Result<(StateLock, Option<Diagnostic>)> {
        let state_dir = dir.join(".escadre");
        let path = lock_path(dir);
        let record = format!(
            "{{\"pid\": {}, \"command\": {}}}\n",
            std::process::id(),
            serde_json::Value::from(command)
        );
        let seen = match attempt(&state_dir, &path, &record)? {
            Attempt::Taken(lock) => {
                heal_takeover(&state_dir, None, check);
                return Ok((lock, None));
            }
            Attempt::Held(bytes) => bytes,
            // Unreadable, or released and taken again twice while this command looked: it's busy.
            Attempt::Unreadable | Attempt::Gone => return Err(locked(SOMEONE).into()),
        };
        let (who, gone) = judge(&seen, check);
        if !gone {
            return Err(locked(&who).into());
        }
        let file = take_over(&state_dir, &path, &record, &seen, &who, paused)?;
        Ok((StateLock::held(file, None), Some(stale_lock(&who))))
    }

    /// M9 §7.3: takes the lock with `info` as its record (`info.host` and `info.machine` are this
    /// machine's), before state is read. A lock already there is judged as `acquire` judges it,
    /// except that one that isn't a record is read once more after 100 ms (still not:
    /// `state/locked`, it can't be read), and one taken on another machine is always live.
    pub fn take(
        dir: &Path,
        info: &LockInfo,
        check: &dyn ProcessCheck,
    ) -> Result<(StateLock, Option<Diagnostic>)> {
        let wait = || std::thread::sleep(Duration::from_millis(100));
        StateLock::take_with(dir, info, check, &wait, &|| {})
    }

    /// `take`, calling `wait` instead of waiting 100 ms, and `paused` as `acquire_with` does:
    /// test hooks.
    pub fn take_with(
        dir: &Path,
        info: &LockInfo,
        check: &dyn ProcessCheck,
        wait: &dyn Fn(),
        paused: &dyn Fn(),
    ) -> Result<(StateLock, Option<Diagnostic>)> {
        let state_dir = dir.join(".escadre");
        let path = lock_path(dir);
        let record = info.to_json();
        let unparsed = |attempt: &Attempt| match attempt {
            Attempt::Held(bytes) => LockInfo::parse(bytes).is_none(),
            Attempt::Unreadable => true,
            Attempt::Taken(_) | Attempt::Gone => false,
        };
        let mut found = attempt(&state_dir, &path, &record)?;
        if unparsed(&found) {
            // Maybe a writer between its create and its write.
            wait();
            found = attempt(&state_dir, &path, &record)?;
        }
        let (seen, holder) = match found {
            Attempt::Taken(mut lock) => {
                heal_takeover(&state_dir, Some(info), check);
                lock.id = info.id.clone();
                return Ok((lock, None));
            }
            Attempt::Held(bytes) => match LockInfo::parse(&bytes) {
                Some(holder) => (bytes, holder),
                None => return Err(unreadable().into()),
            },
            Attempt::Unreadable => return Err(unreadable().into()),
            Attempt::Gone => return Err(locked(SOMEONE).into()),
        };
        let who = holder.process();
        if !is_gone(&holder, Some(info), check) {
            return Err(locked(&who).into());
        }
        let file = take_over(&state_dir, &path, &record, &seen, &who, paused)?;
        Ok((
            StateLock::held(file, info.id.clone()),
            Some(stale_lock(&who)),
        ))
    }

    /// A lock taken over: the directory was there already.
    fn held(file: Owned, id: Option<String>) -> StateLock {
        StateLock {
            _file: file,
            _dir: MadeDir(None),
            id,
        }
    }

    /// M9 §7.3: removes the lock if it still holds this run's id. Gone, or another run's:
    /// `[state/lock-lost]` (a warning), and the other run's lock stays. Err:
    /// `state/unlock-failed`. A lock from `acquire` goes as dropping it does; dropping one from
    /// `take` removes it, silently, only while it holds this run's record.
    pub fn unlock(self) -> Result<Vec<Diagnostic>> {
        let Some(id) = &self.id else {
            return Ok(Vec::new());
        };
        let path = &self._file.path;
        let ours = match std::fs::read(path) {
            Ok(bytes) => LockInfo::parse(&bytes).and_then(|r| r.id).as_ref() == Some(id),
            Err(e) if e.kind() == ErrorKind::NotFound => false,
            Err(e) => return Err(unlock_failed(&e)),
        };
        if !ours {
            return Ok(vec![lock_lost(id)]);
        }
        match std::fs::remove_file(path) {
            Ok(()) => Ok(Vec::new()),
            // Gone since it was read.
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(vec![lock_lost(id)]),
            Err(e) => Err(unlock_failed(&e)),
        }
    }
}

/// `state/stale-lock`, after a takeover of the lock `who` left.
fn stale_lock(who: &str) -> Diagnostic {
    Diagnostic::warning(
        "state/stale-lock",
        format!("removed a lock left by {who}, which isn't running"),
    )
}

/// `try_create`, once more when the lock went away meanwhile, maybe with its directory.
fn attempt(state_dir: &Path, path: &Path, record: &str) -> Result<Attempt> {
    match try_create(state_dir, path, record)? {
        Attempt::Gone => try_create(state_dir, path, record),
        attempt => Ok(attempt),
    }
}

/// M7's takeover of the stale lock whose bytes are `seen` (DECISIONS 76): only while holding
/// `state.lock.takeover`, removed only while it still holds `seen`, then created with `record`.
fn take_over(
    state_dir: &Path,
    path: &Path,
    record: &str,
    seen: &[u8],
    who: &str,
    paused: &dyn Fn(),
) -> Result<Owned> {
    let _takeover = match create(&takeover_path(state_dir), record) {
        Ok(file) => file,
        // Another command is taking it over, or the one that made `.escadre` removed it.
        Err(e) if e.kind() == ErrorKind::AlreadyExists || removed(state_dir) => {
            return Err(locked(who).into());
        }
        Err(e) => return Err(failed("can't create .escadre/state.lock.takeover", &e)),
    };
    paused();
    // Removed only while it still holds the stale record judged above.
    if std::fs::read(path).ok().as_deref() != Some(seen) {
        return Err(locked(&holding(path)).into());
    }
    std::fs::remove_file(path).map_err(|e| failed("can't remove .escadre/state.lock", &e))?;
    match create(path, record) {
        Ok(file) => Ok(file),
        // A command that never saw the stale lock took the free one first, or removed
        // `.escadre` on its way out.
        Err(e) if e.kind() == ErrorKind::AlreadyExists || removed(state_dir) => {
            Err(locked(&holding(path)).into())
        }
        Err(e) => Err(failed(CREATE, &e)),
    }
}

/// Creates `.escadre` when it's missing, then the lock in it; reads the lock that's there
/// otherwise.
fn try_create(state_dir: &Path, path: &Path, record: &str) -> Result<Attempt> {
    let made = match std::fs::create_dir(state_dir) {
        Ok(()) => MadeDir(Some(state_dir.to_path_buf())),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => MadeDir(None),
        Err(e) => return Err(failed(CREATE, &e)),
    };
    match create(path, record) {
        Ok(file) => {
            return Ok(Attempt::Taken(StateLock {
                _file: file,
                _dir: made,
                id: None,
            }));
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        // `.escadre` went away with the command that made it: macOS can say EINVAL rather than
        // NotFound while it goes. A link to nowhere is a failure.
        Err(e)
            if removed(state_dir) || (e.kind() == ErrorKind::NotFound && !dangling(state_dir)) =>
        {
            return Ok(Attempt::Gone);
        }
        Err(e) => return Err(failed(CREATE, &e)),
    }
    match std::fs::read(path) {
        Ok(bytes) => Ok(Attempt::Held(bytes)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Attempt::Gone),
        Err(_) => Ok(Attempt::Unreadable),
    }
}

/// Whether `dir` is gone: a create in it that failed meanwhile is contention, not a failure.
fn removed(dir: &Path) -> bool {
    dir.symlink_metadata()
        .is_err_and(|e| e.kind() == ErrorKind::NotFound)
}

/// Whether `dir` is there but isn't a directory: a link to nowhere, say.
fn dangling(dir: &Path) -> bool {
    dir.symlink_metadata().is_ok() && !dir.is_dir()
}

fn takeover_path(state_dir: &Path) -> PathBuf {
    state_dir.join("state.lock.takeover")
}

/// Removes a takeover file a killed taker left (DECISIONS 76): one that doesn't parse, or whose
/// process `check` says is gone, read the same twice. Called while this command holds the lock,
/// when no takeover can succeed anyway: a taker's re-read never matches the stale record it
/// judged. Without this, the file would block every later stale takeover. A live taker's file is
/// empty between its `create_new` and `write_all`, so the heal may remove it then too: harmless,
/// since that taker's re-read fails while this lock is held, and its drop leaves alone a newer
/// file holding another record.
/// One taken on another machine is never removed (DECISIONS 129 R3); `here` is as `is_gone` takes
/// it.
fn heal_takeover(state_dir: &Path, here: Option<&LockInfo>, check: &dyn ProcessCheck) {
    let path = takeover_path(state_dir);
    let Ok(left) = std::fs::read(&path) else {
        return;
    };
    if dead_taker(&left, here, check) && std::fs::read(&path).is_ok_and(|again| again == left) {
        let _ = std::fs::remove_file(&path);
    }
}

/// A file this command created holding `content`, removed on drop while it still holds it: one
/// another command wrote since (once someone deleted this one by hand) stays.
#[derive(Debug)]
struct Owned {
    path: PathBuf,
    content: String,
}

impl Drop for Owned {
    fn drop(&mut self) {
        if std::fs::read(&self.path).is_ok_and(|bytes| bytes == self.content.as_bytes()) {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// The `.escadre` directory when this command made it, removed on drop if it's empty then: once
/// state.json is in it, it stays.
#[derive(Debug)]
struct MadeDir(Option<PathBuf>);

impl Drop for MadeDir {
    fn drop(&mut self) {
        if let Some(dir) = &self.0 {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// Creates `path` holding `content` with `create_new`, then syncs it. A file it couldn't fill is
/// removed again: half a record would read as a live lock.
fn create(path: &Path, content: &str) -> std::io::Result<Owned> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Err(e) = file
        .write_all(content.as_bytes())
        .and_then(|()| file.sync_all())
    {
        let _ = std::fs::remove_file(path);
        return Err(e);
    }
    Ok(Owned {
        path: path.to_path_buf(),
        content: content.to_string(),
    })
}

/// What a lock that can't be created reads as: `.escadre` included, since the lock is in it.
const CREATE: &str = "can't create .escadre/state.lock";

/// `state/lock-failed` (DECISIONS 76): no one holds the lock, this command can't make it.
fn failed(what: &str, e: &std::io::Error) -> Error {
    Diagnostic::error("state/lock-failed", format!("{what}: {e}"))
        .with_fix("check that you can write to the directory of escadre.yaml")
        .into()
}
