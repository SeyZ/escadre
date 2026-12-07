#![allow(dead_code)]

pub mod git;
pub mod sweep;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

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

/// A temp dir named `escadre-…`, never `.tmp…`: every dir the harness makes is one, so the read
/// jail's walk rules, which let a read reach an entry directly in a dot directory of an ancestor
/// of a root (M8 spec §2.5), never reach into another test's dirs, all siblings under the
/// system's temp dir.
pub fn temp_dir() -> TempDir {
    tempfile::Builder::new()
        .prefix("escadre-")
        .tempdir()
        .unwrap()
}

/// Copies `from`'s tree into a fresh `temp_dir()`: a test plans a checkout's example there, so
/// no root of the jail is inside the checkout (DECISIONS 96).
pub fn copy_to_temp(from: &Path) -> TempDir {
    fn copy(from: &Path, to: &Path) {
        std::fs::create_dir_all(to).unwrap();
        for entry in std::fs::read_dir(from).unwrap() {
            let entry = entry.unwrap();
            let target = to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir() {
                copy(&entry.path(), &target);
            } else {
                std::fs::copy(entry.path(), target).unwrap();
            }
        }
    }
    let dir = temp_dir();
    copy(from, dir.path());
    dir
}

/// Whether `root` may be a root of the jail: neither inside `checkout` or `home` (the walk rules
/// would open their files, `~/.ssh` among them) nor one of their ancestors (`/`, `/Users`), which
/// would hold them. Compares the paths as given, reading nothing.
pub fn jail_root_allowed(root: &Path, checkout: &Path, home: Option<&Path>) -> bool {
    let apart = |guarded: &Path| !root.starts_with(guarded) && !guarded.starts_with(root);
    apart(checkout) && home.is_none_or(apart)
}

/// A project dir, a separate, empty home and an empty system root (M8 spec §13).
pub struct Project {
    pub dir: TempDir,
    pub home: TempDir,
    /// `ESCADRE_SYSTEM_ROOT`: a system path like `/etc/opencode` is read under it.
    pub system: TempDir,
}

/// `escadre.yaml` with `TOOLS` and one `reviewer` agent whose body is `agent`, plus `reviewer.md`.
pub fn project(agent: &str) -> Project {
    project_with(&format!("{TOOLS}agents:\n  reviewer:\n{agent}"))
}

/// A project whose `escadre.yaml` is `config`, plus `reviewer.md`.
pub fn project_with(config: &str) -> Project {
    let dir = temp_dir();
    std::fs::write(dir.path().join("reviewer.md"), "Review pull requests.\n").unwrap();
    std::fs::write(dir.path().join("escadre.yaml"), config).unwrap();
    Project::in_dir(dir)
}

impl Project {
    /// A project in `dir`, with a fresh home and system root.
    pub fn in_dir(dir: TempDir) -> Project {
        Project {
            dir,
            home: temp_dir(),
            system: temp_dir(),
        }
    }

    /// `escadre` run in the project dir.
    pub fn escadre(&self) -> Command {
        self.escadre_in(self.dir.path())
    }

