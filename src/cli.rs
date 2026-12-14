use std::path::PathBuf;

use clap::{ArgAction, Args, Parser, Subcommand};

/// Compare, import and synchronize files and directories.
///
/// differ is a plain command-line tool. It never deletes files automatically:
/// destination-only files are always preserved, and replacements require
/// explicit confirmation.
#[derive(Debug, Parser)]
#[command(
    name = "differ",
    version,
    about = "Compare, import and synchronize files and directories",
    arg_required_else_help = true,
    max_term_width = 100
)]
pub struct Cli {
    #[command(flatten)]
    pub options: GlobalOptions,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Debug, Clone, Args)]
pub struct GlobalOptions {
    /// Show planned operations without changing anything
    #[arg(long, global = true)]
    pub dry_run: bool,

    /// Back up replaced files before modifying them
    #[arg(long, global = true)]
    pub backup: bool,

    /// Directory where backups are stored (implies --backup)
    #[arg(long, global = true, value_name = "DIR")]
    pub backup_dir: Option<PathBuf>,

    /// Traverse directories recursively (enabled by default)
    #[arg(long, global = true, conflicts_with = "no_recursive")]
    pub recursive: bool,

    /// Only scan the top level of each directory
    #[arg(long, global = true)]
    pub no_recursive: bool,

    /// Exclude paths matching a glob pattern (repeatable, comma-separated)
    #[arg(
        long = "ignore",
        global = true,
        value_name = "GLOB",
        value_delimiter = ',',
        action = ArgAction::Append
    )]
    pub ignore: Vec<String>,

    /// Print detailed information about every operation
    #[arg(long, global = true, conflicts_with = "quiet")]
    pub verbose: bool,

    /// Allow safe replacement of incompatible object types (still confirmed)
    #[arg(long, global = true)]
    pub force: bool,

    /// Emit structured JSON on stdout
    #[arg(long, global = true)]
    pub json: bool,

    /// Disable colored output
    #[arg(long, global = true)]
    pub no_color: bool,

    /// Minimal output (safety previews and prompts are still shown)
    #[arg(long, global = true)]
    pub quiet: bool,

    /// Automatically confirm permitted operations (never permits deletion)
    #[arg(long, global = true)]
    pub yes: bool,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Compare two files or directories without modifying anything
    Compare {
        /// Source file or directory
        source: PathBuf,

        /// Destination file or directory
        destination: PathBuf,
    },

    /// Show detailed content differences
    Diff {
        /// Old file or directory
        old: PathBuf,

        /// New file or directory
        new: PathBuf,
    },

    /// Import files or directories into a destination directory
    Import {
        /// Source file or directory
        source: PathBuf,

        /// Destination directory
        #[arg(long = "to", value_name = "DIR")]
        destination: PathBuf,

        /// Keep the source directory name inside the destination
        #[arg(long)]
        folder: bool,
    },

    /// Synchronize a directory into a destination without deleting anything
    Sync {
        /// Source directory
        source: PathBuf,

        /// Destination directory
        #[arg(long = "to", value_name = "DIR")]
        destination: PathBuf,
    },

    /// Show changes for a destination using saved state or an explicit source
    Status {
        /// Destination directory (or a directory containing saved state)
        path: PathBuf,

        /// Compare against this explicit source instead of saved state
        #[arg(long, alias = "from", value_name = "PATH")]
        source: Option<PathBuf>,
    },
}
