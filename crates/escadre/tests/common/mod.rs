#![allow(dead_code)]

pub mod sweep;

use std::path::Path;

use assert_cmd::Command;
use tempfile::TempDir;

/// The `github` tool and a `reviewer` agent body, as the CLI tests write them.
pub const TOOLS: &str = "tools:\n  github:\n    command: npx\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n";
pub const REVIEWER: &str = "    provider: claude-code\n    workspace: ./ws\n    role: ./reviewer.md\n    tools: [github]\n    rights:\n      allow: [files.read]\n";

/// What `PATH` holds besides a test's own fakes: an `ssh` that refuses to run, then the system's
/// tools, never an agent tool. So a test reaches hosts through `Fleet`'s fake `ssh` or not at all.
pub fn system_path() -> String {
    format!("{}:/usr/bin:/bin", no_ssh().display())
}

/// The directory of the `ssh` that refuses to run, made once per test binary under Cargo's
/// temp dir for tests.
fn no_ssh() -> &'static Path {
    static DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    DIR.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("no-ssh");
        std::fs::create_dir_all(&dir).unwrap();
        // Written aside, then renamed: test binaries running at once each see a whole script.
        let aside = dir.join(format!("ssh.{}", std::process::id()));
        std::fs::write(&aside, NO_SSH).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&aside, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        std::fs::rename(&aside, dir.join("ssh")).unwrap();
        dir
    })
}

/// What a test reaching a host without `Fleet` runs instead of the real `ssh`.
const NO_SSH: &str =
    "#!/bin/sh\necho 'ssh: tests reach hosts only through the fake ssh' >&2\nexit 255\n";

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
    /// environment: no provider home (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OPENCLAW_*`), no API
    /// key, no proxy, no value a test resolves unless the test sets it, and no agent tool on
    /// `PATH`. API requests may reach only `127.0.0.1` and `[::1]` (M6 spec §10), by default a
    /// closed port: a test that forgets its fake server fails with `api/unreachable`. A probe
    /// waits 60 seconds for `--version`, not 5, so a fake tool answers on a loaded machine.
    pub fn escadre_in(&self, cwd: &Path) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_escadre"));
        cmd.current_dir(cwd)
            .env_clear()
            .env("PATH", system_path())
            .env("HOME", self.home.path())
            .env("NO_COLOR", "1")
            .env("GITHUB_TOKEN", "s3cret")
            .env("ESCADRE_TEST_LOOPBACK_ONLY", "1")
            .env("ESCADRE_ANTHROPIC_BASE_URL", "http://127.0.0.1:9")
            .env("ESCADRE_TEST_PROBE_TIMEOUT", "60");
        cmd
    }

    pub fn path(&self, relative: &str) -> std::path::PathBuf {
        self.dir.path().join(relative)
    }

    pub fn read(&self, relative: &str) -> String {
        std::fs::read_to_string(self.path(relative)).unwrap()
    }
}

