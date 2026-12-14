use std::env;
use std::io::{self, IsTerminal};
use std::path::PathBuf;

use crate::cli::GlobalOptions;

/// Resolved runtime options shared by every command.
#[derive(Debug, Clone)]
pub struct RuntimeOptions {
    pub dry_run: bool,
    pub backup: bool,
    pub backup_dir: Option<PathBuf>,
    pub recursive: bool,
    pub ignore: Vec<String>,
    pub verbose: bool,
    pub force: bool,
    pub json: bool,
    pub no_color: bool,
    pub quiet: bool,
    pub yes: bool,
}

impl RuntimeOptions {
    pub fn from_global(options: &GlobalOptions) -> Self {
        Self {
            dry_run: options.dry_run,
            backup: options.backup,
            backup_dir: options.backup_dir.clone(),
            recursive: !options.no_recursive,
            ignore: options.ignore.clone(),
            verbose: options.verbose,
            force: options.force,
            json: options.json,
            no_color: options.no_color,
            quiet: options.quiet,
            yes: options.yes,
        }
    }

    /// Whether replaced objects should be backed up.
    ///
    /// `--force` implicitly enables backups: forced type replacements must
    /// never destroy the previous object without a copy.
    pub fn backup_enabled(&self) -> bool {
        self.backup || self.backup_dir.is_some() || self.force
    }
}

/// Configure global console colors. Colors are disabled automatically when
/// stdout/stderr is redirected, `NO_COLOR` is set, `CLICOLOR=0` is set, or the
/// terminal is dumb.
pub fn configure_terminal(options: &RuntimeOptions) {
    let env_disables = options.no_color
        || env::var_os("NO_COLOR").is_some()
        || env::var("CLICOLOR").map(|v| v == "0").unwrap_or(false)
        || env::var("TERM").map(|v| v == "dumb").unwrap_or(false);

    console::set_colors_enabled(!env_disables && io::stdout().is_terminal());
    console::set_colors_enabled_stderr(!env_disables && io::stderr().is_terminal());
}

/// Interactive confirmations require both stdin and stderr to be terminals.
/// Without a TTY differ refuses to wait forever and treats the operation as
/// cancelled unless `--yes` was supplied.
pub fn interactive_terminal() -> bool {
    io::stdin().is_terminal() && io::stderr().is_terminal()
}
