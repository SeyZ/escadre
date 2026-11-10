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
    let dir = TempDir::new().unwrap();
    std::fs::write(dir.path().join("reviewer.md"), "Review pull requests.\n").unwrap();
    std::fs::write(
        dir.path().join("escadre.yaml"),
        format!("{TOOLS}agents:\n  reviewer:\n{agent}"),
    )
    .unwrap();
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
