use std::path::Path;

use console::style;
use serde_json::{Value, json};

use crate::backup::BackupSession;
use crate::plan::{
    ApplyStats, OpState, Operation, OperationKind, Plan, PlanError, TransferMode,
    planned_backup_count,
};
use crate::reporter::{Reporter, display_path, format_size};
use crate::scanner::display_path as scanner_display_path;

pub fn print_preview(reporter: &Reporter, plan: &Plan, mode: TransferMode) {
    reporter.header(&format!("{} Preview", mode.title()));
    reporter.field("SOURCE", &plan.source_display);
    let destination = if plan.destination_exists {
        plan.destination_display.clone()
    } else {
        format!("{} (will be created)", plan.destination_display)
    };
    reporter.field("DESTINATION", &destination);
    if plan.folder {
        reporter.field("FOLDER", &scanner_display_path(&plan.base_rel));
    }
    for notice in &plan.notices {
        reporter.warning(notice);
    }
    reporter.blank();
    reporter.section("Operations:");
    if plan.operations.is_empty() {
        if !reporter.quiet {
            println!("  (no changes)");
        }
    } else {
        print_operations(&plan.operations, false, reporter.verbose);
    }

    if !plan.conflicts.is_empty() {
        println!();
        println!("{}", style("Conflicts:").red().bold());
        for conflict in &plan.conflicts {
            println!(
                "  {} {}  {}",
                style("!").red().bold(),
                padded(&conflict.path, conflict_width(plan)),
                conflict.reason
            );
        }
    }

    reporter.blank();
    reporter.section("Summary:");
    print_preview_summary(plan);
    print_backup_preview(plan);
    reporter.blank();
}

pub fn print_preview_to_stderr(plan: &Plan) {
    eprintln!("Planned operations:");
    if plan.operations.is_empty() {
        eprintln!("  (no changes)");
    }
    for operation in &plan.operations {
        eprintln!(
            "  {} {}  {}",
            marker(operation),
            display_path(&operation.rel),
            operation.description()
        );
    }
    if !plan.conflicts.is_empty() {
        eprintln!("Conflicts:");
        for conflict in &plan.conflicts {
            eprintln!("  ! {}  {}", conflict.path, conflict.reason);
        }
    }
}

