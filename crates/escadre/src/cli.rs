use std::path::PathBuf;

use clap::{Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "escadre",
    bin_name = "escadre",
    version,
    about = "Infrastructure as code for AI agents"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
    /// Path to escadre.yaml (default: the nearest one in this directory or a parent; init writes ./escadre.yaml)
    #[arg(long, global = true, value_name = "path")]
    pub config: Option<PathBuf>,
    /// Don't ask; with import, write what the preview shows
    #[arg(short = 'y', long, global = true)]
    pub yes: bool,
    /// Print one JSON document instead of text, and never prompt
    #[arg(long, global = true)]
    pub json: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Create a starter escadre.yaml for the tools on this machine
    Init {
        /// Copy an example project instead
        #[arg(long, value_name = "name")]
        example: Option<String>,
    },
    /// Check your configuration
    Validate {
        /// Require an owner on every agent
        #[arg(long)]
        strict: bool,
    },
    /// Preview changes
    Plan {
        /// Compare with the recorded state only, without reaching any host or account
        #[arg(long)]
        offline: bool,
    },
    /// Apply changes
    Apply {
        /// Hand bots to their new agents (stop the old gateways first)
        #[arg(long)]
        handover: bool,
        /// Remove the lock an interrupted run left, then continue
        #[arg(long, value_name = "id", value_parser = lock_id, help_heading = "State")]
        force_unlock: Option<String>,
        /// Start the shared state from nothing (first apply only)
        #[arg(long, help_heading = "State")]
        init_state: bool,
    },
    /// Show changes made outside Escadre
    Drift,
    /// Bring existing agents under management
    Import {
        /// Only these agents
        #[arg(value_name = "name")]
        names: Vec<String>,
        /// Look for one provider's agents only
        #[arg(long, value_name = "provider")]
        provider: Option<String>,
        /// Look on a target instead of this machine
        #[arg(long, value_name = "target")]
        on: Option<String>,
        #[arg(long, value_name = "dir", help = crate::import::path_help())]
        path: Vec<String>,
        /// Import the one agent named under another name
        #[arg(long = "as", value_name = "name")]
        rename: Option<String>,
        /// Owner of the imported agents
        #[arg(long, value_name = "owner")]
        owner: Option<String>,
        /// Remove the lock an interrupted run left, then continue
        #[arg(long, value_name = "id", value_parser = lock_id, help_heading = "State")]
        force_unlock: Option<String>,
        /// Start the shared state from nothing (when there's none yet)
        #[arg(long, help_heading = "State")]
        init_state: bool,
    },
    /// Show every agent and whether it matches escadre.yaml
    Status,
    /// Check your setup and point at fixes
    Doctor,
    /// Remove agents
    Destroy {
        /// Remove the lock an interrupted run left, then continue
        #[arg(long, value_name = "id", value_parser = lock_id, help_heading = "State")]
        force_unlock: Option<String>,
    },
    /// Print CODEOWNERS lines for your agents
    Owners {
        /// Also list this owner on every line
        #[arg(long, value_name = "owner")]
        add: Vec<String>,
    },
    /// Work on the state and its lock directly
    State {
        #[command(subcommand)]
        command: StateCommand,
    },
}

#[derive(Clone, Debug, PartialEq, Eq, Subcommand)]
pub enum StateCommand {
    /// Replace the state with a file, under the lock
    Push {
        /// The state file to save, such as a copy you edited
        #[arg(value_name = "file")]
        file: PathBuf,
        /// Remove the lock an interrupted run left, then continue
        #[arg(long, value_name = "id", value_parser = lock_id, help_heading = "State")]
        force_unlock: Option<String>,
    },
    /// Remove a lock an interrupted run left
    Unlock {
        /// The lock's id, as the message about it names it
        #[arg(value_name = "id", value_parser = lock_id)]
        id: String,
    },
}

/// A lock id (M9 spec §7.2): 12 lowercase hex digits.
fn lock_id(value: &str) -> Result<String, String> {
    if escadre_core::is_lock_id(value) {
        Ok(value.to_string())
    } else {
        Err("a lock id is 12 lowercase hex digits, for example 3f9a1c07b2de".into())
    }
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Command::Init { .. } => "init",
            Command::Validate { .. } => "validate",
            Command::Plan { .. } => "plan",
            Command::Apply { .. } => "apply",
            Command::Drift => "drift",
            Command::Import { .. } => "import",
            Command::Status => "status",
            Command::Doctor => "doctor",
            Command::Destroy { .. } => "destroy",
            Command::Owners { .. } => "owners",
            Command::State {
                command: StateCommand::Push { .. },
            } => "state-push",
            Command::State {
                command: StateCommand::Unlock { .. },
            } => "state-unlock",
        }
    }

    /// The command a lock record names (M9 spec §7.2): `state push`, else `name()`.
    pub fn lock_command(&self) -> &'static str {
        match self {
            Command::State {
                command: StateCommand::Push { .. },
            } => "state push",
            _ => self.name(),
        }
    }

    /// `state push`: the state is taken over, whatever it holds (M9 spec §7.10).
    pub fn takes_over(&self) -> bool {
        matches!(
            self,
            Command::State {
                command: StateCommand::Push { .. }
            }
        )
    }

    /// Whether the command locks the state before it reads it (M9 spec §7.1).
    pub fn locks(&self) -> bool {
        matches!(self, Command::Apply { .. } | Command::Destroy { .. })
    }

    /// `--init-state`: a missing shared state may be started (M9 spec §7.6).
    pub fn init_state(&self) -> bool {
        matches!(
            self,
            Command::Apply {
                init_state: true,
                ..
            } | Command::Import {
                init_state: true,
                ..
            }
        )
    }

    /// The lock `--force-unlock` names.
    pub fn force_unlock(&self) -> Option<&str> {
        match self {
            Command::Apply { force_unlock, .. }
            | Command::Destroy { force_unlock }
            | Command::Import { force_unlock, .. }
            | Command::State {
                command: StateCommand::Push { force_unlock, .. },
            } => force_unlock.as_deref(),
            _ => None,
        }
    }
}
