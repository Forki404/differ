use std::io::{self, IsTerminal, Write};
use std::path::Path;

use anyhow::{Context, Result};
use console::style;
use indicatif::{ProgressBar, ProgressStyle};
use serde::Serialize;

use crate::comparator::{ComparedEntry, Comparison, Counts, FileStatus};
use crate::config::{self, RuntimeOptions};

#[derive(Debug, Clone, Copy)]
pub struct Reporter {
    pub quiet: bool,
    pub verbose: bool,
    pub json: bool,
}

impl Reporter {
    pub fn new(options: &RuntimeOptions) -> Self {
        Self {
            quiet: options.quiet,
            verbose: options.verbose,
            json: options.json,
        }
    }

    pub fn header(&self, title: &str) {
        if self.quiet || self.json {
            return;
        }
        println!("{}", style(format!("differ — {title}")).bold());
        println!();
    }

    pub fn field(&self, label: &str, value: &str) {
        if self.quiet || self.json {
            return;
        }
        println!("{:<12} {}", label, value);
    }

    pub fn section(&self, title: &str) {
        if self.quiet || self.json {
            return;
        }
        println!("{}", style(title).bold());
    }

    pub fn blank(&self) {
        if self.quiet || self.json {
            return;
        }
        println!();
    }

    pub fn separator(&self) {
        if self.quiet || self.json {
            return;
        }
        println!("----------------------------------");
    }

    pub fn verbose(&self, message: &str) {
        if !self.verbose || self.json {
            return;
        }
        println!("{message}");
    }

    pub fn warning(&self, message: &str) {
        eprintln!("{} {message}", style("warning:").yellow().bold());
    }

    pub fn error(&self, message: &str) {
        eprintln!("{} {message}", style("error:").red().bold());
    }

    pub fn print_json<T: Serialize>(&self, value: &T) -> Result<()> {
        let stdout = io::stdout();
        let mut lock = stdout.lock();
        serde_json::to_writer_pretty(&mut lock, value).context("cannot serialize JSON output")?;
        writeln!(lock).context("cannot write JSON output")?;
        Ok(())
    }

    pub fn print_comparison(
        &self,
        comparison: &Comparison,
        source: &str,
        destination: &str,
        title: &str,
    ) {
        self.header(title);
        self.field("SOURCE", source);
        self.field("DESTINATION", destination);
        self.blank();
        self.print_entries(&comparison.entries);
        if !self.quiet {
            self.blank();
            self.separator();
            self.blank();
        }
        self.print_counts(&comparison.counts());
        self.print_diagnostics(comparison);
        if !self.quiet {
            self.blank();
            println!("No files were modified.");
        }
    }

    pub fn print_entries(&self, entries: &[ComparedEntry]) {
        if self.quiet {
            return;
        }
        let width = entries
            .iter()
            .map(|entry| entry.path.chars().count())
            .max()
            .unwrap_or(0);
        for entry in entries {
            println!(
                "  {} {:<width$}  {}",
                status_marker(entry.status),
                entry.path,
                status_text(entry),
                width = width
            );
        }
    }

    pub fn print_counts(&self, counts: &Counts) {
        let rows = [
            ("New", counts.new),
            ("Modified", counts.modified),
            ("Identical", counts.identical),
            ("Only in destination", counts.only_in_destination),
            ("Type changed", counts.type_changed),
        ];
        for (label, count) in rows {
            println!("{:<20} {}", format!("{label}:"), count);
        }
    }

    pub fn print_diagnostics(&self, comparison: &Comparison) {
        for warning in &comparison.warnings {
            self.warning(&format!("{}: {}", warning.path, warning.message));
        }
        for error in &comparison.errors {
            self.error(&format!("{}: {}", error.path, error.message));
        }
    }

    pub fn print_unified_diff(&self, unified: &str) {
        print!("{}", colorize_unified(unified));
    }

    pub fn print_diff_header(&self, path: &str) {
        if !self.quiet {
            println!("{}", style(format!("diff --git a/{path} b/{path}")).bold());
        }
    }

    pub fn progress_bar(&self, length: u64, message: &str) -> Option<ProgressBar> {
        if self.quiet || self.json || !io::stderr().is_terminal() {
            return None;
        }
        let style =
            ProgressStyle::with_template("{spinner:.green} {msg} [{bar:40.cyan/blue}] {pos}/{len}")
                .ok()?
                .progress_chars("=>-");
        let progress = ProgressBar::new(length);
        progress.set_style(style);
        progress.set_message(message.to_string());
        Some(progress)
    }
}

/// Ask for confirmation. Returns `None` when no interactive terminal is
/// available, `Some(false)` when the user declined.
pub fn ask_confirmation(
    reporter: &Reporter,
    options: &RuntimeOptions,
    prompt: &str,
) -> Result<Option<bool>> {
    if options.yes {
        reporter.verbose("Confirmed automatically by --yes.");
        return Ok(Some(true));
    }
    if !config::interactive_terminal() {
        return Ok(None);
    }
    match dialoguer::Confirm::new()
        .with_prompt(prompt)
        .default(false)
        .interact()
    {
        Ok(answer) => Ok(Some(answer)),
        Err(error) => {
            reporter.warning(&format!("confirmation failed: {error}"));
            Ok(Some(false))
        }
    }
}

pub fn status_marker(status: FileStatus) -> String {
    match status {
        FileStatus::New => style("+").green().bold().to_string(),
        FileStatus::Modified => style("~").yellow().bold().to_string(),
        FileStatus::Identical => style("=").dim().to_string(),
        FileStatus::OnlyInDestination => style("!").red().bold().to_string(),
        FileStatus::TypeChanged => style("T").magenta().bold().to_string(),
    }
}

pub fn status_text(entry: &ComparedEntry) -> String {
    let text = entry.status_label();
    match entry.status {
        FileStatus::New => style(text).green().to_string(),
        FileStatus::Modified => style(text).yellow().to_string(),
        FileStatus::Identical => style(text).dim().to_string(),
        FileStatus::OnlyInDestination => style(text).red().to_string(),
        FileStatus::TypeChanged => style(text).magenta().to_string(),
    }
}

pub fn colorize_unified(unified: &str) -> String {
    let mut output = String::new();
    for line in unified.split_inclusive('\n') {
        let (content, has_newline) = match line.strip_suffix('\n') {
            Some(content) => (content, true),
            None => (line, false),
        };
        let styled = if content.starts_with("+++") || content.starts_with("---") {
            style(content).bold().to_string()
        } else if content.starts_with("@@") {
            style(content).cyan().to_string()
        } else if content.starts_with('+') {
            style(content).green().to_string()
        } else if content.starts_with('-') {
            style(content).red().to_string()
        } else {
            content.to_string()
        };
        output.push_str(&styled);
        if has_newline {
            output.push('\n');
        }
    }
    output
}

pub fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_sizes() {
        assert_eq!(format_size(0), "0 B");
        assert_eq!(format_size(1024), "1.0 KiB");
        assert_eq!(format_size(1536), "1.5 KiB");
    }
}
