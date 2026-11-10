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
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Subcommand)]
pub enum Command {
    /// Check your configuration
    Validate,
    /// Preview changes
    Plan,
    /// Apply changes
    Apply,
    /// Show changes made outside Escadre
    Drift,
    /// Remove agents
    Destroy,
}