    /// `escadre` run in `cwd` with only `PATH`, the project's home, no color and a secret in its
    /// environment: no provider home (`CLAUDE_CONFIG_DIR`, `CODEX_HOME`, `OPENCLAW_*`, nor M8
    /// spec §13's `XDG_CONFIG_HOME`, `OPENCODE_CONFIG`, `GROK_HOME`, ...), no API key, no proxy,
    /// no value a test resolves unless the test sets it, and no agent tool on `PATH`. API
    /// requests may reach only `127.0.0.1` and `[::1]` (M6 spec §10), by default a closed port: a
    /// test that forgets its fake server fails with `api/unreachable`. A probe waits 60 seconds
    /// for `--version`, not 5, so a fake tool answers on a loaded machine. System paths are read
    /// under the project's system root, and a provider's read anywhere but the project, its home
    /// and that root fails (the read jail).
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
            .env("ESCADRE_TEST_PROBE_TIMEOUT", "60")
            .env("ESCADRE_SYSTEM_ROOT", self.system.path())
            .env("ESCADRE_TEST_FS_ROOTS", self.fs_roots(&[]));
        cmd
    }

    /// `escadre`, letting providers also reach `extra`: a test whose agents' files live
    /// elsewhere, such as a shipped example or a provider home it points somewhere else, says so.
    pub fn escadre_with_roots(&self, extra: &[&Path]) -> Command {
        let mut cmd = self.escadre();
        cmd.env("ESCADRE_TEST_FS_ROOTS", self.fs_roots(extra));
        cmd
    }

    /// `ESCADRE_TEST_FS_ROOTS`: the project dir, its home, its system root, then `extra`. Panics
    /// when an extra root fails [`jail_root_allowed`] against the checkout and the real `HOME`
    /// cargo runs with (the binary only sees the test's temp home, so this is the real home's
    /// guard; DECISIONS 96).
    pub fn fs_roots(&self, extra: &[&Path]) -> OsString {
        let real = |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.into());
        let checkout = real(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."));
        let home = std::env::var_os("HOME").map(|home| real(Path::new(&home)));
        for root in extra {
            let root = real(root);
            assert!(
                jail_root_allowed(&root, &checkout, home.as_deref()),
                "{} can't be a root of the jail: it's inside the checkout or your home, or holds one",
                root.display()
            );
        }
        let own = [self.dir.path(), self.home.path(), self.system.path()];
        std::env::join_paths(own.iter().chain(extra)).unwrap()
    }

    /// `path`, an absolute system path such as `/etc/opencode/opencode.json`, under the
    /// system root, where `inspect` reads it.
    pub fn system_path(&self, path: &str) -> PathBuf {
        self.system.path().join(path.trim_start_matches('/'))
    }

    /// The home tree now, to compare with after a command (M8 spec §13 "Nothing outside `W`").
    pub fn home_snapshot(&self) -> Snapshot {
        Snapshot::of(self.home.path())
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
            root: temp_dir(),
            bin: temp_dir(),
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

    /// `escadre` in the project dir, reaching hosts through the fake `ssh` only. Hosts see the
    /// project's system root; the hosts' root isn't in the jail, since only `ssh` reaches it.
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

/// A project dir with nothing in it, and a separate, empty home and system root.
pub fn empty_project() -> Project {
    Project::in_dir(temp_dir())
}

/// M8 spec §2.8's tools, which every M8 provider's end-to-end test starts from.
pub const EXAMPLE_TOOLS: &str = "tools:\n  github:\n    command: npx\n    args: [\"-y\", \"@modelcontextprotocol/server-github\"]\n    env:\n      GITHUB_PERSONAL_ACCESS_TOKEN: ${GITHUB_TOKEN}\n  docs:\n    url: https://mcp.example.com/mcp\n    headers:\n      Authorization: Bearer ${DOCS_TOKEN}\n";
/// §2.8's `roles/reviewer.md`.
pub const EXAMPLE_ROLE: &str = "You review pull requests.\n";
/// §2.8's `skills/code-review/SKILL.md`, front matter first.
pub const EXAMPLE_SKILL: &str = "---\nname: code-review\ndescription: Review a pull request for bugs and missing tests.\n---\n\nRead the diff, then list each bug and each missing test.\n";
/// The instruction file every M8 section writes from §2.8's role (§2.2).
pub const EXAMPLE_INSTRUCTIONS: &str =
    "<!-- Managed by Escadre. Edit escadre.yaml instead. -->\n\nYou review pull requests.\n";

/// §2.8's `escadre.yaml`: its tools, then `reviewer` on `provider` in `~/agents/reviewer`, with
/// `model` after `provider` when set, the agent's `tools`, and `rights` as `(level, "a, b")`
/// pairs (`rights: {}` when empty). `reviewer` is last, so `on_one_host` moves no line.
pub fn example_config(
    provider: &str,
    model: Option<&str>,
    tools: &[&str],
    rights: &[(&str, &str)],
) -> String {
    let model = model
        .map(|m| format!("    model: {m}\n"))
        .unwrap_or_default();
    let rights = match rights {
        [] => "    rights: {}\n".to_string(),
        levels => {
            let lines: String = levels
                .iter()
                .map(|(level, list)| format!("      {level}: [{list}]\n"))
                .collect();
            format!("    rights:\n{lines}")
        }
    };
    format!(
        "{EXAMPLE_TOOLS}\nagents:\n  reviewer:\n    provider: {provider}\n{model}    workspace: ~/agents/reviewer\n    role: ./roles/reviewer.md\n    skills: [./skills/code-review]\n    tools: [{}]\n{rights}",
        tools.join(", ")
    )
}

/// `config` with its last agent on target `ci`, whose one host is `ci-1.internal`. Both come
/// after that agent, so every line of `config`, and every location a diagnostic names, stays.
pub fn on_one_host(config: &str) -> String {
    format!("{config}    on: ci\ntargets:\n  ci:\n    hosts: [ci-1.internal]\n")
}

/// Writes §2.8's role and skill into the project in `dir`.
pub fn example_sources(dir: &Path) {
    std::fs::create_dir_all(dir.join("roles")).unwrap();
    std::fs::write(dir.join("roles/reviewer.md"), EXAMPLE_ROLE).unwrap();
    std::fs::create_dir_all(dir.join("skills/code-review")).unwrap();
    std::fs::write(dir.join("skills/code-review/SKILL.md"), EXAMPLE_SKILL).unwrap();
}

/// A project holding only `config` as `escadre.yaml` and §2.8's role and skill.
pub fn example_project(config: &str) -> Project {
    let p = empty_project();
    std::fs::write(p.path("escadre.yaml"), config).unwrap();
    example_sources(p.dir.path());
    p
}

/// Every file under `dir`, by its path relative to `dir`, with its content.
pub fn files_under(dir: &Path) -> BTreeMap<String, String> {
    let mut found = BTreeMap::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in std::fs::read_dir(&current).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let relative = path.strip_prefix(dir).unwrap().display().to_string();
                found.insert(relative, std::fs::read_to_string(&path).unwrap());
            }
        }
    }
    found
}

