use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result, bail};
use serde_json::json;
use similar::{ChangeTag, TextDiff};

use crate::comparator::{FileStatus, compare_scans};
use crate::config::RuntimeOptions;
use crate::pattern::IgnoreMatcher;
use crate::reporter::Reporter;
use crate::scanner::{Entry, EntryKind, ScanOptions, display_path, scan_dir};

const BINARY_PROBE_SIZE: usize = 8192;

#[derive(Debug, Clone)]
struct ContentDiff {
    binary: bool,
    identical: bool,
    added: usize,
    removed: usize,
    unified: Option<String>,
}

#[derive(Debug, Clone)]
struct DiffFile {
    path: String,
    status: &'static str,
    binary: bool,
    added: usize,
    removed: usize,
    unified: Option<String>,
    note: Option<String>,
}

#[derive(Debug, Clone)]
struct DiffError {
    path: String,
    message: String,
}

pub fn run(old: &Path, new: &Path, options: &RuntimeOptions) -> Result<i32> {
    let old_metadata =
        fs::metadata(old).with_context(|| format!("cannot read metadata for {}", old.display()))?;
    let new_metadata =
        fs::metadata(new).with_context(|| format!("cannot read metadata for {}", new.display()))?;
    let old_is_dir = old_metadata.is_dir();
    let new_is_dir = new_metadata.is_dir();
    match (old_is_dir, new_is_dir) {
        (true, true) => run_directories(old, new, options),
        (false, false) => run_single(old, new, options),
        _ => bail!(
            "cannot diff a file against a directory: {} vs {}",
            old.display(),
            new.display()
        ),
    }
}

fn run_single(old: &Path, new: &Path, options: &RuntimeOptions) -> Result<i32> {
    let reporter = Reporter::new(options);
    let old_bytes = fs::read(old).with_context(|| format!("cannot read {}", old.display()))?;
    let new_bytes = fs::read(new).with_context(|| format!("cannot read {}", new.display()))?;
    let old_label = display_path(old);
    let new_label = display_path(new);
    let content = diff_bytes(&old_bytes, &new_bytes, &old_label, &new_label);

    if reporter.json {
        let status = if content.identical {
            "identical"
        } else {
            "modified"
        };
        let report = json!({
            "command": "diff",
            "mode": "files",
            "source": old_label,
            "destination": new_label,
            "files": [{
                "path": format!("{} -> {}", old_label, new_label),
                "status": status,
                "binary": content.binary,
                "added": content.added,
                "removed": content.removed,
                "unified": content.unified,
            }],
            "summary": {
                "files_changed": if content.identical { 0 } else { 1 },
                "added_lines": content.added,
                "removed_lines": content.removed,
                "binary_files": usize::from(content.binary),
                "identical_files": usize::from(content.identical),
                "errors": 0,
            },
            "errors": [],
        });
        reporter.print_json(&report)?;
        return Ok(0);
    }

    reporter.header("File Diff");
    reporter.field("SOURCE", &old_label);
    reporter.field("DESTINATION", &new_label);
    reporter.blank();

    if content.identical {
        println!("Files are identical.");
    } else if content.binary {
        println!("Binary files {} and {} differ.", old_label, new_label);
    } else if let Some(unified) = &content.unified {
        reporter.print_unified_diff(unified);
    }
    if !reporter.quiet {
        reporter.blank();
        println!(
            "Added lines:   {}\nRemoved lines: {}",
            content.added, content.removed
        );
        reporter.blank();
        println!("No files were modified.");
    }
    Ok(0)
}

