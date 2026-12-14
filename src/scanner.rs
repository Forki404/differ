use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::Serialize;
use walkdir::WalkDir;

use crate::pattern::IgnoreMatcher;

/// Name reserved for differ's saved state file.
pub const STATE_FILE_NAME: &str = ".differ-state.json";
/// Prefix reserved for temporary files created during atomic writes.
pub const TEMP_FILE_PREFIX: &str = ".differ-tmp-";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EntryKind {
    File,
    Dir,
    Symlink,
}

impl EntryKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Dir => "directory",
            Self::Symlink => "symlink",
        }
    }

    pub fn from_file_type(file_type: &fs::FileType) -> Option<Self> {
        if file_type.is_symlink() {
            Some(Self::Symlink)
        } else if file_type.is_dir() {
            Some(Self::Dir)
        } else if file_type.is_file() {
            Some(Self::File)
        } else {
            None
        }
    }

    pub fn from_metadata(metadata: &fs::Metadata) -> Option<Self> {
        Self::from_file_type(&metadata.file_type())
    }
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub rel: PathBuf,
    pub abs: PathBuf,
    pub kind: EntryKind,
    pub size: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanWarning {
    pub path: String,
    pub message: String,
}

#[derive(Debug)]
pub struct Scan {
    /// Canonical root directory.
    pub root: PathBuf,
    pub entries: BTreeMap<PathBuf, Entry>,
    pub warnings: Vec<ScanWarning>,
}

#[derive(Debug, Clone)]
pub struct ScanOptions {
    pub recursive: bool,
    pub ignore: IgnoreMatcher,
}

impl ScanOptions {
    pub fn new(recursive: bool, ignore: IgnoreMatcher) -> Self {
        Self { recursive, ignore }
    }
}

pub fn scan_dir(path: &Path, options: &ScanOptions) -> Result<Scan> {
    let root = fs::canonicalize(path)
        .with_context(|| format!("cannot resolve directory {}", path.display()))?;
    let metadata = fs::metadata(&root)
        .with_context(|| format!("cannot read metadata for {}", path.display()))?;
    anyhow::ensure!(metadata.is_dir(), "{} is not a directory", path.display());

    let max_depth = if options.recursive { usize::MAX } else { 1 };
    let mut entries = BTreeMap::new();
    let mut warnings = Vec::new();

    let walker = WalkDir::new(&root)
        .follow_links(false)
        .max_depth(max_depth)
        .sort_by_file_name()
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() == 0 {
                return true;
            }
            let Ok(rel) = entry.path().strip_prefix(&root) else {
                return true;
            };
            if is_reserved_path(rel) {
                return false;
            }
            !options.ignore.is_ignored(rel, entry.file_type().is_dir())
        });

    for item in walker {
        let entry = match item {
            Ok(entry) => entry,
            Err(error) => {
                let path = error
                    .path()
                    .map(display_path)
                    .unwrap_or_else(|| root.display().to_string());
                warnings.push(ScanWarning {
                    path,
                    message: error.to_string(),
                });
                continue;
            }
        };
        if entry.depth() == 0 {
            continue;
        }
        let file_type = entry.file_type();
        let kind = if file_type.is_file() {
            EntryKind::File
        } else if file_type.is_dir() {
            EntryKind::Dir
        } else if file_type.is_symlink() {
            EntryKind::Symlink
        } else {
            warnings.push(ScanWarning {
                path: display_path(entry.path()),
                message: "unsupported file type (only files, directories and symlinks are handled)"
                    .to_string(),
            });
            continue;
        };
        let metadata = match fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) => {
                warnings.push(ScanWarning {
                    path: display_path(entry.path()),
                    message: error.to_string(),
                });
                continue;
            }
        };
        let rel = match entry.path().strip_prefix(&root) {
            Ok(rel) => rel.to_path_buf(),
            Err(_) => continue,
        };
        entries.insert(
            rel.clone(),
            Entry {
                rel,
                abs: entry.path().to_path_buf(),
                kind,
                size: metadata.len(),
            },
        );
    }

    Ok(Scan {
        root,
        entries,
        warnings,
    })
}

pub fn is_reserved_path(rel: &Path) -> bool {
    let Some(name) = rel.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    name == STATE_FILE_NAME || name.starts_with(TEMP_FILE_PREFIX)
}

pub fn display_path(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::time::SystemTime;

    fn temp_dir(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "differ-scan-test-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&path).unwrap();
        path
    }

    #[test]
    fn scans_nested_entries_sorted() {
        let root = temp_dir("nested");
        fs::create_dir_all(root.join("sub")).unwrap();
        fs::write(root.join("b.txt"), b"b").unwrap();
        let mut file = fs::File::create(root.join("sub/a.txt")).unwrap();
        file.write_all(b"a").unwrap();

        let scan = scan_dir(&root, &ScanOptions::new(true, IgnoreMatcher::default())).unwrap();
        let keys: Vec<String> = scan.entries.keys().map(|key| display_path(key)).collect();
        assert_eq!(keys, vec!["b.txt", "sub", "sub/a.txt"]);

        let non_recursive =
            scan_dir(&root, &ScanOptions::new(false, IgnoreMatcher::default())).unwrap();
        let keys: Vec<String> = non_recursive
            .entries
            .keys()
            .map(|key| display_path(key))
            .collect();
        assert_eq!(keys, vec!["b.txt", "sub"]);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn ignores_patterns_and_reserved_names() {
        let root = temp_dir("ignore");
        fs::create_dir_all(root.join("build")).unwrap();
        fs::write(root.join("build/out.bin"), b"x").unwrap();
        fs::write(root.join("keep.txt"), b"x").unwrap();
        fs::write(root.join(STATE_FILE_NAME), b"{}").unwrap();

        let scan = scan_dir(
            &root,
            &ScanOptions::new(true, IgnoreMatcher::new(&["build/"])),
        )
        .unwrap();
        let keys: Vec<String> = scan.entries.keys().map(|key| display_path(key)).collect();
        assert_eq!(keys, vec!["keep.txt"]);

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_are_not_followed() {
        use std::os::unix::fs::symlink;
        let root = temp_dir("symlink");
        let outside = temp_dir("symlink-outside");
        fs::write(outside.join("secret.txt"), b"secret").unwrap();
        symlink(&outside, root.join("link")).unwrap();

        let scan = scan_dir(&root, &ScanOptions::new(true, IgnoreMatcher::default())).unwrap();
        assert_eq!(scan.entries.len(), 1);
        assert_eq!(scan.entries[Path::new("link")].kind, EntryKind::Symlink);

        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }
}
