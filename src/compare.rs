use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::json;

use crate::comparator::{Comparison, compare_direct, compare_scans};
use crate::config::RuntimeOptions;
use crate::pattern::IgnoreMatcher;
use crate::reporter::{Reporter, display_path};
use crate::scanner::{ScanOptions, scan_dir};

pub fn run(source: &Path, destination: &Path, options: &RuntimeOptions) -> Result<i32> {
    let reporter = Reporter::new(options);
    let source_metadata =
        fs::metadata(source).with_context(|| format!("cannot read source {}", source.display()))?;
    let destination_metadata = fs::metadata(destination)
        .with_context(|| format!("cannot read destination {}", destination.display()))?;
    let source_is_dir = source_metadata.is_dir();
    let destination_is_dir = destination_metadata.is_dir();

    if source_is_dir != destination_is_dir {
        bail!(
            "cannot compare a directory with a file: {} vs {}",
            source.display(),
            destination.display()
        );
    }

    let (comparison, mode, title) = if source_is_dir {
        let scan_options = ScanOptions::new(options.recursive, IgnoreMatcher::new(&options.ignore));
        let source_scan = scan_dir(source, &scan_options)?;
        let destination_scan = scan_dir(destination, &scan_options)?;
        let progress = reporter.progress_bar(
            (source_scan.entries.len() + destination_scan.entries.len()) as u64,
            "Comparing files",
        );
        let comparison = compare_scans(&source_scan, &destination_scan, progress.as_ref());
        if let Some(progress) = progress {
            progress.finish_and_clear();
        }
        (comparison, "directories", "Directory Comparison")
    } else {
        let entry = compare_direct(source, destination)?;
        (
            Comparison {
                entries: vec![entry],
                warnings: Vec::new(),
                errors: Vec::new(),
            },
            "files",
            "File Comparison",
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
            "command": "compare",
            "mode": mode,
            "source": display_path(source),
            "destination": display_path(destination),
            "recursive": options.recursive,
            "entries": entries,
            "summary": summary,
            "warnings": warnings,
            "errors": errors,
            "has_differences": comparison.has_differences(),
        }))?;
        return Ok(exit_code);
    }

    reporter.print_comparison(
        &comparison,
        &display_path(source),
        &display_path(destination),
        title,
    );
    Ok(exit_code)
}
