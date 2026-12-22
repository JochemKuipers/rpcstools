use std::path::PathBuf;

use anyhow::Result;
use clap::{Parser, Subcommand};

pub mod rpcs3;
pub mod sfo;
pub mod sony;
pub mod update;

#[derive(Debug, Parser)]
#[command(
    name = "rpcstools",
    version,
    about = "Download and install official PS3 game updates for RPCS3"
)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// List discovered games and installed versions
    List {
        /// RPCS3 config or data directory
        #[arg(long)]
        rpcs3_dir: Option<PathBuf>,
    },
    /// Download official updates and install them into RPCS3
    Update {
        /// RPCS3 config or data directory
        #[arg(long)]
        rpcs3_dir: Option<PathBuf>,
        /// Path to the rpcs3 executable
        #[arg(long)]
        rpcs3_bin: Option<PathBuf>,
        /// Limit work to one title ID
        #[arg(long)]
        title: Option<String>,
        /// Download PKGs without installing them
        #[arg(long)]
        download_only: bool,
        /// Folder of previously downloaded PKGs to reuse
        #[arg(long)]
        input: Option<PathBuf>,
        /// Save downloaded PKGs to this folder
        #[arg(long)]
        output: Option<PathBuf>,
        /// Print the plan without downloading or installing
        #[arg(long)]
        dry_run: bool,
    },
    /// Download every official update PKG for discovered games
    Download {
        /// RPCS3 config or data directory
        #[arg(long)]
        rpcs3_dir: Option<PathBuf>,
        /// Limit work to one title ID
        #[arg(long)]
        title: Option<String>,
        /// Folder to store PKG files
        #[arg(long)]
        output: PathBuf,
        /// Print the plan without downloading
        #[arg(long)]
        dry_run: bool,
    },
}

pub fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Command::List { rpcs3_dir } => rpcs3::list_games(rpcs3_dir.as_deref()),
        Command::Update {
            rpcs3_dir,
            rpcs3_bin,
            title,
            download_only,
            input,
            output,
            dry_run,
        } => update::run_update(update::UpdateRequest {
            rpcs3_dir,
            rpcs3_bin,
            title,
            download_only,
            input,
            output,
            dry_run,
            all_packages: false,
        }),
        Command::Download {
            rpcs3_dir,
            title,
            output,
            dry_run,
        } => update::run_update(update::UpdateRequest {
            rpcs3_dir,
            rpcs3_bin: None,
            title,
            download_only: true,
            input: None,
            output: Some(output),
            dry_run,
            all_packages: true,
        }),
    }
}
