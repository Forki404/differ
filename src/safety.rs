use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Context, Result, bail};

use crate::scanner::TEMP_FILE_PREFIX;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Make a path absolute and normalize `.`/`..` lexically.
///
/// Symlinks in existing components are not resolved; use
/// [`resolve_destination`] when that matters.
pub fn absolute_lexical(path: &Path) -> Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .context("cannot determine current directory")?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(prefix) => normalized.push(prefix.as_os_str()),
            Component::RootDir => normalized.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !normalized.pop() {
                    bail!("path escapes the filesystem root: {}", path.display());
                }
            }
            Component::Normal(part) => normalized.push(part),
        }
    }
    Ok(normalized)
}

/// Resolve a destination path, including components that do not exist yet.
///
/// Existing ancestors are canonicalized (resolving symlinks); missing
/// components are appended lexically.
pub fn resolve_destination(path: &Path) -> Result<PathBuf> {
    let lexical = absolute_lexical(path)?;
    if lexical.exists() {
        return fs::canonicalize(&lexical)
            .with_context(|| format!("cannot resolve destination {}", path.display()));
    }

    let mut ancestor = lexical.as_path();
    let mut suffix: Vec<OsString> = Vec::new();
    while !ancestor.exists() {
        let Some(name) = ancestor.file_name() else {
            bail!(
                "cannot resolve destination {}: no existing ancestor",
                path.display()
            );
        };
        suffix.push(name.to_os_string());
        ancestor = ancestor
            .parent()
            .context("cannot walk destination ancestors")?;
    }

    let mut resolved = fs::canonicalize(ancestor)
        .with_context(|| format!("cannot resolve {}", ancestor.display()))?;
    for component in suffix.iter().rev() {
        resolved.push(component);
    }
    Ok(resolved)
}

/// Join a relative path to a root, rejecting absolute paths and `..`
/// components.
pub fn safe_join(root: &Path, rel: &Path) -> Result<PathBuf> {
    let mut target = root.to_path_buf();
    for component in rel.components() {
        match component {
            Component::Normal(part) => target.push(part),
            Component::CurDir => {}
            _ => bail!("unsafe relative path: {}", rel.display()),
        }
    }
    if !target.starts_with(root) {
        bail!(
            "refusing to operate outside the target directory: {}",
            target.display()
        );
    }
    Ok(target)
}

/// Ensure a directory exists without traversing symlinked directories below
/// the trusted root. This is the core path-traversal protection for writes.
pub fn ensure_dir(root: &Path, target: &Path) -> Result<()> {
    if !target.starts_with(root) {
        bail!(
            "refusing to create directories outside the destination: {}",
            target.display()
        );
    }
    let rel = target
        .strip_prefix(root)
        .with_context(|| format!("cannot relativize {}", target.display()))?;
    let mut current = root.to_path_buf();
    for component in rel.components() {
        match component {
            Component::Normal(part) => {
                current.push(part);
                match fs::symlink_metadata(&current) {
                    Ok(metadata) => {
                        if metadata.file_type().is_symlink() {
                            bail!(
                                "refusing to traverse symlink inside destination: {}",
                                current.display()
                            );
                        }
                        if !metadata.is_dir() {
                            bail!(
                                "cannot create directory {}: path exists and is not a directory",
                                current.display()
                            );
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        match fs::create_dir(&current) {
                            Ok(()) => {}
                            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                                let metadata =
                                    fs::symlink_metadata(&current).with_context(|| {
                                        format!("cannot inspect {}", current.display())
                                    })?;
                                if metadata.file_type().is_symlink() || !metadata.is_dir() {
                                    bail!(
                                        "refusing to traverse non-directory entry: {}",
                                        current.display()
                                    );
                                }
                            }
                            Err(error) => {
                                return Err(error).with_context(|| {
                                    format!("cannot create directory {}", current.display())
                                });
                            }
                        }
                    }
                    Err(error) => {
                        return Err(error)
                            .with_context(|| format!("cannot inspect {}", current.display()));
                    }
                }
            }
            Component::CurDir => {}
            _ => bail!("unsafe directory path: {}", target.display()),
        }
    }
    Ok(())
}

pub fn ensure_parent_dir(root: &Path, target: &Path) -> Result<()> {
    let parent = target
        .parent()
        .with_context(|| format!("path has no parent: {}", target.display()))?;
    ensure_dir(root, parent)
}

/// Copy a regular file into `target` using a temporary file and an atomic
/// rename. The temporary file lives in the same directory, so the final
/// rename does not cross filesystems.
pub fn atomic_copy_file(source: &Path, target: &Path) -> Result<()> {
    let metadata = fs::symlink_metadata(source)
        .with_context(|| format!("cannot inspect source file {}", source.display()))?;
    if !metadata.file_type().is_file() {
        bail!("{} is not a regular file", source.display());
    }
    let parent = target
        .parent()
        .with_context(|| format!("target has no parent: {}", target.display()))?;
    let temp = unique_temp_path(parent);
    let mut guard = TempGuard::new(temp.clone());

    let result = (|| -> Result<()> {
        let mut input = File::open(source)
            .with_context(|| format!("cannot open source file {}", source.display()))?;
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .with_context(|| format!("cannot create temporary file {}", temp.display()))?;
        io::copy(&mut input, &mut output)
            .with_context(|| format!("cannot copy {} to {}", source.display(), target.display()))?;
        output
            .sync_all()
            .with_context(|| format!("cannot flush {}", temp.display()))?;
        drop(output);
        fs::set_permissions(&temp, metadata.permissions())
            .with_context(|| format!("cannot preserve permissions for {}", target.display()))?;
        replace_file(&temp, target)?;
        sync_parent(parent);
        Ok(())
    })();

    if result.is_ok() {
        guard.disarm();
    }
    result
}

