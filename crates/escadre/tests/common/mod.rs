#![allow(dead_code)]

use std::path::Path;

use assert_cmd::Command;
use tempfile::TempDir;

/// The `github` tool and a `reviewer` agent body, as the CLI tests write them.
pub const TOOLS: &str = "tools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n";
pub const REVIEWER: &str = "    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n    tools: [github]\n    rights:\n      allow: [files.read]\n";

/// What `PATH` holds besides a test's own fakes: the system's tools, never an agent tool.
pub const SYSTEM_PATH: &str = "/usr/bin:/bin";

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

    /// `escadre` run in `cwd` with only `PATH`, the project's home, no color and a secret in its
    /// environment: no provider home (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OPENCLAW_*`), no value
    /// a test resolves unless the test sets it, and no agent tool on `PATH`.
    pub fn escadre_in(&self, cwd: &Path) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_escadre"));
        cmd.current_dir(cwd)
            .env_clear()
            .env("PATH", SYSTEM_PATH)
            .env("HOME", self.home.path())
            .env("NO_COLOR", "1")
            .env("GITHUB_TOKEN", "s3cret");
        cmd
    }

    pub fn path(&self, relative: &str) -> std::path::PathBuf {
        self.dir.path().join(relative)
    }

    pub fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).unwrap()
    }
}

/// The value `hold_a_value` puts in `ws/CLAUDE.md`, obviously fake.
pub const HELD_VALUE: &str = "xoxb-test-drift-0001";

/// Applies `reviewer`, then makes its `CLAUDE.md` hold `DRIFT_TEST_TOKEN`'s value the way apply
/// leaves a file that holds one: the value on disk, the placeholder render's hash and the
/// variable's name in state.
pub fn hold_a_value(p: &Project) {
    p.escadre().args(["apply", "--yes"]).assert().code(0);
    let mut state: serde_json::Value =
        serde_json::from_str(&p.read(".escadre/state.json")).unwrap();
    let resources = state["agents"]["reviewer"]["resources"]
        .as_object_mut()
        .unwrap();
    let claude = resources
        .values_mut()
        .find(|r| r["label"] == "CLAUDE.md")
        .unwrap();
    claude["vars"] = serde_json::json!(["DRIFT_TEST_TOKEN"]);
    claude["hash"] = escadre_core::hash_content("token: ${DRIFT_TEST_TOKEN}\n").into();
    std::fs::write(
        p.path(".escadre/state.json"),
        serde_json::to_string_pretty(&state).unwrap() + "\n",
    )
    .unwrap();
    std::fs::write(p.path("ws/CLAUDE.md"), format!("token: {HELD_VALUE}\n")).unwrap();
}

/// The fake `ssh` of M2 spec §7. It logs each call to `$ESCADRE_FAKE_SSH_ROOT/calls`, each
/// argument on its own line to `args.log` and the environment it was started with to `env.log`,
/// skips the options up to `--` (`-O exit` exits 0), then runs the command with `sh`, stdin
/// passed through, in `HOME=$ESCADRE_FAKE_SSH_ROOT/<host>/home`. Like a real host, the command
/// sees only `HOME`, `PATH` and what `<host>/env` sets, never this machine's environment.
/// `down.internal` is unreachable. `echo.internal` fails every write whose content holds a
/// channel token (`Token"`), copying that content to stderr on one line.
pub const FAKE_SSH: &str = r#"#!/bin/sh
printf '%s\n' "$*" >> "$ESCADRE_FAKE_SSH_ROOT/calls"
for arg in "$@"; do printf '%s\n' "$arg" >> "$ESCADRE_FAKE_SSH_ROOT/args.log"; done
env >> "$ESCADRE_FAKE_SSH_ROOT/env.log"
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
if [ "$host" = echo.internal ]; then
  stdin="$ESCADRE_FAKE_SSH_ROOT/echo.stdin"
  cat > "$stdin"
  if grep -q 'Token"' "$stdin"; then tr '\n' ' ' < "$stdin" >&2; exit 1; fi
  exec < "$stdin"
fi
HOME="$ESCADRE_FAKE_SSH_ROOT/$host/home"
mkdir -p "$HOME" && cd "$HOME" || exit 255
exec env -i HOME="$HOME" PATH="$PATH" sh -c '
if [ -f "$1" ]; then set -a; . "$1"; set +a; fi
eval "$2"' sh "$ESCADRE_FAKE_SSH_ROOT/$host/env" "$1"
"#;

/// A project plus the fake `ssh`: its script sits in `bin`, first on `PATH`; hosts live in `root`.
pub struct Fleet {
    pub project: Project,
    pub root: TempDir,
    bin: TempDir,
}

impl Fleet {
    pub fn new(config: &str) -> Fleet {
        let fleet = Fleet {
            project: project_with(config),
            root: TempDir::new().unwrap(),
            bin: TempDir::new().unwrap(),
        };
        fleet.install("ssh", FAKE_SSH);
        fleet
    }

    /// Puts `script` on the `PATH` of `escadre`, next to the fake `ssh`, as `name`.
    pub fn install(&self, name: &str, script: &str) {
        let path = self.bin.path().join(name);
        std::fs::write(&path, script).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    /// `escadre` in the project dir, reaching hosts through the fake `ssh` only.
    pub fn escadre(&self) -> Command {
        let mut path = std::ffi::OsString::from(self.bin.path());
        path.push(":");
        path.push(SYSTEM_PATH);
        let mut cmd = self.project.escadre();
        cmd.env("PATH", path)
            .env("ESCADRE_FAKE_SSH_ROOT", self.root.path());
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

    /// Every argument `ssh` got so far, one per line.
    pub fn args_log(&self) -> String {
        std::fs::read_to_string(self.root.path().join("args.log")).unwrap_or_default()
    }

    /// Every `ssh` call so far, one line of arguments each.
    pub fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.path().join("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// The environment of each `ssh` call so far, one `NAME=value` line per variable.
    pub fn env_log(&self) -> String {
        std::fs::read_to_string(self.root.path().join("env.log")).unwrap_or_default()
    }

    /// The names of the variables each `ssh` call so far was started with, one per variable.
    pub fn ssh_env(&self) -> Vec<String> {
        self.env_log()
            .lines()
            .filter_map(|line| Some(line.split_once('=')?.0.to_string()))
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
