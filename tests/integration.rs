use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::Value;

static COUNTER: AtomicU64 = AtomicU64::new(0);

struct TestDir {
    path: PathBuf,
}

impl TestDir {
    fn new(name: &str) -> Self {
        let path = std::env::temp_dir().join(format!(
            "differ-it-{name}-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("create test directory");
        Self { path }
    }

    fn join(&self, relative: &str) -> PathBuf {
        self.path.join(relative)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn write(path: &Path, contents: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent directory");
    }
    fs::write(path, contents).expect("write test file");
}

fn differ() -> Command {
    Command::new(env!("CARGO_BIN_EXE_differ"))
}

fn json_stdout(output: &Output) -> Value {
    serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
        panic!(
            "invalid JSON output ({error})\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        )
    })
}

fn exit_code(output: &Output) -> i32 {
    output.status.code().expect("process has exit code")
}

fn import(source: &Path, destination: &Path, extra: &[&str]) -> Output {
    let mut command = differ();
    command
        .arg("import")
        .arg(source)
        .arg("--to")
        .arg(destination)
        .args(extra);
    command
        .stdin(Stdio::null())
        .output()
        .expect("run differ import")
}

fn sync(source: &Path, destination: &Path, extra: &[&str]) -> Output {
    let mut command = differ();
    command
        .arg("sync")
        .arg(source)
        .arg("--to")
        .arg(destination)
        .args(extra);
    command
        .stdin(Stdio::null())
        .output()
        .expect("run differ sync")
}

fn status(path: &Path, extra: &[&str]) -> Output {
    let mut command = differ();
    command.arg("status").arg(path).args(extra);
    command
        .stdin(Stdio::null())
        .output()
        .expect("run differ status")
}

fn compare(source: &Path, destination: &Path, extra: &[&str]) -> Output {
    let mut command = differ();
    command
        .arg("compare")
        .arg(source)
        .arg(destination)
        .args(extra);
    command
        .stdin(Stdio::null())
        .output()
        .expect("run differ compare")
}

fn collect_files(root: &Path, files: &mut Vec<PathBuf>) {
    if let Ok(entries) = fs::read_dir(root) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                collect_files(&path, files);
            } else {
                files.push(path);
            }
        }
    }
}

#[test]
fn import_cancels_without_confirmation() {
    let root = TestDir::new("cancel");
    let source = root.join("source");
    let destination = root.join("destination");
    write(&source.join("a.txt"), "hello");

    let output = import(&source, &destination, &[]);
    assert_eq!(exit_code(&output), 1, "{output:?}");
    assert!(!destination.join("a.txt").exists());
    assert!(!destination.join(".differ-state.json").exists());
}

#[test]
fn import_sync_and_status_roundtrip() {
    let root = TestDir::new("roundtrip");
    let source = root.join("source");
    let destination = root.join("destination");
    write(&source.join("a.txt"), "alpha\n");
    write(&source.join("nested/b.txt"), "beta\n");

    let output = import(&source, &destination, &["--yes"]);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(
        fs::read_to_string(destination.join("nested/b.txt")).unwrap(),
        "beta\n"
    );
    assert!(destination.join(".differ-state.json").exists());

    let output = status(&destination, &["--json"]);
    let report = json_stdout(&output);
    assert_eq!(exit_code(&output), 0);
    assert_eq!(report["state_found"], true);
    assert_eq!(report["summary"]["identical"], 2);

    write(&source.join("a.txt"), "alpha changed\n");
    let output = sync(&source, &destination, &["--yes"]);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(
        fs::read_to_string(destination.join("a.txt")).unwrap(),
        "alpha changed\n"
    );

    let output = compare(&source, &destination, &["--json"]);
    let report = json_stdout(&output);
    assert_eq!(exit_code(&output), 0);
    assert_eq!(report["has_differences"], false);
    assert_eq!(report["summary"]["identical"], 2);
}

