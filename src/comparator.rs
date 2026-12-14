use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use indicatif::ProgressBar;
use serde::Serialize;

use crate::hash::HashCache;
use crate::scanner::{Entry, EntryKind, Scan, ScanWarning, display_path};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    New,
    Modified,
    Identical,
    OnlyInDestination,
    TypeChanged,
}

impl FileStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::New => "NEW",
            Self::Modified => "MODIFIED",
            Self::Identical => "IDENTICAL",
            Self::OnlyInDestination => "ONLY IN DESTINATION",
            Self::TypeChanged => "TYPE CHANGED",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ComparedEntry {
    pub path: String,
    pub status: FileStatus,
    pub source_kind: Option<EntryKind>,
    pub destination_kind: Option<EntryKind>,
    pub source_size: Option<u64>,
    pub destination_size: Option<u64>,
}

impl ComparedEntry {
    pub fn status_label(&self) -> String {
        match self.status {
            FileStatus::TypeChanged => match (self.source_kind, self.destination_kind) {
                (Some(source), Some(destination)) => format!(
                    "{} ({} -> {})",
                    self.status.label(),
                    source.as_str(),
                    destination.as_str()
                ),
                _ => self.status.label().to_string(),
            },
            _ => self.status.label().to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CompareError {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct Counts {
    pub new: usize,
    pub modified: usize,
    pub identical: usize,
    pub only_in_destination: usize,
    pub type_changed: usize,
}

#[derive(Debug)]
pub struct Comparison {
    pub entries: Vec<ComparedEntry>,
    pub warnings: Vec<ScanWarning>,
    pub errors: Vec<CompareError>,
}

impl Comparison {
    pub fn counts(&self) -> Counts {
        let mut counts = Counts::default();
        for entry in &self.entries {
            match entry.status {
                FileStatus::New => counts.new += 1,
                FileStatus::Modified => counts.modified += 1,
                FileStatus::Identical => counts.identical += 1,
                FileStatus::OnlyInDestination => counts.only_in_destination += 1,
                FileStatus::TypeChanged => counts.type_changed += 1,
            }
        }
        counts
    }

    pub fn has_differences(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| !matches!(entry.status, FileStatus::Identical))
    }
}

/// Compare two scanned directory trees.
pub fn compare_scans(
    source: &Scan,
    destination: &Scan,
    progress: Option<&ProgressBar>,
) -> Comparison {
    let mut hash_cache = HashCache::new();
    let mut entries = Vec::new();
    let mut errors = Vec::new();
    let mut blocked_prefixes: Vec<PathBuf> = Vec::new();

    let mut relationships: BTreeSet<&PathBuf> = BTreeSet::new();
    relationships.extend(source.entries.keys());
    relationships.extend(destination.entries.keys());

    if let Some(progress) = progress {
        progress.set_length(relationships.len() as u64);
    }

    for rel in relationships {
        if let Some(progress) = progress {
            progress.inc(1);
        }
        if blocked_prefixes
            .iter()
            .any(|prefix| rel != prefix && rel.starts_with(prefix))
        {
            continue;
        }

        let source_entry = source.entries.get(rel);
        let destination_entry = destination.entries.get(rel);

        match (source_entry, destination_entry) {
            (Some(source_entry), Some(destination_entry)) => {
                if source_entry.kind == EntryKind::Dir && destination_entry.kind == EntryKind::Dir {
                    continue;
                }
                if source_entry.kind == EntryKind::Dir || destination_entry.kind == EntryKind::Dir {
                    entries.push(ComparedEntry {
                        path: display_path(rel),
                        status: FileStatus::TypeChanged,
                        source_kind: Some(source_entry.kind),
                        destination_kind: Some(destination_entry.kind),
                        source_size: Some(source_entry.size),
                        destination_size: Some(destination_entry.size),
                    });
                    blocked_prefixes.push(rel.clone());
                    continue;
                }
                if source_entry.kind != destination_entry.kind {
                    entries.push(ComparedEntry {
                        path: display_path(rel),
                        status: FileStatus::TypeChanged,
                        source_kind: Some(source_entry.kind),
                        destination_kind: Some(destination_entry.kind),
                        source_size: Some(source_entry.size),
                        destination_size: Some(destination_entry.size),
                    });
                    continue;
                }

                let equal = match source_entry.kind {
                    EntryKind::Symlink => match (
                        fs::read_link(&source_entry.abs),
                        fs::read_link(&destination_entry.abs),
                    ) {
                        (Ok(left), Ok(right)) => left == right,
                        (Err(error), _) => {
                            errors.push(CompareError {
                                path: display_path(rel),
                                message: format!(
                                    "cannot read symlink {}: {error}",
                                    source_entry.abs.display()
                                ),
                            });
                            continue;
                        }
                        (_, Err(error)) => {
                            errors.push(CompareError {
                                path: display_path(rel),
                                message: format!(
                                    "cannot read symlink {}: {error}",
                                    destination_entry.abs.display()
                                ),
                            });
                            continue;
                        }
                    },
                    EntryKind::File => {
                        if source_entry.size != destination_entry.size {
                            false
                        } else {
                            match content_equal(&mut hash_cache, source_entry, destination_entry) {
                                Ok(equal) => equal,
                                Err(error) => {
                                    errors.push(CompareError {
                                        path: display_path(rel),
                                        message: format!("{error:#}"),
                                    });
                                    continue;
                                }
                            }
                        }
                    }
                    EntryKind::Dir => true,
                };

                entries.push(ComparedEntry {
                    path: display_path(rel),
                    status: if equal {
                        FileStatus::Identical
                    } else {
                        FileStatus::Modified
                    },
                    source_kind: Some(source_entry.kind),
                    destination_kind: Some(destination_entry.kind),
                    source_size: Some(source_entry.size),
                    destination_size: Some(destination_entry.size),
                });
            }
            (Some(source_entry), None) => {
                // Directories are represented implicitly by their children,
                // except that new directories can carry new files.
                if source_entry.kind == EntryKind::Dir {
                    continue;
                }
                entries.push(ComparedEntry {
                    path: display_path(rel),
                    status: FileStatus::New,
                    source_kind: Some(source_entry.kind),
                    destination_kind: None,
                    source_size: Some(source_entry.size),
                    destination_size: None,
                });
            }
            (None, Some(destination_entry)) => {
                if destination_entry.kind == EntryKind::Dir {
                    continue;
                }
                entries.push(ComparedEntry {
                    path: display_path(rel),
                    status: FileStatus::OnlyInDestination,
                    source_kind: None,
                    destination_kind: Some(destination_entry.kind),
                    source_size: None,
                    destination_size: Some(destination_entry.size),
                });
            }
            (None, None) => {}
        }
    }

    Comparison {
        entries,
        warnings: source
            .warnings
            .iter()
            .chain(destination.warnings.iter())
            .cloned()
            .collect(),
        errors,
    }
}

fn content_equal(cache: &mut HashCache, source: &Entry, destination: &Entry) -> Result<bool> {
    cache.content_equal(&source.abs, &destination.abs)
}

/// Compare two individual paths (files, symlinks, or one directory).
pub fn compare_direct(source: &Path, destination: &Path) -> Result<ComparedEntry> {
    let source_metadata = fs::symlink_metadata(source)
        .with_context(|| format!("cannot read metadata for {}", source.display()))?;
    let destination_metadata = fs::symlink_metadata(destination)
        .with_context(|| format!("cannot read metadata for {}", destination.display()))?;
    let source_kind = EntryKind::from_metadata(&source_metadata)
        .with_context(|| format!("unsupported file type: {}", source.display()))?;
    let destination_kind = EntryKind::from_metadata(&destination_metadata)
        .with_context(|| format!("unsupported file type: {}", destination.display()))?;
    let rel = source
        .file_name()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));

    let base = ComparedEntry {
        path: display_path(&rel),
        status: FileStatus::TypeChanged,
        source_kind: Some(source_kind),
        destination_kind: Some(destination_kind),
        source_size: Some(source_metadata.len()),
        destination_size: Some(destination_metadata.len()),
    };

    if source_kind == EntryKind::Dir || destination_kind == EntryKind::Dir {
        return Ok(base);
    }
    if source_kind != destination_kind {
        return Ok(base);
    }
    let equal = match source_kind {
        EntryKind::Symlink => {
            let left = fs::read_link(source)
                .with_context(|| format!("cannot read symlink {}", source.display()))?;
            let right = fs::read_link(destination)
                .with_context(|| format!("cannot read symlink {}", destination.display()))?;
            left == right
        }
        EntryKind::File => {
            if source_metadata.len() != destination_metadata.len() {
                false
            } else {
                HashCache::new().content_equal(source, destination)?
            }
        }
        EntryKind::Dir => true,
    };

    Ok(ComparedEntry {
        status: if equal {
            FileStatus::Identical
        } else {
            FileStatus::Modified
        },
        ..base
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pattern::IgnoreMatcher;
    use crate::scanner::{ScanOptions, scan_dir};
    use std::fs;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "differ-compare-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    fn scan(path: &Path) -> Scan {
        scan_dir(path, &ScanOptions::new(true, IgnoreMatcher::default())).unwrap()
    }

    #[test]
    fn detects_all_basic_statuses() {
        let root = temp_root("statuses");
        let source = root.join("src");
        let destination = root.join("dst");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::create_dir_all(destination.join("nested")).unwrap();
        fs::write(source.join("same.txt"), b"same").unwrap();
        fs::write(destination.join("same.txt"), b"same").unwrap();
        fs::write(source.join("new.txt"), b"new").unwrap();
        fs::write(source.join("changed.txt"), b"source").unwrap();
        fs::write(destination.join("changed.txt"), b"destination").unwrap();
        fs::write(destination.join("old.txt"), b"old").unwrap();
        fs::write(source.join("nested/deep.txt"), b"deep").unwrap();
        fs::write(destination.join("nested/deep.txt"), b"deep").unwrap();

        let comparison = compare_scans(&scan(&source), &scan(&destination), None);
        let statuses: std::collections::HashMap<&str, FileStatus> = comparison
            .entries
            .iter()
            .map(|entry| (entry.path.as_str(), entry.status))
            .collect();
        assert_eq!(statuses["same.txt"], FileStatus::Identical);
        assert_eq!(statuses["new.txt"], FileStatus::New);
        assert_eq!(statuses["changed.txt"], FileStatus::Modified);
        assert_eq!(statuses["old.txt"], FileStatus::OnlyInDestination);
        assert_eq!(statuses["nested/deep.txt"], FileStatus::Identical);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn detects_type_changes_and_hides_descendants() {
        let root = temp_root("types");
        let source = root.join("src");
        let destination = root.join("dst");
        fs::create_dir_all(source.join("thing")).unwrap();
        fs::write(source.join("thing/file.txt"), b"x").unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(destination.join("thing"), b"not a dir").unwrap();

        let comparison = compare_scans(&scan(&source), &scan(&destination), None);
        assert!(
            comparison
                .entries
                .iter()
                .any(|entry| entry.path == "thing" && entry.status == FileStatus::TypeChanged)
        );
        assert!(
            !comparison
                .entries
                .iter()
                .any(|entry| entry.path == "thing/file.txt")
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn compares_symlink_targets() {
        use std::os::unix::fs::symlink;
        let root = temp_root("symlinks");
        let source = root.join("src");
        let destination = root.join("dst");
        fs::create_dir_all(&source).unwrap();
        fs::create_dir_all(&destination).unwrap();
        fs::write(source.join("target.txt"), b"x").unwrap();
        fs::write(destination.join("target.txt"), b"x").unwrap();
        symlink("target.txt", source.join("link")).unwrap();
        symlink("other.txt", destination.join("link")).unwrap();

        let comparison = compare_scans(&scan(&source), &scan(&destination), None);
        let link = comparison
            .entries
            .iter()
            .find(|entry| entry.path == "link")
            .unwrap();
        assert_eq!(link.status, FileStatus::Modified);

        fs::remove_dir_all(&root).unwrap();
    }
}