/// `entries` as `files_under` gives them, to compare with what a command wrote.
pub fn files(entries: &[(&str, &str)]) -> BTreeMap<String, String> {
    entries
        .iter()
        .map(|(path, content)| (path.to_string(), content.to_string()))
        .collect()
}

/// Writes each `(path, content)` of `entries` under `dir`, creating its parents: your own
/// settings in a home, say, such as Cursor's `~/.cursor/cli-config.json`.
pub fn write_files(dir: &Path, entries: &[(&str, &str)]) {
    for (path, content) in entries {
        let path = dir.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
}

/// Where §2.8's `reviewer` runs in an end-to-end test, and how the output names it there.
pub struct Place<'a> {
    /// `escadre <args>` in the project.
    pub escadre: &'a dyn Fn(&[&str]) -> Command,
    /// The home `~/agents/reviewer` is in: this machine's, or the host's.
    pub home: &'a Path,
    /// After the agent's line in a plan: empty, or `  on <target>`.
    pub on: &'a str,
    /// After the agent in an `inspect` diagnostic: empty, or ` on <host>`.
    pub host: &'a str,
    /// Before a file's label in `drift` and in a plan: empty, or `<host>:`.
    pub label: &'a str,
}

impl<'a> Place<'a> {
    /// This machine, whose home is `home`.
    pub fn here(escadre: &'a dyn Fn(&[&str]) -> Command, home: &'a Path) -> Place<'a> {
        Place {
            escadre,
            home,
            on: "",
            host: "",
            label: "",
        }
    }

    /// `ci-1.internal` behind the fake `ssh`, as `on_one_host` places the agent, whose home is
    /// `home` (`Fleet::home("ci-1.internal")`).
    pub fn on_one_host(escadre: &'a dyn Fn(&[&str]) -> Command, home: &'a Path) -> Place<'a> {
        Place {
            escadre,
            home,
            on: "  on ci",
            host: " on ci-1.internal",
            label: "ci-1.internal:",
        }
    }

    /// `W`: `~/agents/reviewer` there.
    pub fn workspace(&self) -> PathBuf {
        self.home.join("agents/reviewer")
    }
}

