#![allow(dead_code)]

use std::path::Path;

use assert_cmd::Command;
use tempfile::TempDir;

/// The `github` tool and a `reviewer` agent body, as the CLI tests write them.
pub const TOOLS: &str = "tools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n";
pub const REVIEWER: &str = "    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n    tools: [github]\n    rights:\n      allow: [files.read]\n";

/// A project dir and a separate, empty home.
pub struct Project {
    pub dir: TempDir,
    pub home: TempDir,
}

/// `escadre.yaml` with `TOOLS` and one `reviewer` agent whose body is `agent`, plus `reviewer.md`.
pub fn project(agent: &str) -> Project {
    project_with(&format!("{TOOLS}agents:\n  reviewer:\n{agent}"))
}

/// A project whose `escadre.yaml` is `config`, plus `reviewer.md`.
pub fn project_with(config: &str) -> Project {
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("reviewer.md"), "Review pull requests.\n").unwrap();
    std::fs::write(dir.path().join("escadre.yaml"), config).unwrap();
    Project {
        dir,
        home: TempDir::new().unwrap(),
    }
}

impl Project {
    /// `escadre` run in the project dir.
    pub fn escadre(&self) -> Command {
        self.escadre_in(self.dir.path())
    }

    /// `escadre` run in `cwd`, with the project's home, no color and a secret in the environment.
    pub fn escadre_in(&self, cwd: &Path) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_escadre"));
        cmd.current_dir(cwd)
            .env("HOME", self.home.path())
            .env("NO_COLOR", "1")
            .env("GITHUB_TOKEN", "s3cret")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .env_remove("FORCE_COLOR")
            .env_remove("CI");
        cmd
    }

    pub fn path(&self, relative: &str) -> std::path::PathBuf {
        self.dir.path().join(relative)
    }

    pub fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).unwrap()
    }
}

/// The fake `ssh` of M2 spec §7. It logs each call to `$ESCADRE_FAKE_SSH_ROOT/calls`, skips the
/// options up to `--` (`-O exit` exits 0), then runs the command with `sh -c`, stdin passed
/// through, in `HOME=$ESCADRE_FAKE_SSH_ROOT/<host>/home`, after sourcing `<host>/env` if present.
/// `down.internal` is unreachable, and so is any host with a `<host>/down` file. Commands run
/// under `env -i` plus the host's env file, so this machine's environment never leaks to a fake host.
pub const FAKE_SSH: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$ESCADRE_FAKE_SSH_ROOT/calls"
while [ "$#" -gt 0 ] && [ "$1" != "--" ]; do
  if [ "$1" = "-O" ]; then exit 0; fi
  shift
done
shift
host=$1
shift
if [ "$host" = down.internal ] || [ -e "$ESCADRE_FAKE_SSH_ROOT/$host/down" ]; then
  echo "ssh: connect to host $host port 22: Connection refused" >&2
  exit 255
fi
HOME="$ESCADRE_FAKE_SSH_ROOT/$host/home"
mkdir -p "$HOME" || exit 255
cd "$HOME" || exit 255
if [ -f "$ESCADRE_FAKE_SSH_ROOT/$host/env" ]; then
  exec env -i HOME="$HOME" sh -c 'set -a; . "$1"; set +a; exec sh -c "$2"' sh "$ESCADRE_FAKE_SSH_ROOT/$host/env" "$1"
else
  exec env -i HOME="$HOME" sh -c "$1"
fi
"#;

/// A project plus the fake `ssh`: its script sits in `bin`, first on `PATH`; hosts live in `root`.
pub struct Fleet {
    pub project: Project,
    pub root: TempDir,
    bin: TempDir,
}

impl Fleet {
    pub fn new(config: &str) -> Fleet {
        let bin = TempDir::new().unwrap();
        let ssh = bin.path().join("ssh");
        std::fs::write(&ssh, FAKE_SSH).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        Fleet {
            project: project_with(config),
            root: TempDir::new().unwrap(),
            bin,
        }
    }

    /// `escadre` in the project dir, reaching hosts through the fake `ssh` only.
    pub fn escadre(&self) -> Command {
        let mut path = std::ffi::OsString::from(self.bin.path());
        path.push(":");
        path.push(std::env::var_os("PATH").unwrap_or_default());
        let mut cmd = self.project.escadre();
        cmd.env("PATH", path)
            .env("ESCADRE_FAKE_SSH_ROOT", self.root.path())
            .env_remove("ESCADRE_SSH_MULTIPLEX");
        cmd
    }

    /// `host`'s home, as the fake `ssh` sets it.
    pub fn home(&self, host: &str) -> std::path::PathBuf {
        self.root.path().join(host).join("home")
    }

    /// `relative` inside `host`'s home.
    pub fn read(&self, host: &str, relative: &str) -> String {
        std::fs::read_to_string(self.home(host).join(relative)).unwrap()
    }

    /// Every `ssh` call so far, one line of arguments each.
    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// Makes `host` unreachable from now on.
    pub fn take_down(&self, host: &str) {
        let dir = self.root.path().join(host);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("down"), "").unwrap();
    }

    /// Rewrites `escadre.yaml`.
    pub fn configure(&self, config: &str) {
        std::fs::write(self.project.path("escadre.yaml"), config).unwrap();
    }
}
