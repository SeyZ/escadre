//! A stand-in for `claude`, `codex`, `openclaw`, `hermes` (M7 spec §13), `gemini`, `agent`,
//! `opencode`, `pi`, `kimi` and `grok` (M8 spec §13) in Escadre's tests.
//!
//! Tests copy this binary into a temp directory under a tool's name. Each run appends one line
//! to the log whose path is in `fake-tool.log-path` next to the binary (the probe clears the
//! environment, so it can't come from there): the name, the arguments, the current directory,
//! the names of every environment variable and the process id, separated by tabs. `--version`
//! prints the tool's line and exits 0; anything else exits 64. A `<name>.mode` file next to the
//! binary holds variants, separated by spaces: `sleep` (10 seconds, then answers), `silent`
//! (prints nothing), `fail` (prints `needs Node 24.16.0`, exits 1), `stdin` (ignores its
//! arguments, reads stdin to the end, prints nothing), `as:<tool>` (answers `--version` as
//! `<tool>` does, like an `agent` that is grok). Before any of them, `group` starts a
//! helper in the tool's own process group with its output discarded, and `escape` one in a
//! process group of its own that holds the tool's stdout. A helper is `/bin/sleep 30`, and its
//! process id goes to `<name>.helper` next to the binary.
#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::Duration;

fn main() -> ExitCode {
    let exe = std::env::current_exe().unwrap_or_default();
    let dir = exe.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = exe
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let args: Vec<String> = std::env::args().skip(1).collect();
    log(&dir, &name, &args);
    let mode = std::fs::read_to_string(dir.join(format!("{name}.mode"))).unwrap_or_default();
    let has = |variant: &str| mode.split_whitespace().any(|m| m == variant);
    if has("group") {
        helper(&dir, &name, false);
    }
    if has("escape") {
        helper(&dir, &name, true);
    }
    if has("sleep") {
        std::thread::sleep(Duration::from_secs(10));
    }
    if has("silent") {
        return ExitCode::SUCCESS;
    }
    if has("fail") {
        println!("needs Node 24.16.0");
        return ExitCode::from(1);
    }
    if has("stdin") {
        let _ = std::io::stdin().read_to_end(&mut Vec::new());
        return ExitCode::SUCCESS;
    }
    if args != ["--version"] {
        return ExitCode::from(64);
    }
    let answers_as = mode
        .split_whitespace()
        .find_map(|m| m.strip_prefix("as:"))
        .unwrap_or(&name);
    println!("{}", version(answers_as));
    ExitCode::SUCCESS
}

/// What `<name> --version` prints. The six M8 lines are the verified tools' own; Hermes's and
/// OpenClaw's formats aren't verified, and Cursor's `agent` isn't documented, so those are
/// invented.
fn version(name: &str) -> String {
    match name {
        "claude" => "2.1.322 (Claude Code)".to_string(),
        "codex" => "codex-cli 0.167.0".to_string(),
        "openclaw" => "OpenClaw 2026.11.2 (abc1234)".to_string(),
        "hermes" => "Hermes Agent v0.23.1".to_string(),
        "gemini" => "0.67.0".to_string(),
        "agent" => "2026.11.06-1a2b3c4".to_string(),
        "opencode" => "1.1.53".to_string(),
        "pi" => "1.5.1".to_string(),
        "kimi" => "2.5.2".to_string(),
        "grok" => "grok 1.0.77 (50ca579fa996)".to_string(),
        other => format!("{other} 1.0.0"),
    }
}

/// Starts `/bin/sleep 30` and writes its process id to `<name>.helper`: in this process's group
/// with its output discarded, or, to `escape`, in a group of its own holding this stdout.
fn helper(dir: &Path, name: &str, escape: bool) {
    let mut sleep = Command::new("/bin/sleep");
    sleep.arg("30");
    if escape {
        sleep.process_group(0);
    } else {
        sleep.stdout(Stdio::null());
    }
    if let Ok(child) = sleep.spawn() {
        let _ = std::fs::write(dir.join(format!("{name}.helper")), child.id().to_string());
    }
}

/// Appends `name\targs\tcwd\tvariables\tpid` to the log, if the test set one.
fn log(dir: &Path, name: &str, args: &[String]) {
    let Ok(path) = std::fs::read_to_string(dir.join("fake-tool.log-path")) else {
        return;
    };
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("?"));
    let mut names: Vec<String> = std::env::vars_os()
        .map(|(k, _)| k.to_string_lossy().into_owned())
        .collect();
    names.sort();
    let line = format!(
        "{name}\t{}\t{}\t{}\t{}\n",
        args.join(" "),
        cwd.display(),
        names.join(","),
        std::process::id()
    );
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path.trim())
    {
        let _ = file.write_all(line.as_bytes());
    }
}