/// A project left with no `escadre.yaml`, state or sources after its `apply` of `config` wrote
/// `~/agents/reviewer`: a workspace Escadre wrote, for `import --path` to find.
pub fn written_elsewhere(config: &str, tools: &Tools) -> Project {
    written_elsewhere_with(config, tools, &[])
}

/// `written_elsewhere`, with `home` written into the home before `apply` (`write_files`): the
/// settings of your own that the provider needs for `apply` to pass, which stay there.
pub fn written_elsewhere_with(config: &str, tools: &Tools, home: &[(&str, &str)]) -> Project {
    left_after_apply(config, tools, home, &[])
}

/// `written_elsewhere`, its `apply` run with `values` in the environment: the tool values a
/// provider that writes them (`kimi`, M8 spec §8.5) puts into the workspace, which nothing in
/// the project keeps afterwards.
pub fn written_elsewhere_with_values(
    config: &str,
    tools: &Tools,
    values: &[(&str, &str)],
) -> Project {
    left_after_apply(config, tools, &[], values)
}

/// `example_project(config)` applied with `home` written first and `values` set, then left
/// without `escadre.yaml`, its state, roles and skills. The apply's output is checked through
/// `output()`, so a failure never prints the values in its environment.
fn left_after_apply(
    config: &str,
    tools: &Tools,
    home: &[(&str, &str)],
    values: &[(&str, &str)],
) -> Project {
    let p = example_project(config);
    write_files(p.home.path(), home);
    let out = p
        .escadre_with(tools)
        .envs(values.iter().copied())
        .args(["apply", "--yes"])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "apply failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    std::fs::remove_file(p.path("escadre.yaml")).unwrap();
    for dir in [".escadre", "roles", "skills"] {
        std::fs::remove_dir_all(p.path(dir)).unwrap();
    }
    p
}

/// `escadre import --provider <provider> --path ~/agents/reviewer <args>`, `tools` on `PATH`.
pub fn import_path(p: &Project, tools: &Tools, provider: &str, args: &[&str]) -> Command {
    let mut cmd = p.escadre_with(tools);
    cmd.args(["import", "--provider", provider, "--path"])
        .arg(p.home.path().join("agents/reviewer"))
        .args(args);
    cmd
}

/// Copies of the fake tool (M7 spec §13, M8 §13) in a temp `bin`, and the log every copy appends
/// to. `PATH` for a command is that `bin`, then `system_path()`, so a real tool installed
/// elsewhere is never found and `ssh` still refuses to run. Each name answers `--version` as its
/// tool does: `claude`, `codex`, `openclaw`, `hermes`, `gemini`, `agent`, `opencode`, `pi`,
/// `kimi` and `grok`.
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

