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
    /// Path to escadre.yaml (default: the nearest one in this directory or a parent)
    #[arg(long, global = true, value_name = "path")]
    pub config: Option<PathBuf>,
    /// Apply or destroy without asking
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
    Validate,
    /// Preview changes
    Plan,
    /// Apply changes
    Apply {
        /// hand bots to their new agents (stop the old gateways first)
        #[arg(long)]
        handover: bool,
    },
    /// Show changes made outside Escadre
    Drift,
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
            Command::Validate => "validate",
            Command::Plan => "plan",
            Command::Apply { .. } => "apply",
            Command::Drift => "drift",
            Command::Status => "status",
            Command::Doctor => "doctor",
            Command::Destroy => "destroy",
        }
    }
}