#[test]
fn destination_only_files_are_never_deleted() {
    let root = TestDir::new("preserve");
    let source = root.join("source");
    let destination = root.join("destination");
    write(&source.join("a.txt"), "alpha\n");
    write(&destination.join("extra.txt"), "keep me\n");

    let output = sync(&source, &destination, &["--yes"]);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(
        fs::read_to_string(destination.join("extra.txt")).unwrap(),
        "keep me\n"
    );

    let output = status(&destination, &["--json"]);
    let report = json_stdout(&output);
    assert_eq!(report["summary"]["only_in_destination"], 1);
}

#[test]
fn import_folder_preserves_directory_name() {
    let root = TestDir::new("folder");
    let source = root.join("pack");
    let destination = root.join("destination");
    write(&source.join("a.txt"), "alpha\n");

    let output = import(&source, &destination, &["--yes", "--folder"]);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(
        fs::read_to_string(destination.join("pack/a.txt")).unwrap(),
        "alpha\n"
    );
}

#[test]
fn file_import_places_file_in_destination() {
    let root = TestDir::new("file-import");
    let source = root.join("lone.txt");
    let destination = root.join("destination");
    write(&source, "lone\n");

    let output = import(&source, &destination, &["--yes", "--folder"]);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(
        fs::read_to_string(destination.join("lone.txt")).unwrap(),
        "lone\n"
    );

    let output = status(&destination, &["--json"]);
    let report = json_stdout(&output);
    assert_eq!(report["summary"]["identical"], 1);
    assert_eq!(
        report["destination"],
        destination.join("lone.txt").display().to_string()
    );
}

#[test]
fn force_replaces_empty_directory_with_file_and_backs_it_up() {
    let root = TestDir::new("force-dir");
    let source = root.join("source");
    let destination = root.join("destination");
    let backup = root.join("backups");
    write(&source.join("node"), "new file\n");
    fs::create_dir_all(destination.join("node")).unwrap();

    let output = import(
        &source,
        &destination,
        &[
            "--yes",
            "--force",
            "--backup-dir",
            backup.to_str().unwrap(),
            "--json",
        ],
    );
    let report = json_stdout(&output);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(
        fs::read_to_string(destination.join("node")).unwrap(),
        "new file\n"
    );
    assert_eq!(report["backup_count"], 1);
    assert_eq!(report["operations"][0]["replaces"], "directory");
    assert!(backup.exists());
}

#[test]
fn backup_preserves_replaced_file() {
    let root = TestDir::new("backup-file");
    let source = root.join("source");
    let destination = root.join("destination");
    let backup = root.join("backups");
    write(&source.join("node"), "new contents\n");
    write(&destination.join("node"), "old contents\n");

    let output = import(
        &source,
        &destination,
        &["--yes", "--backup-dir", backup.to_str().unwrap(), "--json"],
    );
    let report = json_stdout(&output);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(
        fs::read_to_string(destination.join("node")).unwrap(),
        "new contents\n"
    );
    assert_eq!(report["backup_count"], 1);

    let mut files = Vec::new();
    collect_files(&backup, &mut files);
    assert_eq!(files.len(), 1);
    assert_eq!(fs::read_to_string(&files[0]).unwrap(), "old contents\n");
}

#[test]
fn force_refuses_non_empty_directory_replacement() {
    let root = TestDir::new("conflict");
    let source = root.join("source");
    let destination = root.join("destination");
    write(&source.join("node"), "file\n");
    write(&destination.join("node/child.txt"), "keep\n");

    let output = import(&source, &destination, &["--yes", "--force", "--json"]);
    let report = json_stdout(&output);
    assert_eq!(exit_code(&output), 2, "{output:?}");
    assert_eq!(report["summary"]["conflicts"], 1);
    assert_eq!(
        fs::read_to_string(destination.join("node/child.txt")).unwrap(),
        "keep\n"
    );
    assert!(!destination.join(".differ-state.json").exists());
}

#[test]
fn dry_run_does_not_create_destination() {
    let root = TestDir::new("dry-run");
    let source = root.join("source");
    let destination = root.join("destination");
    write(&source.join("a.txt"), "alpha\n");

    let output = import(&source, &destination, &["--yes", "--dry-run", "--json"]);
    let report = json_stdout(&output);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(report["dry_run"], true);
    assert_eq!(report["applied"], false);
    assert!(!destination.exists());
}

