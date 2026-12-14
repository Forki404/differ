use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};

use crate::safety::{self, safe_join};

/// Lazy backup session. No directory is created unless something is actually
/// backed up.
#[derive(Debug)]
pub struct BackupSession {
    session_dir: PathBuf,
    created: bool,
    count: usize,
}

impl BackupSession {
    pub fn new(destination: &Path, custom_dir: Option<&Path>) -> Result<Self> {
        let base = match custom_dir {
            Some(dir) => {
                let dir = safety::absolute_lexical(dir)?;
                if dir.exists() {
                    let metadata = fs::metadata(&dir).with_context(|| {
                        format!("cannot inspect backup directory {}", dir.display())
                    })?;
                    if !metadata.is_dir() {
                        bail!("backup path {} is not a directory", dir.display());
                    }
                    fs::canonicalize(&dir).with_context(|| {
                        format!("cannot resolve backup directory {}", dir.display())
                    })?
                } else {
                    dir
                }
            }
            None => default_backup_root(),
        };
        let name = destination
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("destination");
        let sanitized: String = name
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
                    character
                } else {
                    '-'
                }
            })
            .collect();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or(0);
        let session_dir = base.join(format!(
            "differ-{}-{}-{}",
            sanitized.trim_matches('-'),
            nanos,
            std::process::id()
        ));
        Ok(Self {
            session_dir,
            created: false,
            count: 0,
        })
    }

    pub fn path(&self) -> Option<&Path> {
        self.created.then_some(self.session_dir.as_path())
    }

    pub fn count(&self) -> usize {
        self.count
    }

    /// Back up one object. Returns the path of the backup.
    pub fn backup_entry(&mut self, absolute: &Path, relative: &Path) -> Result<PathBuf> {
        self.ensure_created()?;
        let relative = if relative.as_os_str().is_empty() {
            absolute
                .file_name()
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("object"))
        } else {
            relative.to_path_buf()
        };
        let target = safe_join(&self.session_dir, &relative)?;
        if target.exists() || fs::symlink_metadata(&target).is_ok() {
            bail!("refusing to overwrite existing backup {}", target.display());
        }
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("cannot create backup directory {}", parent.display()))?;
        }

        let metadata = fs::symlink_metadata(absolute)
            .with_context(|| format!("cannot inspect {} for backup", absolute.display()))?;
        if metadata.file_type().is_symlink() {
            let link_target = fs::read_link(absolute)
                .with_context(|| format!("cannot read symlink {}", absolute.display()))?;
            let is_dir = fs::metadata(absolute)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false);
            safety::atomic_copy_symlink(&link_target, is_dir, &target)?;
        } else if metadata.is_dir() {
            let mut entries = fs::read_dir(absolute)
                .with_context(|| format!("cannot inspect directory {}", absolute.display()))?;
            if entries.next().is_some() {
                bail!(
                    "refusing to remove non-empty directory {} without a full backup",
                    absolute.display()
                );
            }
            fs::create_dir_all(&target)
                .with_context(|| format!("cannot create backup directory {}", target.display()))?;
        } else if metadata.is_file() {
            safety::atomic_copy_file(absolute, &target)?;
        } else {
            bail!(
                "cannot back up unsupported object type: {}",
                absolute.display()
            );
        }

        self.count += 1;
        Ok(target)
    }

    fn ensure_created(&mut self) -> Result<()> {
        if self.created {
            return Ok(());
        }
        fs::create_dir_all(&self.session_dir).with_context(|| {
            format!(
                "cannot create backup directory {}",
                self.session_dir.display()
            )
        })?;
        self.created = true;
        Ok(())
    }
}

pub fn default_backup_root() -> PathBuf {
    if let Some(state) = env::var_os("XDG_STATE_HOME") {
        return PathBuf::from(state).join("differ/backups");
    }
    if cfg!(windows)
        && let Some(local) = env::var_os("LOCALAPPDATA")
    {
        return PathBuf::from(local).join("differ/backups");
    }
    if let Some(home) = env::var_os("HOME") {
        return PathBuf::from(home).join(".local/state/differ/backups");
    }
    env::temp_dir().join("differ-backups")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "differ-backup-test-{name}-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn backs_up_files_and_is_lazy() {
        let root = temp_root("file");
        let destination = root.join("dest");
        let backups = root.join("backups");
        fs::create_dir_all(&destination).unwrap();
        let original = destination.join("a.txt");
        fs::write(&original, b"old").unwrap();

        let mut session = BackupSession::new(&destination, Some(&backups)).unwrap();
        assert!(session.path().is_none());
        let saved = session.backup_entry(&original, Path::new("a.txt")).unwrap();
        assert_eq!(fs::read(&saved).unwrap(), b"old");
        assert!(session.path().is_some());
        assert!(saved.starts_with(session.path().unwrap()));
        assert_eq!(session.count(), 1);

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn backs_up_symlinks() {
        use std::os::unix::fs::symlink;
        let root = temp_root("symlink");
        let destination = root.join("dest");
        let backups = root.join("backups");
        fs::create_dir_all(&destination).unwrap();
        let link = destination.join("link");
        symlink("target", &link).unwrap();

        let mut session = BackupSession::new(&destination, Some(&backups)).unwrap();
        let saved = session.backup_entry(&link, Path::new("link")).unwrap();
        assert_eq!(fs::read_link(saved).unwrap(), Path::new("target"));

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn refuses_non_empty_directories() {
        let root = temp_root("dir");
        let destination = root.join("dest");
        let backups = root.join("backups");
        let dir = destination.join("nested");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("file"), b"x").unwrap();

        let mut session = BackupSession::new(&destination, Some(&backups)).unwrap();
        assert!(session.backup_entry(&dir, Path::new("nested")).is_err());

        fs::remove_dir_all(&root).unwrap();
    }
}