/// The example `name`, which `cargo test` builds into `examples/` next to `escadre`, wherever
/// Cargo keeps the test binaries themselves.
pub fn example_binary(name: &str) -> PathBuf {
    let example = Path::new(env!("CARGO_BIN_EXE_escadre"))
        .with_file_name("examples")
        .join(name);
    assert!(
        example.is_file(),
        "{} is missing: run `cargo test -p escadre` (it builds examples)",
        example.display()
    );
    example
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
            bin: temp_dir(),
            log_dir: temp_dir(),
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
        // Write in a child so parallel tests cannot inherit the executable's writable fd
        // between fork and exec, making a later launch fail with ETXTBSY on Linux.
        assert!(
            std::process::Command::new("/bin/cp")
                .env_clear()
                .arg(Tools::binary())
                .arg(dir.join(name))
                .status()
                .unwrap()
                .success()
        );
        if dir != self.bin.path() {
            std::fs::copy(
                self.bin.path().join("fake-tool.log-path"),
                dir.join("fake-tool.log-path"),
            )
            .unwrap();
        }
    }

    /// Copies the fake tool to `<home>/.local/bin/<name>`, where `cursor` runs `agent --version`
    /// (M8 spec §5.9), and returns that directory. A tool in `bin` is on `PATH` elsewhere.
    pub fn install_local_bin(&self, home: &Path, name: &str) -> PathBuf {
        let dir = home.join(".local/bin");
        self.install(&dir, name);
        dir
    }

    /// A variant for `name` in `bin`: `sleep`, `silent`, `fail` or `stdin` (M7 spec §13), or
    /// `as:<tool>`, which answers `--version` as `<tool>` does (M8 spec §13's `agent` printing
    /// grok's line is `as:grok`; its `pi` printing nothing is `silent`).
    pub fn mode(&self, name: &str, mode: &str) {
        self.mode_in(self.bin.path(), name, mode);
    }

    /// `mode` for the copy of `name` in `dir`.
    pub fn mode_in(&self, dir: &Path, name: &str, mode: &str) {
        std::fs::write(dir.join(format!("{name}.mode")), mode).unwrap();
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

    /// `escadre_with`, with `~/.local/bin` before `tools` on `PATH`.
    pub fn escadre_with_local_bin(&self, tools: &Tools) -> Command {
        let first = format!("{}:", self.home.path().join(".local/bin").display());
        let mut cmd = self.escadre();
        cmd.env("PATH", tools.search_path(&first));
        cmd
    }
}

/// What a directory tree holds (M8 spec §13 "Nothing outside `W`"): the absolute path of every
/// file, with a hash of its content, and of every symlink, with its target. Directories count
/// only through what they hold, so creating `W`'s parents or leaving them empty changes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    entries: BTreeMap<PathBuf, Entry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Entry {
    File(u64),
    Link(PathBuf),
}

impl Snapshot {
    /// Walks `dir`, never following a symlink.
    pub fn of(dir: &Path) -> Snapshot {
        let mut entries = BTreeMap::new();
        walk(dir, &mut entries);
        Snapshot { entries }
    }

    /// The paths added, removed or changed between this snapshot and `after`, sorted.
    pub fn changed(&self, after: &Snapshot) -> Vec<PathBuf> {
        let paths: BTreeSet<&PathBuf> = self.entries.keys().chain(after.entries.keys()).collect();
        paths
            .into_iter()
            .filter(|path| self.entries.get(*path) != after.entries.get(*path))
            .cloned()
            .collect()
    }

    /// Panics naming every changed path that isn't one of `allowed` or under one: `W`, and for
    /// the `codex` switch tests `~/.codex/config.toml` too.
    pub fn assert_changed_only_under(&self, after: &Snapshot, allowed: &[&Path]) {
        let outside: Vec<String> = self
            .changed(after)
            .into_iter()
            .filter(|path| !allowed.iter().any(|a| path.starts_with(a)))
            .map(|path| path.display().to_string())
            .collect();
        let allowed: Vec<String> = allowed.iter().map(|a| a.display().to_string()).collect();
        assert!(
            outside.is_empty(),
            "changed outside {}: {}",
            allowed.join(", "),
            outside.join(", ")
        );
    }
}

fn walk(dir: &Path, entries: &mut BTreeMap<PathBuf, Entry>) {
    let Ok(found) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in found {
        let path = entry.unwrap().path();
        let kind = std::fs::symlink_metadata(&path).unwrap().file_type();
        if kind.is_symlink() {
            entries.insert(
                path.clone(),
                Entry::Link(std::fs::read_link(&path).unwrap()),
            );
        } else if kind.is_dir() {
            walk(&path, entries);
        } else {
            let mut hasher = std::hash::DefaultHasher::new();
            std::fs::read(&path).unwrap().hash(&mut hasher);
            entries.insert(path, Entry::File(hasher.finish()));
        }
    }
}
