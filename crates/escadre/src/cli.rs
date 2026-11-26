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
        /// copy an example project instead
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
        /// hand bots to their new agents (stop the old gateways first)
        #[arg(long)]
        handover: bool,
    },
    /// Show changes made outside Escadre
    Drift,
    /// Bring existing agents under management
    Import {
        /// only these agents
        #[arg(value_name = "name")]
        names: Vec<String>,
        /// look for one provider's agents only
        #[arg(long, value_name = "p")]
        provider: Option<String>,
        /// look on a target instead of this machine
        #[arg(long, value_name = "target")]
        on: Option<String>,
        /// also look in this workspace (claude-code and codex)
        #[arg(long, value_name = "dir")]
        path: Vec<String>,
        /// import the one agent named under another name
        #[arg(long = "as", value_name = "name")]
        rename: Option<String>,
    },
    /// Show every agent and whether it matches escadre.yaml
    Status,
    /// Check your setup and point at fixes
    Doctor,
    /// Remove agents
    Destroy,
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
            Command::Destroy => "destroy",
        }
    }
}
