use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};

use crate::backup;
use crate::config::RuntimeOptions;
use crate::hash::HashCache;
use crate::pattern::IgnoreMatcher;
use crate::plan::{
    Operation, OperationKind, Plan, PlanError, PlanSummary, TransferMode, add_conflict, add_error,
    add_operation, recompute_summary,
};
use crate::safety;
use crate::scanner::{Entry, EntryKind, Scan, ScanOptions, ScanWarning, display_path, scan_dir};

pub fn build_plan(
    mode: TransferMode,
    source_input: &Path,
    destination_input: &Path,
    folder: bool,
    options: &RuntimeOptions,
) -> Result<Plan> {
    let source_metadata = fs::metadata(source_input)
        .with_context(|| format!("cannot read source {}", source_input.display()))?;
    let source_is_directory = source_metadata.is_dir();
    if mode == TransferMode::Sync && !source_is_directory {
        bail!(
            "sync requires a source directory, but {} is not a directory",
            source_input.display()
        );
    }

    let destination_root = safety::resolve_destination(destination_input)?;
    let destination_exists = match fs::metadata(&destination_root) {
        Ok(metadata) => {
            if !metadata.is_dir() {
                bail!(
                    "destination {} is not a directory",
                    destination_input.display()
                );
            }
            true
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => {
            return Err(error).with_context(|| {
                format!("cannot inspect destination {}", destination_input.display())
            });
        }
    };

    let scan_options = ScanOptions::new(options.recursive, IgnoreMatcher::new(&options.ignore));

    if source_is_directory {
        build_directory_plan(
            mode,
            source_input,
            destination_input,
            destination_root,
            destination_exists,
            folder,
            options,
            &scan_options,
        )
    } else {
        build_file_plan(
            mode,
            source_input,
            destination_input,
            destination_root,
            destination_exists,
            folder,
            options,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn build_directory_plan(
    mode: TransferMode,
    source_input: &Path,
    destination_input: &Path,
    destination_root: PathBuf,
    destination_exists: bool,
    folder: bool,
    options: &RuntimeOptions,
    scan_options: &ScanOptions,
) -> Result<Plan> {
    let source_scan = scan_dir(source_input, scan_options)?;
    if destination_root == source_scan.root || destination_root.starts_with(&source_scan.root) {
        bail!(
            "destination {} is inside the source directory {}; refusing to modify the source",
            destination_input.display(),
            source_input.display()
        );
    }

    let base_rel = if mode == TransferMode::Import && folder {
        let lexical = safety::absolute_lexical(source_input)?;
        let name = lexical
            .file_name()
            .or_else(|| source_scan.root.file_name())
            .with_context(|| {
                format!(
                    "cannot determine the source directory name for --folder: {}",
                    source_input.display()
                )
            })?;
        PathBuf::from(name)
    } else {
        PathBuf::new()
    };

    let base_path = safety::safe_join(&destination_root, &base_rel)?;
    let base_kind =
        if base_rel.as_os_str().is_empty() {
            None
        } else {
            match fs::symlink_metadata(&base_path) {
                Ok(metadata) => Some(EntryKind::from_metadata(&metadata).with_context(|| {
                    format!("unsupported object type at {}", base_path.display())
                })?),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => {
                    return Err(error)
                        .with_context(|| format!("cannot inspect {}", base_path.display()));
                }
            }
        };

    let base_scan = if base_rel.as_os_str().is_empty() {
        if destination_exists {
            scan_dir(&destination_root, scan_options)?
        } else {
            empty_scan(destination_root.clone())
        }
    } else {
        match base_kind {
            Some(EntryKind::Dir) => scan_dir(&base_path, scan_options)?,
            Some(_) | None => empty_scan(base_path.clone()),
        }
    };

    let mut warnings = Vec::new();
    let mut errors = Vec::new();
    collect_scan_errors("source", &source_scan.warnings, &mut warnings, &mut errors);
    collect_scan_errors(
        "destination",
        &base_scan.warnings,
        &mut warnings,
        &mut errors,
    );

    let mut notices = Vec::new();
    let backup_base = select_backup_base(
        options,
        Some(source_scan.root.as_path()),
        &destination_root,
        &mut notices,
    )?;

    let mut plan = Plan {
        command: mode.command(),
        source_display: display_path(source_input),
        destination_display: display_path(destination_input),
        destination_root,
        destination_exists,
        base_rel: base_rel.clone(),
        compare_source: source_scan.root.clone(),
        compare_destination: base_scan.root.clone(),
        source_is_file: false,
        folder,
        operations: Vec::new(),
        conflicts: Vec::new(),
        errors,
        warnings,
        notices,
        summary: PlanSummary::default(),
        backup_enabled: options.backup_enabled(),
        backup_base,
    };

    let mut blocked: Vec<PathBuf> = Vec::new();
    let backup_enabled = plan.backup_enabled;

    if !base_rel.as_os_str().is_empty() {
        match base_kind {
            Some(EntryKind::Dir) => {}
            Some(kind) => {
                if options.force {
                    add_operation(
                        &mut plan,
                        Operation {
                            kind: OperationKind::CreateDirectory,
                            rel: base_rel.clone(),
                            source: None,
                            link_target: None,
                            link_is_dir: false,
                            size: 0,
                            replaces: Some(kind),
                            backup: backup_enabled,
                        },
                    );
                } else {
                    add_conflict(
                        &mut plan,
                        &base_rel,
                        Some(EntryKind::Dir),
                        Some(kind),
                        "destination path exists and is not a directory; use --force for safe replacement",
                    );
                    blocked.push(PathBuf::new());
                }
            }
            None => {
                add_operation(
                    &mut plan,
                    Operation {
                        kind: OperationKind::CreateDirectory,
                        rel: base_rel.clone(),
                        source: None,
                        link_target: None,
                        link_is_dir: false,
                        size: 0,
                        replaces: None,
                        backup: false,
                    },
                );
            }
        }
    }

    let mut hash_cache = HashCache::new();
    let mut relationships: BTreeSet<&PathBuf> = BTreeSet::new();
    relationships.extend(source_scan.entries.keys());
    relationships.extend(base_scan.entries.keys());

    for rel in relationships {
        if blocked.iter().any(|prefix| {
            prefix.as_os_str().is_empty() || (rel != prefix && rel.starts_with(prefix))
        }) {
            continue;
        }
        let source_entry = source_scan.entries.get(rel);
        let destination_entry = base_scan.entries.get(rel);
        let rel_root = if base_rel.as_os_str().is_empty() {
            rel.clone()
        } else {
            base_rel.join(rel)
        };

        match (source_entry, destination_entry) {
            (Some(source_entry), Some(destination_entry)) => {
                if source_entry.kind == EntryKind::Dir && destination_entry.kind == EntryKind::Dir {
                    continue;
                }
                if source_entry.kind == EntryKind::Dir || destination_entry.kind == EntryKind::Dir {
                    let empty_destination = destination_entry.kind == EntryKind::Dir
                        && source_entry.kind != EntryKind::Dir
                        && directory_is_empty(&destination_entry.abs).unwrap_or(false);
                    let can_force =
                        options.force && (source_entry.kind == EntryKind::Dir || empty_destination);
                    if can_force {
                        let operation = if source_entry.kind == EntryKind::Dir {
                            Operation {
                                kind: OperationKind::CreateDirectory,
                                rel: rel_root,
                                source: None,
                                link_target: None,
                                link_is_dir: false,
                                size: 0,
                                replaces: Some(destination_entry.kind),
                                backup: backup_enabled,
                            }
                        } else {
                            match source_operation(
                                source_entry,
                                rel_root,
                                Some(destination_entry.kind),
                                plan.backup_enabled,
                            ) {
                                Ok(operation) => operation,
                                Err(error) => {
                                    add_error(&mut plan, rel, error);
                                    continue;
                                }
                            }
                        };
                        add_operation(&mut plan, operation);
                        if source_entry.kind != EntryKind::Dir {
                            blocked.push(rel.clone());
                        }
                    } else {
                        let reason = if source_entry.kind != EntryKind::Dir
                            && destination_entry.kind == EntryKind::Dir
                            && !empty_destination
                        {
                            "destination is a non-empty directory; refusing to remove its contents"
                                .to_string()
                        } else if destination_entry.kind == EntryKind::Dir {
                            "type changed; an empty destination directory can be replaced with --force"
                                .to_string()
                        } else {
                            "type changed; use --force for safe replacement".to_string()
                        };
                        add_conflict(
                            &mut plan,
                            rel,
                            Some(source_entry.kind),
                            Some(destination_entry.kind),
                            &reason,
                        );
                        blocked.push(rel.clone());
                    }
                    continue;
                }
                if source_entry.kind != destination_entry.kind {
                    if options.force {
                        match source_operation(
                            source_entry,
                            rel_root,
                            Some(destination_entry.kind),
                            plan.backup_enabled,
                        ) {
                            Ok(operation) => add_operation(&mut plan, operation),
                            Err(error) => add_error(&mut plan, rel, error),
                        }
                    } else {
                        add_conflict(
                            &mut plan,
                            rel,
                            Some(source_entry.kind),
                            Some(destination_entry.kind),
                            "type changed; use --force for safe replacement",
                        );
                    }
                    continue;
                }

                match source_entry.kind {
                    EntryKind::File => {
                        let equal = if source_entry.size != destination_entry.size {
                            false
                        } else {
                            match hash_cache
                                .content_equal(&source_entry.abs, &destination_entry.abs)
                            {
                                Ok(equal) => equal,
                                Err(error) => {
                                    add_error(&mut plan, rel, format!("{error:#}"));
                                    continue;
                                }
                            }
                        };
                        if equal {
                            plan.summary.identical += 1;
                        } else {
                            match source_operation(
                                source_entry,
                                rel_root,
                                Some(EntryKind::File),
                                plan.backup_enabled,
                            ) {
                                Ok(operation) => add_operation(&mut plan, operation),
                                Err(error) => add_error(&mut plan, rel, error),
                            }
                        }
                    }
                    EntryKind::Symlink => {
                        let equal = match (
                            fs::read_link(&source_entry.abs),
                            fs::read_link(&destination_entry.abs),
                        ) {
                            (Ok(left), Ok(right)) => left == right,
                            (Err(error), _) => {
                                add_error(
                                    &mut plan,
                                    rel,
                                    format!(
                                        "cannot read symlink {}: {error}",
                                        source_entry.abs.display()
                                    ),
                                );
                                continue;
                            }
                            (_, Err(error)) => {
                                add_error(
                                    &mut plan,
                                    rel,
                                    format!(
                                        "cannot read symlink {}: {error}",
                                        destination_entry.abs.display()
                                    ),
                                );
                                continue;
                            }
                        };
                        if equal {
                            plan.summary.identical += 1;
                        } else {
                            match source_operation(
                                source_entry,
                                rel_root,
                                Some(EntryKind::Symlink),
                                plan.backup_enabled,
                            ) {
                                Ok(operation) => add_operation(&mut plan, operation),
                                Err(error) => add_error(&mut plan, rel, error),
                            }
                        }
                    }
                    EntryKind::Dir => {}
                }
            }
            (Some(source_entry), None) => {
                if source_entry.kind == EntryKind::Dir {
                    if options.recursive {
                        add_operation(
                            &mut plan,
                            Operation {
                                kind: OperationKind::CreateDirectory,
                                rel: rel_root,
                                source: None,
                                link_target: None,
                                link_is_dir: false,
                                size: 0,
                                replaces: None,
                                backup: false,
                            },
                        );
                    }
                    continue;
                }
                match source_operation(source_entry, rel_root, None, false) {
                    Ok(operation) => add_operation(&mut plan, operation),
                    Err(error) => add_error(&mut plan, rel, error),
                }
            }
            (None, Some(destination_entry)) => {
                if destination_entry.kind != EntryKind::Dir {
                    plan.summary.only_in_destination += 1;
                }
            }
            (None, None) => {}
        }
    }

    plan.operations.sort_by(|left, right| {
        let left_rank = usize::from(left.kind != OperationKind::CreateDirectory);
        let right_rank = usize::from(right.kind != OperationKind::CreateDirectory);
        (left_rank, &left.rel).cmp(&(right_rank, &right.rel))
    });
    plan.summary = recompute_summary(&plan);
    plan.compare_destination = base_scan.root.clone();
    Ok(plan)
}

#[allow(clippy::too_many_arguments)]
fn build_file_plan(
    mode: TransferMode,
    source_input: &Path,
    destination_input: &Path,
    destination_root: PathBuf,
    destination_exists: bool,
    folder: bool,
    options: &RuntimeOptions,
) -> Result<Plan> {
    let source_absolute = safety::absolute_lexical(source_input)?;
    let source_metadata = fs::symlink_metadata(&source_absolute)
        .with_context(|| format!("cannot inspect source {}", source_input.display()))?;
    let source_kind = EntryKind::from_metadata(&source_metadata)
        .with_context(|| format!("unsupported source file type: {}", source_input.display()))?;
    if source_kind == EntryKind::Dir {
        bail!("internal error: directory handled as file");
    }
    let source_entry = Entry {
        rel: source_absolute
            .file_name()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("file")),
        abs: source_absolute.clone(),
        kind: source_kind,
        size: source_metadata.len(),
    };
    let name = source_absolute
        .file_name()
        .with_context(|| {
            format!(
                "cannot determine the file name of {}",
                source_input.display()
            )
        })?
        .to_os_string();
    let target_rel = PathBuf::from(name);
    let target = safety::safe_join(&destination_root, &target_rel)?;

    let mut notices = Vec::new();
    if folder {
        notices.push("--folder is ignored when importing a single file".to_string());
    }

    let mut plan = Plan {
        command: mode.command(),
        source_display: display_path(source_input),
        destination_display: display_path(destination_input),
        destination_root: destination_root.clone(),
        destination_exists,
        base_rel: PathBuf::new(),
        compare_source: source_absolute.clone(),
        compare_destination: target.clone(),
        source_is_file: true,
        folder: false,
        operations: Vec::new(),
        conflicts: Vec::new(),
        errors: Vec::new(),
        warnings: Vec::new(),
        notices,
        summary: PlanSummary::default(),
        backup_enabled: options.backup_enabled(),
        backup_base: None,
    };

    plan.backup_base = select_backup_base(options, None, &destination_root, &mut plan.notices)?;

    let destination_metadata = match fs::symlink_metadata(&target) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot inspect destination {}", target.display()));
        }
    };

    match destination_metadata {
        None => match source_operation(&source_entry, target_rel, None, false) {
            Ok(operation) => add_operation(&mut plan, operation),
            Err(error) => {
                plan.errors.push(PlanError {
                    path: display_path(&source_entry.rel),
                    message: format!("{error:#}"),
                });
            }
        },
        Some(metadata) => {
            let destination_kind = EntryKind::from_metadata(&metadata).with_context(|| {
                format!("unsupported destination file type: {}", target.display())
            })?;
            if source_kind != destination_kind {
                let empty_destination = if destination_kind == EntryKind::Dir {
                    match directory_is_empty(&target) {
                        Ok(empty) => empty,
                        Err(error) => {
                            plan.errors.push(PlanError {
                                path: display_path(&source_entry.rel),
                                message: format!("{error:#}"),
                            });
                            false
                        }
                    }
                } else {
                    false
                };
                if options.force && (destination_kind != EntryKind::Dir || empty_destination) {
                    match source_operation(
                        &source_entry,
                        target_rel,
                        Some(destination_kind),
                        plan.backup_enabled,
                    ) {
                        Ok(operation) => add_operation(&mut plan, operation),
                        Err(error) => {
                            plan.errors.push(PlanError {
                                path: display_path(&source_entry.rel),
                                message: format!("{error:#}"),
                            });
                        }
                    }
                } else {
                    let reason = if destination_kind == EntryKind::Dir && !empty_destination {
                        "destination is a non-empty directory; refusing to remove its contents"
                            .to_string()
                    } else {
                        "type changed; use --force for safe replacement".to_string()
                    };
                    add_conflict(
                        &mut plan,
                        &source_entry.rel,
                        Some(source_kind),
                        Some(destination_kind),
                        &reason,
                    );
                }
            } else {
                match source_kind {
                    EntryKind::File => {
                        let equal = if source_entry.size != metadata.len() {
                            false
                        } else {
                            let mut cache = HashCache::new();
                            match cache.content_equal(&source_absolute, &target) {
                                Ok(equal) => equal,
                                Err(error) => {
                                    plan.errors.push(PlanError {
                                        path: display_path(&source_entry.rel),
                                        message: format!("{error:#}"),
                                    });
                                    false
                                }
                            }
                        };
                        if equal {
                            plan.summary.identical += 1;
                        } else if plan.errors.is_empty() {
                            match source_operation(
                                &source_entry,
                                target_rel,
                                Some(EntryKind::File),
                                plan.backup_enabled,
                            ) {
                                Ok(operation) => add_operation(&mut plan, operation),
                                Err(error) => {
                                    plan.errors.push(PlanError {
                                        path: display_path(&source_entry.rel),
                                        message: format!("{error:#}"),
                                    });
                                }
                            }
                        }
                    }
                    EntryKind::Symlink => {
                        let equal = match (fs::read_link(&source_absolute), fs::read_link(&target))
                        {
                            (Ok(left), Ok(right)) => left == right,
                            (Err(error), _) => {
                                plan.errors.push(PlanError {
                                    path: display_path(&source_entry.rel),
                                    message: format!(
                                        "cannot read symlink {}: {error}",
                                        source_absolute.display()
                                    ),
                                });
                                false
                            }
                            (_, Err(error)) => {
                                plan.errors.push(PlanError {
                                    path: display_path(&source_entry.rel),
                                    message: format!(
                                        "cannot read symlink {}: {error}",
                                        target.display()
                                    ),
                                });
                                false
                            }
                        };
                        if equal {
                            plan.summary.identical += 1;
                        } else if plan.errors.is_empty() {
                            match source_operation(
                                &source_entry,
                                target_rel,
                                Some(EntryKind::Symlink),
                                plan.backup_enabled,
                            ) {
                                Ok(operation) => add_operation(&mut plan, operation),
                                Err(error) => {
                                    plan.errors.push(PlanError {
                                        path: display_path(&source_entry.rel),
                                        message: format!("{error:#}"),
                                    });
                                }
                            }
                        }
                    }
                    EntryKind::Dir => {}
                }
            }
        }
    }

    plan.summary = recompute_summary(&plan);
    Ok(plan)
}

fn source_operation(
    entry: &Entry,
    rel_root: PathBuf,
    replaces: Option<EntryKind>,
    backup: bool,
) -> Result<Operation> {
    match entry.kind {
        EntryKind::File => Ok(Operation {
            kind: OperationKind::CreateFile,
            rel: rel_root,
            source: Some(entry.abs.clone()),
            link_target: None,
            link_is_dir: false,
            size: entry.size,
            replaces,
            backup,
        }),
        EntryKind::Symlink => {
            let link_target = fs::read_link(&entry.abs)
                .with_context(|| format!("cannot read symlink {}", entry.abs.display()))?;
            let link_is_dir = fs::metadata(&entry.abs)
                .map(|metadata| metadata.is_dir())
                .unwrap_or(false);
            Ok(Operation {
                kind: OperationKind::CreateSymlink,
                rel: rel_root,
                source: Some(entry.abs.clone()),
                link_target: Some(link_target),
                link_is_dir,
                size: entry.size,
                replaces,
                backup,
            })
        }
        EntryKind::Dir => bail!("a directory cannot be planned as a file operation"),
    }
}

fn empty_scan(root: PathBuf) -> Scan {
    Scan {
        root,
        entries: Default::default(),
        warnings: Vec::new(),
    }
}

fn collect_scan_errors(
    label: &str,
    warnings: &[ScanWarning],
    output: &mut Vec<ScanWarning>,
    errors: &mut Vec<PlanError>,
) {
    for warning in warnings {
        output.push(warning.clone());
        errors.push(PlanError {
            path: warning.path.clone(),
            message: format!(
                "{label}: incomplete scan, refusing to modify anything: {}",
                warning.message
            ),
        });
    }
}

fn directory_is_empty(path: &Path) -> Result<bool> {
    let mut entries =
        fs::read_dir(path).with_context(|| format!("cannot read directory {}", path.display()))?;
    Ok(entries.next().is_none())
}

fn select_backup_base(
    options: &RuntimeOptions,
    source_root: Option<&Path>,
    destination_root: &Path,
    notices: &mut Vec<String>,
) -> Result<Option<PathBuf>> {
    if !options.backup_enabled() {
        return Ok(None);
    }
    let custom = options.backup_dir.is_some();
    let candidate = match options.backup_dir.as_deref() {
        Some(dir) => safety::resolve_destination(dir)?,
        None => safety::resolve_destination(&backup::default_backup_root())?,
    };
    let is_inside_protected = |path: &Path| {
        path.starts_with(destination_root)
            || source_root
                .map(|source| path.starts_with(source))
                .unwrap_or(false)
    };
    if !is_inside_protected(&candidate) {
        return Ok(Some(candidate));
    }
    if custom {
        bail!(
            "backup directory {} must be outside both the source and the destination",
            candidate.display()
        );
    }
    let fallback = safety::resolve_destination(&std::env::temp_dir().join("differ-backups"))?;
    if is_inside_protected(&fallback) {
        bail!(
            "cannot find a safe default backup directory outside the source and destination; \
             use --backup-dir to choose one"
        );
    }
    notices.push(format!(
        "default backup directory is inside the source or destination; using {}",
        fallback.display()
    ));
    Ok(Some(fallback))
}
