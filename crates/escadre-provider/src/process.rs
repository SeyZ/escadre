//! Finding the system's tools and ending a process group, shared by the core's probes and the
//! plugin client.

use std::ffi::OsStr;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// The first regular file named `name` with an execute bit in an absolute entry of `path`, as
/// joined: empty and relative entries (`.` among them) are skipped, and symlinks aren't resolved.
pub fn find_executable(path: &OsStr, name: &str) -> Option<PathBuf> {
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable(candidate))
}

fn is_executable(path: &Path) -> bool {
    path.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

/// The system's `name` (`/bin/<name>`, `/usr/bin/<name>`), else the one `which`'s rule finds in
/// `path`, so neither one in the current directory nor one a package puts first on `PATH` ever
/// runs.
pub fn system_tool(name: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    [Path::new("/bin"), Path::new("/usr/bin")]
        .into_iter()
        .map(|dir| dir.join(name))
        .find(|tool| is_executable(tool))
        .or_else(|| path.and_then(|path| find_executable(path, name)))
}

/// `kill -KILL -- -<group>`: std can't signal a process group without `unsafe`. `kill` is the
/// system's, as `system_tool` finds it, by its absolute path and with an empty environment, so
/// even one found on `PATH` gets none of Escadre's variables.
pub fn kill_group(group: u32, path: Option<&OsStr>) {
    if let Some(kill) = system_tool("kill", path) {
        signal_group(&kill, group);
    }
}

/// Runs `kill` on `group`, waiting for it to end.
fn signal_group(kill: &Path, group: u32) {
    let _ = Command::new(kill)
        .env_clear()
        .args(["-KILL", "--", &format!("-{group}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_kill_with_an_empty_environment() {
        let dir = std::env::temp_dir().join(format!("escadre-kill-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let seen = dir.join("env");
        let kill = dir.join("kill");
        std::fs::write(
            &kill,
            format!("#!/bin/sh\n/usr/bin/env > '{}'\n", seen.display()),
        )
        .unwrap();
        std::fs::set_permissions(&kill, std::fs::Permissions::from_mode(0o755)).unwrap();
        signal_group(&kill, 999_999);
        let env = std::fs::read_to_string(&seen).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        let names: Vec<&str> = env
            .lines()
            .filter_map(|line| line.split_once('=').map(|(name, _)| name))
            .filter(|name| !["PWD", "SHLVL", "_", "OLDPWD"].contains(name))
            .collect();
        // Names only: the values are the test's own environment.
        assert_eq!(names, Vec::<&str>::new());
    }
}
