use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::backup::BackupSession;
use crate::plan::{Operation, OperationKind, Plan};
use crate::safety;
use crate::scanner::EntryKind;
use crate::state::{self, STATE_VERSION, SavedState};

pub fn ensure_destination_root(path: &Path) -> Result<PathBuf> {
    match fs::metadata(path) {
        Ok(metadata) => {
            if !metadata.is_dir() {
                bail!("destination {} is not a directory", path.display());
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            fs::create_dir_all(path).with_context(|| {
                format!("cannot create destination directory {}", path.display())
            })?;
        }
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot inspect destination {}", path.display()));
        }
    }
    let canonical = fs::canonicalize(path)
        .with_context(|| format!("cannot resolve destination {}", path.display()))?;
    let metadata = fs::metadata(&canonical)
        .with_context(|| format!("cannot inspect destination {}", canonical.display()))?;
    if !metadata.is_dir() {
        bail!("destination {} is not a directory", canonical.display());
    }
    Ok(canonical)
}

pub fn save_plan_state(plan: &Plan, destination_root: &Path) -> Result<PathBuf> {
    let compare_destination = if plan.source_is_file {
        let name = plan
            .compare_destination
            .file_name()
            .context("cannot determine destination file name for state")?;
        let target = destination_root.join(name);
        fs::canonicalize(&target).unwrap_or(target)
    } else {
        let base = safety::safe_join(destination_root, &plan.base_rel)?;
        fs::canonicalize(&base).unwrap_or(base)
    };
    let saved = SavedState {
        version: STATE_VERSION,
        command: plan.command.to_string(),
        source: plan.compare_source.clone(),
        destination: destination_root.to_path_buf(),
        compare_source: plan.compare_source.clone(),
        compare_destination,
        folder: plan.folder,
        saved_at_unix: state::now_unix(),
    };
    state::save(destination_root, &saved)
}

pub fn apply_operation(
    root: &Path,
    operation: &Operation,
    backups: &mut BackupSession,
) -> Result<()> {
    let target = safety::safe_join(root, &operation.rel)?;
    safety::ensure_parent_dir(root, &target)?;

    let existing = match fs::symlink_metadata(&target) {
        Ok(metadata) => Some(
            EntryKind::from_metadata(&metadata)
                .with_context(|| format!("unsupported object at {}", target.display()))?,
        ),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error).with_context(|| format!("cannot inspect {}", target.display()));
        }
    };

    if let Some(expected) = operation.replaces {
        if let Some(actual) = existing
            && actual != expected
        {
            bail!(
                "destination changed after planning: {} is now {} (expected {}); \
                 refusing to overwrite",
                target.display(),
                actual.as_str(),
                expected.as_str()
            );
        }
    } else {
        match (operation.kind, existing) {
            (_, None) => {}
            (OperationKind::CreateDirectory, Some(EntryKind::Dir)) => {}
            (_, Some(kind)) => bail!(
                "destination changed after planning: {} now exists as {}; refusing to overwrite",
                target.display(),
                kind.as_str()
            ),
        }
    }

    if operation.backup && operation.replaces.is_some() && existing.is_some() {
        backups
            .backup_entry(&target, &operation.rel)
            .with_context(|| format!("cannot back up {}", target.display()))?;
    }

    match operation.kind {
        OperationKind::CreateDirectory => {
            if let Some(kind) = existing
                && operation.replaces.is_some()
            {
                remove_existing(&target, kind)?;
            }
            safety::ensure_dir(root, &target)?;
        }
        OperationKind::CreateFile => {
            if let Some(EntryKind::Dir) = existing
                && operation.replaces.is_some()
            {
                fs::remove_dir(&target)
                    .with_context(|| format!("cannot replace directory {}", target.display()))?;
            }
            let source = operation
                .source
                .as_deref()
                .context("file operation is missing its source")?;
            safety::atomic_copy_file(source, &target)?;
        }
        OperationKind::CreateSymlink => {
            if let Some(EntryKind::Dir) = existing
                && operation.replaces.is_some()
            {
                fs::remove_dir(&target)
                    .with_context(|| format!("cannot replace directory {}", target.display()))?;
            }
            let link_target = operation
                .link_target
                .as_deref()
                .context("symlink operation is missing its target")?;
            safety::atomic_copy_symlink(link_target, operation.link_is_dir, &target)?;
        }
    }
    Ok(())
}

fn remove_existing(target: &Path, kind: EntryKind) -> Result<()> {
    match kind {
        EntryKind::Dir => fs::remove_dir(target)
            .with_context(|| format!("cannot remove empty directory {}", target.display())),
        EntryKind::File | EntryKind::Symlink => {
            fs::remove_file(target).with_context(|| format!("cannot remove {}", target.display()))
        }
    }
}
