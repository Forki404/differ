use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde_json::json;

use crate::comparator::{ComparedEntry, Comparison, FileStatus, compare_direct, compare_scans};
use crate::config::RuntimeOptions;
use crate::pattern::IgnoreMatcher;
use crate::reporter::{Reporter, display_path};
use crate::scanner::{EntryKind, Scan, ScanOptions, scan_dir};
use crate::state;

pub fn run(path: &Path, explicit_source: Option<&Path>, options: &RuntimeOptions) -> Result<i32> {
    let reporter = Reporter::new(options);
    let project_root = match fs::metadata(path) {
        Ok(metadata) if metadata.is_dir() => {
            fs::canonicalize(path).with_context(|| format!("cannot resolve {}", path.display()))?
        }
        Ok(_) => bail!(
            "status expects a directory, but {} is not one",
            path.display()
        ),
        Err(error) => {
            return Err(error).with_context(|| format!("cannot read {}", path.display()));
        }
    };

    let saved_state = if explicit_source.is_some() {
        None
    } else {
        state::load(&project_root)?
    };

    let (source_path, destination_path, state_found, state_description) =
        match (explicit_source, &saved_state) {
            (Some(source), _) => (
                source.to_path_buf(),
                path.to_path_buf(),
                false,
                "none (using explicit --source)".to_string(),
            ),
            (None, Some(saved)) => (
                saved.compare_source.clone(),
                saved.compare_destination.clone(),
                true,
                format!(
                    "{}, saved {}",
                    saved.command,
                    format_unix(saved.saved_at_unix)
                ),
            ),
            (None, None) => {
                if reporter.json {
                    reporter.print_json(&json!({
                        "command": "status",
                        "state_found": false,
                        "path": display_path(path),
                        "message": "no saved state; run import/sync first or pass --source",
                    }))?;
                } else {
                    reporter.header("Status");
                    reporter.field("PROJECT", &display_path(path));
                    reporter.blank();
                    println!("No saved state was found for {}.", path.display());
                    println!();
                    println!(
                        "Run an import or sync into this directory first, or specify a source:"
                    );
                    println!("  differ status {} --source <PATH>", shell_quote(path));
                    println!();
                    println!("No files were modified.");
                }
                return Ok(1);
            }
        };

    let source_metadata = fs::metadata(&source_path)
        .with_context(|| format!("cannot read source {}", source_path.display()))?;
    let source_is_dir = source_metadata.is_dir();

    let (comparison, compared_source, compared_destination) = if source_is_dir {
        compare_directories(&source_path, &destination_path, options, &reporter)?
    } else {
        let destination_target = if explicit_source.is_some() {
            let name = source_path.file_name().with_context(|| {
                format!("cannot determine file name of {}", source_path.display())
            })?;
            path.join(name)
        } else {
            destination_path.clone()
        };
        (
            compare_file_paths(&source_path, &destination_target)?,
            source_path.clone(),
            destination_target,
        )
    };

    let counts = comparison.counts();
    let exit_code = if comparison.errors.is_empty() { 0 } else { 2 };

    if reporter.json {
        let entries = serde_json::to_value(&comparison.entries)?;
        let summary = serde_json::to_value(counts)?;
        let warnings = serde_json::to_value(&comparison.warnings)?;
        let errors = serde_json::to_value(&comparison.errors)?;
        reporter.print_json(&json!({
            "command": "status",
            "state_found": state_found,
            "state": saved_state.as_ref().map(|saved| json!({
                "command": saved.command,
                "source": display_path(&saved.source),
                "destination": display_path(&saved.destination),
                "compare_source": display_path(&saved.compare_source),
                "compare_destination": display_path(&saved.compare_destination),
                "folder": saved.folder,
                "saved_at_unix": saved.saved_at_unix,
            })),
            "project": display_path(path),
            "source": display_path(&compared_source),
            "destination": display_path(&compared_destination),
            "entries": entries,
            "summary": summary,
            "warnings": warnings,
            "errors": errors,
        }))?;
        return Ok(exit_code);
    }

    reporter.header("Status");
    reporter.field("PROJECT", &display_path(path));
    reporter.field("SOURCE", &display_path(&compared_source));
    reporter.field("DESTINATION", &display_path(&compared_destination));
    reporter.field("STATE", &state_description);
    reporter.blank();
    reporter.print_entries(&comparison.entries);
    if !reporter.quiet {
        reporter.blank();
        reporter.separator();
        reporter.blank();
    }
    reporter.print_counts(&counts);
    reporter.print_diagnostics(&comparison);
    if !reporter.quiet {
        reporter.blank();
        println!("No files were modified.");
    }
    Ok(exit_code)
}

fn compare_directories(
    source: &Path,
    destination: &Path,
    options: &RuntimeOptions,
    reporter: &Reporter,
) -> Result<(Comparison, PathBuf, PathBuf)> {
    let scan_options = ScanOptions::new(options.recursive, IgnoreMatcher::new(&options.ignore));
    let source_scan = scan_dir(source, &scan_options)?;

    let destination_metadata = match fs::metadata(destination) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot read destination {}", destination.display()));
        }
    };
    let destination_scan = match destination_metadata {
        Some(metadata) if metadata.is_dir() => scan_dir(destination, &scan_options)?,
        Some(_) => {
            bail!(
                "source is a directory but destination {} is not",
                destination.display()
            );
        }
        None => Scan {
            root: destination.to_path_buf(),
            entries: BTreeMap::new(),
            warnings: Vec::new(),
        },
    };

    let progress = reporter.progress_bar(
        (source_scan.entries.len() + destination_scan.entries.len()) as u64,
        "Comparing files",
    );
    let comparison = compare_scans(&source_scan, &destination_scan, progress.as_ref());
    if let Some(progress) = progress {
        progress.finish_and_clear();
    }
    Ok((comparison, source_scan.root, destination_scan.root))
}

fn compare_file_paths(source: &Path, destination: &Path) -> Result<Comparison> {
    let source_metadata = fs::symlink_metadata(source)
        .with_context(|| format!("cannot read source {}", source.display()))?;
    let source_kind = EntryKind::from_metadata(&source_metadata)
        .with_context(|| format!("unsupported source file type: {}", source.display()))?;
    let path = source
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("file"));

    let entry = match fs::symlink_metadata(destination) {
        Ok(_) => compare_direct(source, destination)?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => ComparedEntry {
            path: display_path(&path),
            status: FileStatus::New,
            source_kind: Some(source_kind),
            destination_kind: None,
            source_size: Some(source_metadata.len()),
            destination_size: None,
        },
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot read destination {}", destination.display()));
        }
    };

    Ok(Comparison {
        entries: vec![entry],
        warnings: Vec::new(),
        errors: Vec::new(),
    })
}

fn format_unix(seconds: u64) -> String {
    let days = (seconds / 86_400) as i64;
    let seconds_of_day = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02}:{:02} UTC",
        seconds_of_day / 3_600,
        (seconds_of_day % 3_600) / 60,
        seconds_of_day % 60
    )
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = month_prime + if month_prime < 10 { 3 } else { -9 };
    (year + i64::from(month <= 2), month as u32, day as u32)
}

fn shell_quote(path: &Path) -> String {
    let value = path.display().to_string();
    if value
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "-_./".contains(character))
    {
        value
    } else {
        format!("'{}'", value.replace('\'', "'\\''"))
    }
}
