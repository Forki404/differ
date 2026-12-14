use anyhow::Result;

use crate::cli::{Cli, Command};
use crate::compare;
use crate::config::RuntimeOptions;
use crate::diff;
use crate::importer;
use crate::status;
use crate::synchronizer;

pub fn run(cli: &Cli, options: &RuntimeOptions) -> Result<i32> {
    match &cli.command {
        Command::Compare {
            source,
            destination,
        } => compare::run(source, destination, options),
        Command::Diff { old, new } => diff::run(old, new, options),
        Command::Import {
            source,
            destination,
            folder,
        } => importer::run(source, destination, *folder, options),
        Command::Sync {
            source,
            destination,
        } => synchronizer::run(source, destination, options),
        Command::Status { path, source } => status::run(path, source.as_deref(), options),
    }
}

pub fn command_name(cli: &Cli) -> &'static str {
    match cli.command {
        Command::Compare { .. } => "compare",
        Command::Diff { .. } => "diff",
        Command::Import { .. } => "import",
        Command::Sync { .. } => "sync",
        Command::Status { .. } => "status",
    }
}