/// `cmd` with stdout and stderr in one pipe, so its output shows in the order it's written: the
/// exit code and that output. `cmd` is the harness's, which starts from an empty environment.
pub fn merged(cmd: &Command) -> (Option<i32>, String) {
    use std::io::Read;
    // The same command, environment included: the harness's `Command` can't take the pipe.
    let mut piped = std::process::Command::new(cmd.get_program());
    piped.env_clear().args(cmd.get_args());
    if let Some(dir) = cmd.get_current_dir() {
        piped.current_dir(dir);
    }
    for (name, value) in cmd.get_envs() {
        if let Some(value) = value {
            piped.env(name, value);
        }
    }
    let (mut reader, writer) = std::io::pipe().unwrap();
    piped.stdout(writer.try_clone().unwrap()).stderr(writer);
    let mut child = piped.spawn().unwrap();
    // This side's copies of the pipe go with `piped`, so the read ends with the child.
    drop(piped);
    let mut output = String::new();
    reader.read_to_string(&mut output).unwrap();
    (child.wait().unwrap().code(), output)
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
/// sees only `HOME`, `PATH` (`<host>/bin`, then `/usr/bin:/bin`, M7 spec §13) and what
/// `<host>/env` sets, never this machine's environment or tools.
/// `down.internal` is unreachable. `echo.internal`, and a host `Fleet::echo_writes` marks, fail
/// every write whose content holds a token (`Token"` in OpenClaw's JSON, a `_TOKEN` key in
/// Hermes's YAML and dotenv), copying that content to stderr on one line. For a host
/// `Fleet::record_writes` marks, each call's input is kept in `<host>/writes`.
/// For a host `Fleet::fail_write` marks, the write it names fails with `disk full`.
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
dir="$ESCADRE_FAKE_SSH_ROOT/$host"
echoes=no
if [ "$host" = echo.internal ] || [ -e "$dir/echo" ]; then echoes=yes; fi
if [ "$echoes" = yes ] || [ -d "$dir/writes" ]; then
  stdin=$(mktemp "$ESCADRE_FAKE_SSH_ROOT/stdin.XXXXXX")
  cat > "$stdin"
  if [ -f "$dir/failcount" ] && [ -s "$stdin" ]; then
    left=$(( $(cat "$dir/failcount") - 1 ))
    echo "$left" > "$dir/failcount"
    if [ "$left" -eq 0 ]; then
      rm -f "$dir/failcount" "$stdin"
      echo "disk full" >&2
      exit 1
    fi
  fi
  if [ "$echoes" = yes ] && grep -q -e 'Token"' -e '_TOKEN' "$stdin"; then
    tr '\n' ' ' < "$stdin" >&2
    rm -f "$stdin"
    exit 1
  fi
  if [ -d "$dir/writes" ] && [ -s "$stdin" ]; then
    cp "$stdin" "$dir/writes/$(printf '%04d' "$(( $(ls "$dir/writes" | wc -l) ))")"
  fi
  exec < "$stdin"
  rm -f "$stdin"
fi
HOME="$ESCADRE_FAKE_SSH_ROOT/$host/home"
mkdir -p "$HOME" && cd "$HOME" || exit 255
exec env -i HOME="$HOME" PATH="$ESCADRE_FAKE_SSH_ROOT/$host/bin:/usr/bin:/bin" sh -c '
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
        path.push(system_path());
        let mut cmd = self.project.escadre();
        cmd.env("PATH", path)
            .env("ESCADRE_FAKE_SSH_ROOT", self.root.path());
        cmd
    }

    /// The directory of the fake `ssh`, for a test that sets its own `PATH`.
    pub fn bin_path(&self) -> String {
        self.bin.path().display().to_string()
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

    /// Makes `host` fail every write holding a token from now on (`Token"` in OpenClaw's JSON, a
    /// `_TOKEN` key in Hermes's YAML and dotenv), the way `echo.internal` does, copying its content
    /// to stderr.
    pub fn echo_writes(&self, host: &str) {
        let dir = self.root.path().join(host);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("echo"), "").unwrap();
    }

    /// Makes `host` write again what it's given.
    pub fn stop_echoing(&self, host: &str) {
        std::fs::remove_file(self.root.path().join(host).join("echo")).unwrap();
    }

    /// Keeps what each call to `host` gets on stdin from now on: what Escadre writes there.
    pub fn record_writes(&self, host: &str) {
        std::fs::create_dir_all(self.root.path().join(host).join("writes")).unwrap();
    }

    /// Makes the `nth` write to `host` from now on fail with `disk full`, nothing written, and
    /// keeps what the others write, as `record_writes` does.
    pub fn fail_write(&self, host: &str, nth: usize) {
        self.record_writes(host);
        std::fs::write(
            self.root.path().join(host).join("failcount"),
            nth.to_string(),
        )
        .unwrap();
    }

    /// What `host` was given to write since `record_writes`, in order.
    pub fn writes(&self, host: &str) -> Vec<String> {
        let dir = self.root.path().join(host).join("writes");
        let mut names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        names.sort();
        names
            .iter()
            .map(|path| std::fs::read_to_string(path).unwrap())
            .collect()
    }

    /// Rewrites `escadre.yaml`.
    pub fn configure(&self, config: &str) {
        std::fs::write(self.project.path("escadre.yaml"), config).unwrap();
    }
}

