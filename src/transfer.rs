use std::path::Path;

use anyhow::Result;
use console::style;

use crate::backup::BackupSession;
use crate::config::RuntimeOptions;
use crate::executor::{apply_operation, ensure_destination_root, save_plan_state};
use crate::plan::{ApplyStats, OpState, PlanError, TransferMode};
use crate::planner::build_plan;
use crate::preview::{
    build_report, print_final_summary, print_preview, print_preview_to_stderr, print_prompt_summary,
};
use crate::reporter::{Reporter, ask_confirmation, display_path};
use crate::scanner::STATE_FILE_NAME;

pub fn run(
    mode: TransferMode,
    source: &Path,
    destination: &Path,
    folder: bool,
    options: &RuntimeOptions,
) -> Result<i32> {
    let reporter = Reporter::new(options);
    let plan = build_plan(mode, source, destination, folder, options)?;

    if !plan.errors.is_empty() {
        for error in &plan.errors {
            reporter.error(&format!("{}: {}", error.path, error.message));
        }
        if reporter.json {
            let states = vec![OpState::Planned; plan.operations.len()];
            let report = build_report(
                &plan,
                mode,
                false,
                false,
                options.dry_run,
                false,
                Some("planning_failed"),
                &states,
                &[],
                None,
                None,
            );
            reporter.print_json(&report)?;
        } else {
            println!("Nothing was changed.");
        }
        return Ok(2);
    }

    if !reporter.json {
        print_preview(&reporter, &plan, mode);
    }

    let planned_states = vec![OpState::Planned; plan.operations.len()];

    if !plan.conflicts.is_empty() {
        if reporter.json {
            let report = build_report(
                &plan,
                mode,
                false,
                false,
                options.dry_run,
                false,
                Some("conflicts"),
                &planned_states,
                &[],
                None,
                None,
            );
            reporter.print_json(&report)?;
        } else {
            println!("Conflicts detected. Nothing was changed.");
            println!("Resolve them manually, or use --force for safe type replacements.");
        }
        return Ok(2);
    }

    if options.dry_run {
        if reporter.json {
            let report = build_report(
                &plan,
                mode,
                false,
                false,
                true,
                true,
                None,
                &planned_states,
                &[],
                None,
                None,
            );
            reporter.print_json(&report)?;
        } else {
            println!("Dry run: no changes were made.");
        }
        return Ok(0);
    }

    if plan.operations.is_empty() {
        let root = ensure_destination_root(&plan.destination_root)?;
        let mut extra_errors = Vec::new();
        let state_path = match save_plan_state(&plan, &root) {
            Ok(path) => Some(path),
            Err(error) => {
                let message = format!("{error:#}");
                reporter.warning(&message);
                extra_errors.push(PlanError {
                    path: STATE_FILE_NAME.to_string(),
                    message,
                });
                None
            }
        };
        let complete = extra_errors.is_empty();
        if reporter.json {
            let report = build_report(
                &plan,
                mode,
                true,
                false,
                false,
                complete,
                if complete {
                    None
                } else {
                    Some("state_save_failed")
                },
                &planned_states,
                &extra_errors,
                None,
                state_path.as_deref(),
            );
            reporter.print_json(&report)?;
        } else {
            reporter.blank();
            println!("Nothing to do. Destination is up to date.");
            if let Some(path) = &state_path {
                reporter.verbose(&format!("State saved to {}", path.display()));
            }
        }
        return Ok(if complete { 0 } else { 2 });
    }

    if reporter.json {
        print_preview_to_stderr(&plan);
    }
    if options.force {
        reporter.warning(
            "--force is enabled: objects of incompatible types may be replaced after confirmation.",
        );
        reporter.warning(
            "Replaced objects are backed up automatically; destination-only files are never deleted.",
        );
    }

    print_prompt_summary(&reporter, &plan);

    match ask_confirmation(&reporter, options, "Continue?")? {
        Some(true) => {}
        Some(false) => {
            if reporter.json {
                let report = build_report(
                    &plan,
                    mode,
                    false,
                    true,
                    false,
                    false,
                    Some("cancelled_by_user"),
                    &planned_states,
                    &[],
                    None,
                    None,
                );
                reporter.print_json(&report)?;
            } else {
                println!("Cancelled. No changes were made.");
            }
            return Ok(1);
        }
        None => {
            let reason = "confirmation required, but no interactive terminal is available; \
                          re-run with --yes to apply permitted operations";
            reporter.error(reason);
            if reporter.json {
                let report = build_report(
                    &plan,
                    mode,
                    false,
                    true,
                    false,
                    false,
                    Some("confirmation_unavailable"),
                    &planned_states,
                    &[],
                    None,
                    None,
                );
                reporter.print_json(&report)?;
            } else {
                println!("Cancelled. No changes were made.");
            }
            return Ok(1);
        }
    }

    let root = ensure_destination_root(&plan.destination_root)?;
    let mut backups = BackupSession::new(&root, plan.backup_base.as_deref())?;
    let progress = reporter.progress_bar(plan.operations.len() as u64, "Applying changes");
    let mut operation_states = vec![OpState::NotStarted; plan.operations.len()];
    let mut extra_errors: Vec<PlanError> = Vec::new();
    let mut stats = ApplyStats::default();

    for (index, operation) in plan.operations.iter().enumerate() {
        let result = apply_operation(&root, operation, &mut backups);
        if let Some(progress) = &progress {
            progress.inc(1);
        }
        match result {
            Ok(()) => {
                operation_states[index] = OpState::Applied;
                stats.record(operation);
            }
            Err(error) => {
                let message = format!("{error:#}");
                operation_states[index] = OpState::Failed;
                reporter.error(&format!("{}: {}", display_path(&operation.rel), message));
                extra_errors.push(PlanError {
                    path: display_path(&operation.rel),
                    message,
                });
                break;
            }
        }
    }
    if let Some(progress) = progress {
        progress.finish_and_clear();
    }

    let mut state_path = None;
    if extra_errors.is_empty() {
        match save_plan_state(&plan, &root) {
            Ok(path) => state_path = Some(path),
            Err(error) => {
                let message = format!("{error:#}");
                reporter.warning(&message);
                extra_errors.push(PlanError {
                    path: STATE_FILE_NAME.to_string(),
                    message,
                });
            }
        }
    }

    let complete = extra_errors.is_empty();
    if reporter.json {
        let report = build_report(
            &plan,
            mode,
            true,
            false,
            false,
            complete,
            if complete { None } else { Some("apply_failed") },
            &operation_states,
            &extra_errors,
            Some(&backups),
            state_path.as_deref(),
        );
        reporter.print_json(&report)?;
    } else {
        reporter.blank();
        if complete {
            println!("{}", style("Done.").green().bold());
        } else {
            println!(
                "{}",
                style("Stopped after an error. Some operations may have been applied.")
                    .red()
                    .bold()
            );
        }
        print_final_summary(&reporter, &stats, &backups, state_path.as_deref());
    }

    Ok(if complete { 0 } else { 2 })
}
