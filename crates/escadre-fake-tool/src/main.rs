//! A stand-in for `claude`, `codex`, `openclaw` and `hermes` in Escadre's tests (M7 spec §13).
//!
//! Tests copy this binary into a temp directory under a tool's name. Each run appends one line
//! to the log whose path is in `fake-tool.log-path` next to the binary (the probe clears the
//! environment, so it can't come from there): the name, the arguments, the current directory,
//! the names of every environment variable and the process id, separated by tabs. `--version`
//! prints the tool's line and exits 0; anything else exits 64. A `<name>.mode` file next to the
//! binary picks a variant: `sleep` (10 seconds, then answers), `silent` (prints nothing),
//! `fail` (prints `needs Node 24.16.0`, exits 1), `stdin` (ignores its arguments, reads stdin
//! to the end, prints nothing).
#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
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
    match mode.trim() {
        "sleep" => std::thread::sleep(Duration::from_secs(10)),
        "silent" => return ExitCode::SUCCESS,
        "fail" => {
            println!("needs Node 24.16.0");
            return ExitCode::from(1);
        }
        "stdin" => {
            let _ = std::io::stdin().read_to_end(&mut Vec::new());
            return ExitCode::SUCCESS;
        }
        _ => {}
    }
    if args != ["--version"] {
        return ExitCode::from(64);
    }
    let line = match name.as_str() {
        "claude" => "2.1.322 (Claude Code)".to_string(),
        "codex" => "codex-cli 0.167.0".to_string(),
        "openclaw" => "OpenClaw 2026.11.2 (abc1234)".to_string(),
        "hermes" => "Hermes Agent v0.23.1".to_string(),
        other => format!("{other} 1.0.0"),
    };
    println!("{line}");
    ExitCode::SUCCESS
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
