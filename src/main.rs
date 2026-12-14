mod backup;
mod cli;
mod commands;
mod comparator;
mod compare;
mod config;
mod diff;
mod executor;
mod hash;
mod importer;
mod pattern;
mod plan;
mod planner;
mod preview;
mod reporter;
mod safety;
mod scanner;
mod state;
mod status;
mod synchronizer;
mod transfer;

use clap::Parser;
use serde_json::json;
use std::process::ExitCode;

use crate::cli::Cli;
use crate::config::RuntimeOptions;
use crate::reporter::Reporter;

fn main() -> ExitCode {
    let cli = Cli::parse();
    let options = RuntimeOptions::from_global(&cli.options);
    config::configure_terminal(&options);

    match commands::run(&cli, &options) {
        Ok(code) => ExitCode::from(code as u8),
        Err(error) => {
            let reporter = Reporter::new(&options);
            reporter.error(&format!("{error:#}"));
            if reporter.json {
                let _ = reporter.print_json(&json!({
                    "command": commands::command_name(&cli),
                    "complete": false,
                    "error": format!("{error:#}"),
                }));
            }
            ExitCode::from(2)
        }
    }
}