#[test]
fn compare_json_reports_all_statuses() {
    let root = TestDir::new("compare");
    let source = root.join("source");
    let destination = root.join("destination");
    write(&source.join("same.txt"), "same\n");
    write(&destination.join("same.txt"), "same\n");
    write(&source.join("changed.txt"), "new\n");
    write(&destination.join("changed.txt"), "old\n");
    write(&source.join("new.txt"), "new file\n");
    write(&destination.join("extra.txt"), "extra\n");

    let output = compare(&source, &destination, &["--json"]);
    let report = json_stdout(&output);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(report["has_differences"], true);
    assert_eq!(report["summary"]["identical"], 1);
    assert_eq!(report["summary"]["modified"], 1);
    assert_eq!(report["summary"]["new"], 1);
    assert_eq!(report["summary"]["only_in_destination"], 1);
}

#[test]
fn status_reports_type_changes_without_descendants() {
    let root = TestDir::new("type-change");
    let source = root.join("source");
    let destination = root.join("destination");
    write(&source.join("f"), "file\n");
    write(&destination.join("f/child.txt"), "hidden\n");

    let output = status(
        &destination,
        &["--source", source.to_str().unwrap(), "--json"],
    );
    let report = json_stdout(&output);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert_eq!(report["summary"]["type_changed"], 1);
    let entries = report["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["path"], "f");
}

#[test]
fn diff_outputs_text_changes() {
    let root = TestDir::new("diff");
    let old = root.join("old.txt");
    let new = root.join("new.txt");
    write(&old, "old line\n");
    write(&new, "new line\n");

    let mut command = differ();
    let output = command
        .arg("diff")
        .arg(&old)
        .arg(&new)
        .stdin(Stdio::null())
        .output()
        .expect("run differ diff");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert!(stdout.contains("-old line"), "{stdout}");
    assert!(stdout.contains("+new line"), "{stdout}");
}

#[test]
fn status_without_state_or_source_reports_missing_state() {
    let root = TestDir::new("no-state");
    let output = status(&root.path, &["--json"]);
    let report = json_stdout(&output);
    assert_eq!(exit_code(&output), 1, "{output:?}");
    assert_eq!(report["state_found"], false);
    assert_eq!(report["command"], "status");
}

#[test]
fn destination_inside_source_is_rejected() {
    let root = TestDir::new("inside");
    let source = root.join("source");
    write(&source.join("a.txt"), "alpha\n");
    let destination = source.join("nested/destination");

    let output = import(&source, &destination, &["--yes", "--json"]);
    assert_eq!(exit_code(&output), 2, "{output:?}");
    assert!(!destination.exists());
}

#[test]
fn ignore_patterns_skip_matching_files() {
    let root = TestDir::new("ignore");
    let source = root.join("source");
    let destination = root.join("destination");
    write(&source.join("keep.txt"), "keep\n");
    write(&source.join("skip.tmp"), "skip\n");

    let output = import(&source, &destination, &["--yes", "--ignore", "*.tmp"]);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    assert!(destination.join("keep.txt").exists());
    assert!(!destination.join("skip.tmp").exists());
}

#[cfg(unix)]
#[test]
fn symlink_import_preserves_link() {
    use std::os::unix::fs::symlink;

    let root = TestDir::new("symlink");
    let source = root.join("source");
    let destination = root.join("destination");
    write(&source.join("target.txt"), "target\n");
    symlink("target.txt", source.join("link")).unwrap();

    let output = import(&source, &destination, &["--yes"]);
    assert_eq!(exit_code(&output), 0, "{output:?}");
    let metadata = fs::symlink_metadata(destination.join("link")).unwrap();
    assert!(metadata.file_type().is_symlink());
    assert_eq!(
        fs::read_link(destination.join("link")).unwrap(),
        PathBuf::from("target.txt")
    );
    assert_eq!(
        fs::read_to_string(destination.join("target.txt")).unwrap(),
        "target\n"
    );
}