/// A project dir with nothing in it, and a separate, empty home.
pub fn empty_project() -> Project {
    Project {
        dir: TempDir::new().unwrap(),
        home: TempDir::new().unwrap(),
    }
}

/// Copies of the fake tool (M7 spec §13) in a temp `bin`, and the log every copy appends to.
/// `PATH` for a command is that `bin`, then `system_path()`, so a real tool installed elsewhere is
/// never found and `ssh` still refuses to run.
pub struct Tools {
    pub bin: TempDir,
    log_dir: TempDir,
}

/// One run of a fake tool, as it logged it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ToolRun {
    pub name: String,
    pub args: String,
    pub cwd: String,
    pub vars: String,
    pub pid: String,
}

/// `path`, once it's the fake tool's binary: a CLI test run on its own doesn't build it.
pub fn fake_tool_at(path: &Path) -> std::path::PathBuf {
    assert!(
        path.is_file(),
        "{} is missing: run cargo build -p escadre-fake-tool first",
        path.display()
    );
    path.to_path_buf()
}

impl Tools {
    /// The fake tool binary, built next to `escadre` by `cargo test --workspace`.
    pub fn binary() -> std::path::PathBuf {
        fake_tool_at(&Path::new(env!("CARGO_BIN_EXE_escadre")).with_file_name("escadre-fake-tool"))
    }

    pub fn new(names: &[&str]) -> Tools {
        let tools = Tools {
            bin: TempDir::new().unwrap(),
            log_dir: TempDir::new().unwrap(),
        };
        let log = tools.log_dir.path().join("tools.log");
        std::fs::write(
            tools.bin.path().join("fake-tool.log-path"),
            log.to_string_lossy().as_bytes(),
        )
        .unwrap();
        for name in names {
            tools.add(name);
        }
        tools
    }

    /// Copies (never symlinks) the fake tool in as `name`.
    pub fn add(&self, name: &str) {
        self.install(self.bin.path(), name);
    }

    /// Copies the fake tool into `dir` (a fake host's `bin`, say) as `name`, logging to this log.
    pub fn install(&self, dir: &Path, name: &str) {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::copy(Tools::binary(), dir.join(name)).unwrap();
        if dir != self.bin.path() {
            std::fs::copy(
                self.bin.path().join("fake-tool.log-path"),
                dir.join("fake-tool.log-path"),
            )
            .unwrap();
        }
    }

    /// `sleep`, `silent`, `fail` or `stdin` for `name` (M7 spec §13's variants).
    pub fn mode(&self, name: &str, mode: &str) {
        std::fs::write(self.bin.path().join(format!("{name}.mode")), mode).unwrap();
    }

    /// `<before><bin>:<system_path()>`.
    pub fn search_path(&self, before: &str) -> std::ffi::OsString {
        format!("{before}{}:{}", self.bin.path().display(), system_path()).into()
    }

    pub fn runs(&self) -> Vec<ToolRun> {
        std::fs::read_to_string(self.log_dir.path().join("tools.log"))
            .unwrap_or_default()
            .lines()
            .map(|line| {
                let f: Vec<&str> = line.split('\t').collect();
                ToolRun {
                    name: f[0].into(),
                    args: f[1].into(),
                    cwd: f[2].into(),
                    vars: f[3].into(),
                    pid: f[4].into(),
                }
            })
            .collect()
    }

    /// Every run was `<tool> --version`, from a directory that's gone, seeing only `HOME` and
    /// `PATH` (M7 spec §13).
    pub fn assert_only_version(&self) {
        for run in self.runs() {
            assert_eq!(
                run.args, "--version",
                "{} ran with other arguments",
                run.name
            );
            assert!(
                !Path::new(&run.cwd).exists(),
                "{} ran in {}, which still exists",
                run.name,
                run.cwd
            );
            assert_eq!(
                run.vars, "HOME,PATH",
                "{} saw more than HOME and PATH",
                run.name
            );
        }
    }
}

impl Project {
    /// `escadre` in the project dir with `tools` first on `PATH`, then `system_path()`.
    pub fn escadre_with(&self, tools: &Tools) -> Command {
        let mut cmd = self.escadre();
        cmd.env("PATH", tools.search_path(""));
        cmd
    }
}