fn run_directories(old: &Path, new: &Path, options: &RuntimeOptions) -> Result<i32> {
    let reporter = Reporter::new(options);
    let ignore = IgnoreMatcher::new(&options.ignore);
    let scan_options = ScanOptions::new(options.recursive, ignore);
    let old_scan = scan_dir(old, &scan_options)?;
    let new_scan = scan_dir(new, &scan_options)?;
    let progress = reporter.progress_bar(
        (old_scan.entries.len() + new_scan.entries.len()) as u64,
        "Comparing files",
    );
    let comparison = compare_scans(&old_scan, &new_scan, progress.as_ref());
    if let Some(progress) = progress {
        progress.finish_and_clear();
    }

    let mut source_by_path: BTreeMap<String, &Entry> = BTreeMap::new();
    let mut destination_by_path: BTreeMap<String, &Entry> = BTreeMap::new();
    for entry in old_scan.entries.values() {
        source_by_path.insert(display_path(&entry.rel), entry);
    }
    for entry in new_scan.entries.values() {
        destination_by_path.insert(display_path(&entry.rel), entry);
    }

    let mut files = Vec::new();
    let mut errors: Vec<DiffError> = Vec::new();
    let mut added_lines = 0;
    let mut removed_lines = 0;
    let mut binary_files = 0;
    let mut identical_files = 0;

    for entry in &comparison.entries {
        match entry.status {
            FileStatus::Identical => {
                identical_files += 1;
            }
            FileStatus::TypeChanged => {
                files.push(DiffFile {
                    path: entry.path.clone(),
                    status: "type_changed",
                    binary: false,
                    added: 0,
                    removed: 0,
                    unified: None,
                    note: Some(entry.status_label()),
                });
            }
            FileStatus::New => {
                let Some(source_entry) = source_by_path.get(&entry.path) else {
                    continue;
                };
                match source_entry.kind {
                    EntryKind::File => {
                        let bytes = match fs::read(&source_entry.abs) {
                            Ok(bytes) => bytes,
                            Err(error) => {
                                errors.push(DiffError {
                                    path: entry.path.clone(),
                                    message: format!(
                                        "cannot read {}: {error}",
                                        source_entry.abs.display()
                                    ),
                                });
                                continue;
                            }
                        };
                        let content =
                            diff_bytes(&[], &bytes, "/dev/null", &format!("b/{}", entry.path));
                        added_lines += content.added;
                        if content.binary {
                            binary_files += 1;
                        }
                        files.push(DiffFile {
                            path: entry.path.clone(),
                            status: "new",
                            binary: content.binary,
                            added: content.added,
                            removed: content.removed,
                            unified: content.unified,
                            note: None,
                        });
                    }
                    EntryKind::Symlink => {
                        let note = match fs::read_link(&source_entry.abs) {
                            Ok(target) => format!("new symlink -> {}", target.display()),
                            Err(error) => {
                                errors.push(DiffError {
                                    path: entry.path.clone(),
                                    message: format!(
                                        "cannot read symlink {}: {error}",
                                        source_entry.abs.display()
                                    ),
                                });
                                continue;
                            }
                        };
                        files.push(DiffFile {
                            path: entry.path.clone(),
                            status: "new",
                            binary: false,
                            added: 0,
                            removed: 0,
                            unified: None,
                            note: Some(note),
                        });
                    }
                    EntryKind::Dir => {}
                }
            }
            FileStatus::OnlyInDestination => {
                let Some(destination_entry) = destination_by_path.get(&entry.path) else {
                    continue;
                };
                match destination_entry.kind {
                    EntryKind::File => {
                        let bytes = match fs::read(&destination_entry.abs) {
                            Ok(bytes) => bytes,
                            Err(error) => {
                                errors.push(DiffError {
                                    path: entry.path.clone(),
                                    message: format!(
                                        "cannot read {}: {error}",
                                        destination_entry.abs.display()
                                    ),
                                });
                                continue;
                            }
                        };
                        let content =
                            diff_bytes(&bytes, &[], &format!("a/{}", entry.path), "/dev/null");
                        removed_lines += content.removed;
                        if content.binary {
                            binary_files += 1;
                        }
                        files.push(DiffFile {
                            path: entry.path.clone(),
                            status: "only_in_destination",
                            binary: content.binary,
                            added: content.added,
                            removed: content.removed,
                            unified: content.unified,
                            note: None,
                        });
                    }
                    EntryKind::Symlink => {
                        let note = match fs::read_link(&destination_entry.abs) {
                            Ok(target) => {
                                format!("symlink only in destination -> {}", target.display())
                            }
                            Err(error) => {
                                errors.push(DiffError {
                                    path: entry.path.clone(),
                                    message: format!(
                                        "cannot read symlink {}: {error}",
                                        destination_entry.abs.display()
                                    ),
                                });
                                continue;
                            }
                        };
                        files.push(DiffFile {
                            path: entry.path.clone(),
                            status: "only_in_destination",
                            binary: false,
                            added: 0,
                            removed: 0,
                            unified: None,
                            note: Some(note),
                        });
                    }
                    EntryKind::Dir => {}
                }
            }
            FileStatus::Modified => {
                let source_entry = source_by_path.get(&entry.path);
                let destination_entry = destination_by_path.get(&entry.path);
                let (Some(source_entry), Some(destination_entry)) =
                    (source_entry, destination_entry)
                else {
                    continue;
                };
                if source_entry.kind == EntryKind::Symlink
                    && destination_entry.kind == EntryKind::Symlink
                {
                    let source_target = match fs::read_link(&source_entry.abs) {
                        Ok(target) => target,
                        Err(error) => {
                            errors.push(DiffError {
                                path: entry.path.clone(),
                                message: format!(
                                    "cannot read symlink {}: {error}",
                                    source_entry.abs.display()
                                ),
                            });
                            continue;
                        }
                    };
                    let destination_target = match fs::read_link(&destination_entry.abs) {
                        Ok(target) => target,
                        Err(error) => {
                            errors.push(DiffError {
                                path: entry.path.clone(),
                                message: format!(
                                    "cannot read symlink {}: {error}",
                                    destination_entry.abs.display()
                                ),
                            });
                            continue;
                        }
                    };
                    files.push(DiffFile {
                        path: entry.path.clone(),
                        status: "modified",
                        binary: false,
                        added: 0,
                        removed: 0,
                        unified: None,
                        note: Some(format!(
                            "symlink target changed: {} -> {}",
                            source_target.display(),
                            destination_target.display()
                        )),
                    });
                    continue;
                }
                if source_entry.kind != EntryKind::File || destination_entry.kind != EntryKind::File
                {
                    continue;
                }
                let old_bytes = match fs::read(&source_entry.abs) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        errors.push(DiffError {
                            path: entry.path.clone(),
                            message: format!("cannot read {}: {error}", source_entry.abs.display()),
                        });
                        continue;
                    }
                };
                let new_bytes = match fs::read(&destination_entry.abs) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        errors.push(DiffError {
                            path: entry.path.clone(),
                            message: format!(
                                "cannot read {}: {error}",
                                destination_entry.abs.display()
                            ),
                        });
                        continue;
                    }
                };
                let content = diff_bytes(
                    &old_bytes,
                    &new_bytes,
                    &format!("a/{}", entry.path),
                    &format!("b/{}", entry.path),
                );
                added_lines += content.added;
                removed_lines += content.removed;
                if content.binary {
                    binary_files += 1;
                }
                files.push(DiffFile {
                    path: entry.path.clone(),
                    status: "modified",
                    binary: content.binary,
                    added: content.added,
                    removed: content.removed,
                    unified: content.unified,
                    note: None,
                });
            }
        }
    }

    for error in &comparison.errors {
        errors.push(DiffError {
            path: error.path.clone(),
            message: error.message.clone(),
        });
    }

    let exit_code = if errors.is_empty() { 0 } else { 2 };

    if reporter.json {
        let files_json: Vec<_> = files
            .iter()
            .map(|file| {
                json!({
                    "path": file.path,
                    "status": file.status,
                    "binary": file.binary,
                    "added": file.added,
                    "removed": file.removed,
                    "unified": file.unified,
                    "note": file.note,
                })
            })
            .collect();
        let errors_json: Vec<_> = errors
            .iter()
            .map(|error| json!({"path": error.path, "message": error.message}))
            .collect();
        let warnings_json: Vec<_> = comparison
            .warnings
            .iter()
            .map(|warning| json!({"path": warning.path, "message": warning.message}))
            .collect();
        let report = json!({
            "command": "diff",
            "mode": "directories",
            "source": display_path(old),
            "destination": display_path(new),
            "files": files_json,
            "summary": {
                "files_changed": files.len(),
                "added_lines": added_lines,
                "removed_lines": removed_lines,
                "binary_files": binary_files,
                "identical_files": identical_files,
                "errors": errors.len(),
            },
            "warnings": warnings_json,
            "errors": errors_json,
        });
        reporter.print_json(&report)?;
        return Ok(exit_code);
    }

    reporter.header("Directory Diff");
    reporter.field("SOURCE", &display_path(old));
    reporter.field("DESTINATION", &display_path(new));
    reporter.blank();

    for file in &files {
        if file.status == "type_changed" {
            if let Some(note) = &file.note {
                println!("{} {}", file.path, note);
            }
            continue;
        }
        reporter.print_diff_header(&file.path);
        if file.binary {
            if file.status == "new" {
                println!("Binary file b/{} added.", file.path);
            } else if file.status == "only_in_destination" {
                println!("Binary file a/{} removed.", file.path);
            } else {
                println!("Binary files a/{} and b/{} differ.", file.path, file.path);
            }
        } else if let Some(unified) = &file.unified {
            reporter.print_unified_diff(unified);
        }
        if let Some(note) = &file.note {
            println!("{note}");
        }
        if !reporter.quiet {
            println!();
        }
    }

    if files.is_empty() && !reporter.quiet {
        println!("No differences found.");
    }

    reporter.print_diagnostics(&comparison);
    for error in &errors {
        if comparison
            .errors
            .iter()
            .any(|existing| existing.path == error.path && existing.message == error.message)
        {
            continue;
        }
        reporter.error(&format!("{}: {}", error.path, error.message));
    }

    if !reporter.quiet {
        reporter.blank();
        reporter.separator();
        reporter.blank();
        println!("{:<20} {}", "Files changed:", files.len());
        println!("{:<20} {}", "Added lines:", added_lines);
        println!("{:<20} {}", "Removed lines:", removed_lines);
        println!("{:<20} {}", "Binary files:", binary_files);
        println!("{:<20} {}", "Identical files:", identical_files);
        reporter.blank();
        println!("No files were modified.");
    }
    Ok(exit_code)
}