/// Write bytes to a target atomically.
pub fn atomic_write_bytes(target: &Path, bytes: &[u8]) -> Result<()> {
    let parent = target
        .parent()
        .with_context(|| format!("target has no parent: {}", target.display()))?;
    let temp = unique_temp_path(parent);
    let mut guard = TempGuard::new(temp.clone());
    let result = (|| -> Result<()> {
        let mut output = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)
            .with_context(|| format!("cannot create temporary file {}", temp.display()))?;
        output.write_all(bytes)?;
        output.sync_all()?;
        drop(output);
        replace_file(&temp, target)?;
        sync_parent(parent);
        Ok(())
    })();
    if result.is_ok() {
        guard.disarm();
    }
    result
}

/// Recreate a symlink atomically.
pub fn atomic_copy_symlink(
    link_target: &Path,
    link_is_dir_hint: bool,
    target: &Path,
) -> Result<()> {
    let parent = target
        .parent()
        .with_context(|| format!("target has no parent: {}", target.display()))?;
    let temp = unique_temp_path(parent);
    let mut guard = TempGuard::new(temp.clone());
    let result = (|| -> Result<()> {
        create_symlink(link_target, &temp, link_is_dir_hint)?;
        replace_file(&temp, target)?;
        sync_parent(parent);
        Ok(())
    })();
    if result.is_ok() {
        guard.disarm();
    }
    result
}

#[cfg(unix)]
fn create_symlink(link_target: &Path, link_path: &Path, _is_dir_hint: bool) -> Result<()> {
    std::os::unix::fs::symlink(link_target, link_path).with_context(|| {
        format!(
            "cannot create symlink {} -> {}",
            link_path.display(),
            link_target.display()
        )
    })
}

#[cfg(windows)]
fn create_symlink(link_target: &Path, link_path: &Path, is_dir_hint: bool) -> Result<()> {
    let result = if is_dir_hint {
        std::os::windows::fs::symlink_dir(link_target, link_path)
    } else {
        std::os::windows::fs::symlink_file(link_target, link_path)
    };
    result.with_context(|| {
        format!(
            "cannot create symlink {} -> {}",
            link_path.display(),
            link_target.display()
        )
    })
}

/// Rename a temporary file over an existing target.
#[cfg(not(windows))]
fn replace_file(temp: &Path, target: &Path) -> Result<()> {
    fs::rename(temp, target).with_context(|| {
        format!(
            "cannot atomically replace {} with {}",
            target.display(),
            temp.display()
        )
    })
}

#[cfg(windows)]
fn replace_file(temp: &Path, target: &Path) -> Result<()> {
    match fs::rename(temp, target) {
        Ok(()) => Ok(()),
        Err(error) => {
            if target.symlink_metadata().is_ok() {
                fs::remove_file(target)
                    .with_context(|| format!("cannot remove existing file {}", target.display()))?;
                fs::rename(temp, target).with_context(|| {
                    format!(
                        "cannot replace {} with {}",
                        target.display(),
                        temp.display()
                    )
                })
            } else {
                Err(error).with_context(|| {
                    format!("cannot rename {} to {}", temp.display(), target.display())
                })
            }
        }
    }
}

fn unique_temp_path(parent: &Path) -> PathBuf {
    let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    parent.join(format!(
        "{TEMP_FILE_PREFIX}{}-{}",
        std::process::id(),
        counter
    ))
}

#[cfg(unix)]
fn sync_parent(parent: &Path) {
    if let Ok(directory) = File::open(parent) {
        let _ = directory.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent(_parent: &Path) {}

struct TempGuard {
    path: PathBuf,
    armed: bool,
}

impl TempGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_root(name: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!(
            "differ-safety-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::SystemTime::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn rejects_unsafe_relative_paths() {
        let root = Path::new("/tmp/root");
        assert!(safe_join(root, Path::new("../escape")).is_err());
        assert!(safe_join(root, Path::new("/absolute")).is_err());
        assert!(safe_join(root, Path::new("a/../b")).is_err());
        assert_eq!(
            safe_join(root, Path::new("a/b")).unwrap(),
            Path::new("/tmp/root/a/b")
        );
    }

    #[test]
    fn atomic_copy_replaces_target() {
        let root = temp_root("atomic");
        let source = root.join("source.txt");
        let target = root.join("sub/target.txt");
        fs::create_dir_all(target.parent().unwrap()).unwrap();
        fs::write(&source, b"new content").unwrap();
        fs::write(&target, b"old content").unwrap();

        atomic_copy_file(&source, &target).unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"new content");
        assert!(
            !fs::read_dir(target.parent().unwrap())
                .unwrap()
                .any(|entry| entry
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .starts_with(TEMP_FILE_PREFIX))
        );

        fs::remove_dir_all(&root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn ensure_dir_refuses_symlinked_components() {
        use std::os::unix::fs::symlink;
        let root = temp_root("symlink");
        let outside = temp_root("outside");
        symlink(&outside, root.join("link")).unwrap();

        let result = ensure_dir(&root, &root.join("link/sub"));
        assert!(result.is_err());
        assert!(!outside.join("sub").exists());

        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn ensure_dir_creates_nested_directories() {
        let root = temp_root("mkdirs");
        let target = root.join("a/b/c");
        ensure_dir(&root, &target).unwrap();
        assert!(target.is_dir());
        fs::remove_dir_all(&root).unwrap();
    }
}
