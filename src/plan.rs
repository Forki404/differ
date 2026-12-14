use std::fmt::Display;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::scanner::{EntryKind, ScanWarning};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferMode {
    Import,
    Sync,
}

impl TransferMode {
    pub fn command(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::Sync => "sync",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Self::Import => "Import",
            Self::Sync => "Sync",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(clippy::enum_variant_names)]
pub enum OperationKind {
    CreateDirectory,
    CreateFile,
    CreateSymlink,
}

impl OperationKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CreateDirectory => "create_directory",
            Self::CreateFile => "create_file",
            Self::CreateSymlink => "create_symlink",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Operation {
    pub kind: OperationKind,
    pub rel: PathBuf,
    pub source: Option<PathBuf>,
    pub link_target: Option<PathBuf>,
    pub link_is_dir: bool,
    pub size: u64,
    pub replaces: Option<EntryKind>,
    pub backup: bool,
}

impl Operation {
    pub fn action(&self) -> &'static str {
        if self.replaces.is_some() {
            "replace"
        } else {
            "create"
        }
    }

    pub fn description(&self) -> String {
        match self.kind {
            OperationKind::CreateDirectory => match self.replaces {
                Some(kind) => format!("replace {} with directory", kind.as_str()),
                None => "create directory".to_string(),
            },
            OperationKind::CreateFile => match self.replaces {
                Some(kind) => format!("replace {} with file", kind.as_str()),
                None => "create file".to_string(),
            },
            OperationKind::CreateSymlink => {
                let target = self
                    .link_target
                    .as_deref()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| "?".to_string());
                match self.replaces {
                    Some(kind) => format!("replace {} with symlink -> {target}", kind.as_str()),
                    None => format!("create symlink -> {target}"),
                }
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Conflict {
    pub path: String,
    pub reason: String,
    pub source_kind: Option<EntryKind>,
    pub destination_kind: Option<EntryKind>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PlanError {
    pub path: String,
    pub message: String,
}

#[derive(Debug, Default, Clone, Copy, Serialize)]
pub struct PlanSummary {
    pub new_files: usize,
    pub new_directories: usize,
    pub replaced_objects: usize,
    pub identical: usize,
    pub only_in_destination: usize,
    pub conflicts: usize,
}

#[derive(Debug)]
pub struct Plan {
    pub command: &'static str,
    pub source_display: String,
    pub destination_display: String,
    pub destination_root: PathBuf,
    pub destination_exists: bool,
    pub base_rel: PathBuf,
    pub compare_source: PathBuf,
    pub compare_destination: PathBuf,
    pub source_is_file: bool,
    pub folder: bool,
    pub operations: Vec<Operation>,
    pub conflicts: Vec<Conflict>,
    pub errors: Vec<PlanError>,
    pub warnings: Vec<ScanWarning>,
    pub notices: Vec<String>,
    pub summary: PlanSummary,
    pub backup_enabled: bool,
    pub backup_base: Option<PathBuf>,
}

pub fn add_operation(plan: &mut Plan, operation: Operation) {
    plan.operations.push(operation);
}

pub fn add_conflict(
    plan: &mut Plan,
    rel: &Path,
    source_kind: Option<EntryKind>,
    destination_kind: Option<EntryKind>,
    reason: &str,
) {
    plan.conflicts.push(Conflict {
        path: crate::scanner::display_path(rel),
        reason: reason.to_string(),
        source_kind,
        destination_kind,
    });
}

pub fn add_error(plan: &mut Plan, rel: &Path, error: impl Display) {
    plan.errors.push(PlanError {
        path: crate::scanner::display_path(rel),
        message: format!("{error}"),
    });
}

pub fn recompute_summary(plan: &Plan) -> PlanSummary {
    let mut summary = PlanSummary {
        identical: plan.summary.identical,
        only_in_destination: plan.summary.only_in_destination,
        conflicts: plan.conflicts.len(),
        ..PlanSummary::default()
    };
    for operation in &plan.operations {
        if operation.replaces.is_some() {
            summary.replaced_objects += 1;
        } else if operation.kind == OperationKind::CreateDirectory {
            summary.new_directories += 1;
        } else {
            summary.new_files += 1;
        }
    }
    summary
}

pub fn planned_backup_count(plan: &Plan) -> usize {
    plan.operations
        .iter()
        .filter(|operation| operation.backup && operation.replaces.is_some())
        .count()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpState {
    Planned,
    Applied,
    Failed,
    NotStarted,
}

impl OpState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Planned => "planned",
            Self::Applied => "applied",
            Self::Failed => "failed",
            Self::NotStarted => "not_applied",
        }
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct ApplyStats {
    pub applied_operations: usize,
    pub new_files: usize,
    pub new_directories: usize,
    pub replaced_objects: usize,
}

impl ApplyStats {
    pub fn record(&mut self, operation: &Operation) {
        self.applied_operations += 1;
        if operation.replaces.is_some() {
            self.replaced_objects += 1;
        } else if operation.kind == OperationKind::CreateDirectory {
            self.new_directories += 1;
        } else {
            self.new_files += 1;
        }
    }
}