fn diff_bytes(old: &[u8], new: &[u8], old_label: &str, new_label: &str) -> ContentDiff {
    let binary = is_binary(old) || is_binary(new);
    if old == new {
        return ContentDiff {
            binary,
            identical: true,
            added: 0,
            removed: 0,
            unified: None,
        };
    }
    if binary {
        return ContentDiff {
            binary: true,
            identical: false,
            added: 0,
            removed: 0,
            unified: None,
        };
    }

    let old_text = std::str::from_utf8(old).unwrap_or("");
    let new_text = std::str::from_utf8(new).unwrap_or("");
    let diff = TextDiff::from_lines(old_text, new_text);
    let mut added = 0;
    let mut removed = 0;
    for change in diff.iter_all_changes() {
        match change.tag() {
            ChangeTag::Insert => added += 1,
            ChangeTag::Delete => removed += 1,
            ChangeTag::Equal => {}
        }
    }
    let mut unified_diff = diff.unified_diff();
    unified_diff.context_radius(3).header(old_label, new_label);
    let unified = unified_diff.to_string();

    ContentDiff {
        binary: false,
        identical: false,
        added,
        removed,
        unified: Some(unified),
    }
}

pub fn is_binary(bytes: &[u8]) -> bool {
    if bytes.iter().take(BINARY_PROBE_SIZE).any(|byte| *byte == 0) {
        return true;
    }
    std::str::from_utf8(bytes).is_err()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_content_is_identical() {
        let diff = diff_bytes(b"hello\n", b"hello\n", "old", "new");
        assert!(diff.identical);
        assert!(!diff.binary);
        assert_eq!(diff.added, 0);
        assert_eq!(diff.removed, 0);
    }

    #[test]
    fn text_diff_counts_lines() {
        let diff = diff_bytes(b"a\nb\nc\n", b"a\nx\nc\nd\n", "old", "new");
        assert!(!diff.identical);
        assert!(!diff.binary);
        assert_eq!(diff.added, 2);
        assert_eq!(diff.removed, 1);
        let unified = diff.unified.unwrap();
        assert!(unified.contains("-b"));
        assert!(unified.contains("+x"));
        assert!(unified.contains("+d"));
    }

    #[test]
    fn detects_binary_content() {
        assert!(is_binary(b"abc\0def"));
        assert!(is_binary(&[0xff, 0xfe, 0xfd]));
        assert!(!is_binary("текст\n".as_bytes()));
        assert!(!is_binary(b""));
    }

    #[test]
    fn binary_diff_is_not_rendered_as_text() {
        let diff = diff_bytes(&[0, 1, 2], &[0, 3, 2], "a", "b");
        assert!(diff.binary);
        assert!(!diff.identical);
        assert!(diff.unified.is_none());
    }
}