pub fn print_prompt_summary(reporter: &Reporter, plan: &Plan) {
    let mut lines = Vec::new();
    let new_total = plan.summary.new_files + plan.summary.new_directories;
    if new_total == 0 {
        lines.push("No new files will be created.".to_string());
    } else {
        let verb = if plan.command == "sync" {
            "synchronized"
        } else {
            "imported"
        };
        lines.push(format!(
            "{} {} and {} {} will be {}.",
            plan.summary.new_files,
            plural(plan.summary.new_files, "file", "files"),
            plan.summary.new_directories,
            plural(plan.summary.new_directories, "directory", "directories"),
            verb
        ));
    }
    if plan.summary.replaced_objects == 0 {
        lines.push("No existing objects will be replaced.".to_string());
    } else {
        lines.push(format!(
            "{} existing {} will be replaced.",
            plan.summary.replaced_objects,
            plural(plan.summary.replaced_objects, "object", "objects")
        ));
    }
    if plan.summary.identical > 0 {
        lines.push(format!(
            "{} identical {} will be skipped.",
            plan.summary.identical,
            plural(plan.summary.identical, "file", "files")
        ));
    }
    if plan.summary.only_in_destination > 0 {
        lines.push(format!(
            "{} destination-only {} will be preserved.",
            plan.summary.only_in_destination,
            plural(plan.summary.only_in_destination, "object", "objects")
        ));
    }
    for line in lines {
        if reporter.json {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
    reporter.blank();
}

pub fn print_final_summary(
    reporter: &Reporter,
    stats: &ApplyStats,
    backups: &BackupSession,
    state_path: Option<&Path>,
) {
    reporter.blank();
    println!("{:<20} {}", "Applied operations:", stats.applied_operations);
    println!("{:<20} {}", "New files:", stats.new_files);
    println!("{:<20} {}", "New directories:", stats.new_directories);
    println!("{:<20} {}", "Replaced objects:", stats.replaced_objects);
    if let Some(path) = backups.path() {
        println!(
            "{:<20} {} ({} {})",
            "Backups:",
            path.display(),
            backups.count(),
            plural(backups.count(), "object", "objects")
        );
    }
    if let Some(path) = state_path {
        reporter.verbose(&format!("State saved to {}", path.display()));
    }
    println!();
    println!("No files were deleted.");
}

#[allow(clippy::too_many_arguments)]
pub fn build_report(
    plan: &Plan,
    mode: TransferMode,
    applied: bool,
    cancelled: bool,
    dry_run: bool,
    complete: bool,
    reason: Option<&str>,
    operation_states: &[OpState],
    extra_errors: &[PlanError],
    backup_session: Option<&BackupSession>,
    state_path: Option<&Path>,
) -> Value {
    let operations: Vec<Value> = plan
        .operations
        .iter()
        .enumerate()
        .map(|(index, operation)| {
            let state = operation_states
                .get(index)
                .copied()
                .unwrap_or(OpState::Planned);
            json!({
                "kind": operation.kind.as_str(),
                "path": display_path(&operation.rel),
                "action": operation.action(),
                "source": operation.source.as_deref().map(display_path),
                "link_target": operation.link_target.as_deref().map(|target| target.display().to_string()),
                "size": operation.size,
                "replaces": operation.replaces.map(|kind| kind.as_str()),
                "backup": operation.backup,
                "status": state.as_str(),
            })
        })
        .collect();
    let conflicts: Vec<Value> = plan
        .conflicts
        .iter()
        .map(|conflict| {
            json!({
                "path": conflict.path,
                "reason": conflict.reason,
                "source_kind": conflict.source_kind.map(|kind| kind.as_str()),
                "destination_kind": conflict.destination_kind.map(|kind| kind.as_str()),
            })
        })
        .collect();
    let warnings: Vec<Value> = plan
        .warnings
        .iter()
        .map(|warning| json!({"path": warning.path, "message": warning.message}))
        .collect();
    let mut errors: Vec<Value> = plan
        .errors
        .iter()
        .map(|error| json!({"path": error.path, "message": error.message}))
        .collect();
    errors.extend(
        extra_errors
            .iter()
            .map(|error| json!({"path": error.path, "message": error.message})),
    );

    let applied_operations = operation_states
        .iter()
        .filter(|state| **state == OpState::Applied)
        .count();
    let backup_root = backup_session
        .and_then(BackupSession::path)
        .map(|path| path.display().to_string());
    let backup_count = backup_session.map(BackupSession::count).unwrap_or(0);

    json!({
        "command": mode.command(),
        "mode": if plan.source_is_file { "file" } else { "directory" },
        "source": plan.source_display,
        "destination": plan.destination_display,
        "destination_root": display_path(&plan.destination_root),
        "compare_destination": display_path(&plan.compare_destination),
        "folder": plan.folder,
        "dry_run": dry_run,
        "applied": applied,
        "cancelled": cancelled,
        "complete": complete,
        "reason": reason,
        "operations": operations,
        "summary": {
            "new_files": plan.summary.new_files,
            "new_directories": plan.summary.new_directories,
            "replaced_objects": plan.summary.replaced_objects,
            "identical": plan.summary.identical,
            "only_in_destination": plan.summary.only_in_destination,
            "conflicts": plan.summary.conflicts,
            "applied_operations": applied_operations,
        },
        "backups_enabled": plan.backup_enabled,
        "backup_root": backup_root,
        "backup_count": backup_count,
        "state_path": state_path.map(display_path),
        "state_saved": state_path.is_some(),
        "warnings": warnings,
        "notices": plan.notices,
        "conflicts": conflicts,
        "errors": errors,
    })
}

fn print_operations(operations: &[Operation], to_stderr: bool, verbose: bool) {
    let width = operations
        .iter()
        .map(|operation| display_path(&operation.rel).chars().count())
        .max()
        .unwrap_or(0);
    for operation in operations {
        let size = if verbose && operation.kind == OperationKind::CreateFile && operation.size > 0 {
            format!("  [{}]", format_size(operation.size))
        } else {
            String::new()
        };
        let line = format!(
            "  {} {}  {}{}",
            marker(operation),
            padded(&display_path(&operation.rel), width),
            operation.description(),
            size
        );
        if to_stderr {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    }
}

fn marker(operation: &Operation) -> String {
    if operation.replaces.is_some() {
        style("~").yellow().bold().to_string()
    } else if operation.kind == OperationKind::CreateDirectory {
        style("+").cyan().bold().to_string()
    } else {
        style("+").green().bold().to_string()
    }
}

fn padded(text: &str, width: usize) -> String {
    format!("{text:<width$}", width = width)
}

fn conflict_width(plan: &Plan) -> usize {
    plan.conflicts
        .iter()
        .map(|conflict| conflict.path.chars().count())
        .max()
        .unwrap_or(0)
}

fn print_preview_summary(plan: &Plan) {
    let summary = &plan.summary;
    println!("{:<20} {}", "New files:", summary.new_files);
    println!("{:<20} {}", "New directories:", summary.new_directories);
    println!("{:<20} {}", "Replaced objects:", summary.replaced_objects);
    println!("{:<20} {}", "Identical skipped:", summary.identical);
    println!(
        "{:<20} {}",
        "Only in destination:", summary.only_in_destination
    );
    println!("{:<20} {}", "Conflicts:", summary.conflicts);
}

fn print_backup_preview(plan: &Plan) {
    let count = planned_backup_count(plan);
    if plan.backup_enabled {
        println!(
            "{:<20} enabled ({} {} will be backed up)",
            "Backups:",
            count,
            plural(count, "object", "objects")
        );
    } else {
        println!(
            "{:<20} disabled (use --backup to preserve replaced files)",
            "Backups:"
        );
    }
}

fn plural(count: usize, singular: &'static str, plural: &'static str) -> &'static str {
    if count == 1 { singular } else { plural }
}
