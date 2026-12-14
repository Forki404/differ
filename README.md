# differ

`differ` is a safety-first command-line utility for comparing, importing and
synchronizing files and directories. It is a plain CLI program: there is no TUI
and no GUI.

The main rule is simple: **differ never deletes destination files on its own**.
It also never removes destination-only files during synchronization. Every
replacement is shown in a preview and requires explicit confirmation.

## Features

- `compare` — show file and directory differences without modifying anything.
- `diff` — print unified text diffs, with binary-file detection and directory
  support.
- `import` — copy a file or directory into a destination directory.
- `sync` — update a destination directory from a source directory.
- `status` — inspect changes using state saved by the last `import`/`sync`, or
  an explicit source path.
- Lazy backups of replaced objects.
- `--dry-run`, `--json`, `--quiet`, `--verbose`, color control and ignore
  patterns.
- Atomic file writes and protection against symlink path escapes.
- Deterministic, sorted output of scanned entries and planned operations.

## Safety model

- Destination-only files are always preserved.
- Import and synchronization never delete files.
- Replacing an existing file, symlink or empty directory requires confirmation.
  The default answer is **No**.
- A non-empty destination directory is never replaced. differ reports a
  conflict instead.
- `--force` allows replacement across incompatible object types, but only when
  the destination object is a file, a symlink or an **empty** directory. Forced
  replacements are backed up automatically and still require confirmation
  unless `--yes` is supplied.
- `--yes` confirms permitted operations automatically. It does not enable
  deletion and does not override conflicts.
- Confirmations require both stdin and stderr to be terminals. Without an
  interactive terminal differ cancels instead of waiting forever, unless
  `--yes` was supplied.
- The destination directory must not be inside the source directory for
  directory imports/synchronizations.
- Writes use a temporary file in the target directory, followed by an atomic
  rename. Existing symlinked path components in the destination are refused.
- Scan problems are reported and abort an import/sync before any changes are
  made, so an unreadable source cannot silently produce an incomplete result.

## Installation

Rust 1.88 or newer is required.

```sh
cargo build --release
# binary: target/release/differ
```

Or install into Cargo's binary directory:

```sh
cargo install --path .
```

## Usage

```text
differ [GLOBAL OPTIONS] <COMMAND>

Commands:
  compare  Compare two files or directories
  diff     Show detailed content differences
  import   Import files or directories into a destination directory
  sync     Synchronize a directory into a destination without deleting anything
  status   Show changes using saved state or an explicit source
```

### Compare

```sh
differ compare ./project ./backup
differ compare old.txt new.txt
differ compare --json ./a ./b
differ compare --no-recursive --ignore '*.tmp' ./a ./b
```

Directory comparison reports these statuses:

| Status | Meaning |
| --- | --- |
| `NEW` | Present in the source, missing in the destination |
| `MODIFIED` | Present in both, content differs |
| `IDENTICAL` | Present in both with identical content or symlink target |
| `ONLY IN DESTINATION` | Present only in the destination |
| `TYPE CHANGED` | Sources and destination have different object types |

Directories are structural entries. Descendants of a type-changed directory are
suppressed to avoid misleading output. Special files such as sockets and device
nodes are not followed; they are reported and skipped.

### Diff

```sh
differ diff old.txt new.txt
differ diff --json ./old-directory ./new-directory
```

Text files are compared with `similar` and printed as unified diffs. A file is
treated as binary when the first 8192 bytes contain a NUL byte or are not valid
UTF-8. Binary files are reported without content. Directory diffs include new,
deleted and modified text files, plus notes for symlinks and type changes.

### Import

```sh
differ import ./notes.txt --to ./backup
differ import ./project --to ./backup
differ import ./project --to ./backup --folder
```

- A file is copied to `<destination>/<file-name>`. `--folder` is ignored for
  file sources.
- A directory without `--folder` copies its **contents** into the destination.
- A directory with `--folder` copies it as `<destination>/<source-directory>/`.
- The destination directory is created if it does not exist.

### Synchronize

```sh
differ sync ./source --to ./destination
differ sync ./source --to ./destination --dry-run
differ sync ./source --to ./destination --backup --yes
```

`sync` requires a directory source. It creates new entries and updates changed
ones. Entries that exist only in the destination are preserved and reported as
`ONLY IN DESTINATION`.

### Status

After a successful `import` or `sync`, differ writes `.differ-state.json` into
the destination root. `status` uses it to remember where the data came from:

```sh
differ status ./backup
differ status ./backup --json
differ status ./project --source ./source
```

Without saved state and without `--source`, `status` explains how to provide a
source and exits with code 1.

## Global options

| Option | Description |
| --- | --- |
| `--dry-run` | Show the plan; do not create, replace or write state |
| `--backup` | Back up replaced objects |
| `--backup-dir <DIR>` | Custom backup directory; implies `--backup` |
| `--recursive` | Traverse recursively (default) |
| `--no-recursive` | Scan and transfer only the top level |
| `--ignore <GLOB>` | Ignore matching paths; repeatable and comma-separated |
| `--verbose` | Show extra details, including sizes in the preview |
| `--force` | Allow safe replacements of incompatible types; still confirmed |
| `--json` | Write one structured JSON document to stdout |
| `--no-color` | Disable colors |
| `--quiet` | Minimal output; safety previews and prompts remain visible |
| `--yes` | Confirm permitted operations automatically |

### Ignore patterns

Patterns use glob syntax: `*`, `?`, `**`, character classes such as `[0-9]`, and
a trailing `/` for directories. Patterns containing `/` are anchored to the
scanned root. Patterns without `/` match a path component anywhere. Backslashes
are normalized to `/`.

```sh
differ sync ./src --to ./dst --ignore '*.tmp,logs/**,node_modules'
```

The reserved names `.differ-state.json` and `.differ-tmp-*` are never scanned or
transferred.

## Exit codes

| Code | Meaning |
| --- | --- |
| `0` | Success, or a read-only command completed |
| `1` | Cancelled by the user, or confirmation is unavailable |
| `2` | Error/conflict, or the operation stopped after an error |

`--dry-run` returns 0 when the plan is valid, even if changes would be needed.
Conflicts return 2 and leave the destination untouched.

## Backups

Backups are lazy: no backup directory is created unless an object is actually
replaced. The default locations are:

- `$XDG_STATE_HOME/differ/backups`
- Windows: `%LOCALAPPDATA%\differ\backups`
- `$HOME/.local/state/differ/backups`
- the system temporary directory as a last resort

Each run gets its own session directory. If the default backup location is
inside the source or destination, differ falls back to a temporary location and
prints a notice. A custom `--backup-dir` must be outside both the source and the
destination. Backups preserve relative paths and are never silently
overwritten.

## JSON output

`--json` writes pretty-printed JSON to stdout. Human previews and prompts are
written to stderr, so stdout remains machine-readable. Commands that do not
modify data include `entries`, `summary`, `warnings`, `errors` and command-
specific fields. Import/sync reports include:

```json
{
  "command": "import",
  "applied": true,
  "dry_run": false,
  "cancelled": false,
  "complete": true,
  "operations": [],
  "summary": {},
  "backups_enabled": false,
  "backup_root": null,
  "backup_count": 0,
  "state_path": "/path/to/destination/.differ-state.json",
  "state_saved": true,
  "conflicts": [],
  "errors": []
}
```

When nothing is changed because of a conflict, cancellation or error, `applied`
is `false` and `reason` explains why.

## Examples

```sh
# Preview an import, then apply it non-interactively
differ import ./photos --to /mnt/backup/photos --dry-run
differ import ./photos --to /mnt/backup/photos --yes

# Update the destination, preserving extra files and backing up replacements
differ sync ./photos --to /mnt/backup/photos --backup --yes

# Inspect what changed since the last import
differ status /mnt/backup/photos

# Compare two trees and print a JSON report
differ compare --json ./photos /mnt/backup/photos

# Show a unified diff between two files
differ diff ./old/config.toml ./new/config.toml
```

## Development

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

The test suite contains unit tests for scanning, hashing, comparison, safety,
backups, patterns, diffing and reporting, plus integration tests that execute
the compiled binary.

## Limitations

- Only regular files, directories and symlinks are transferred. Special files
  are skipped with a diagnostic.
- Symbolic links are copied as links, not followed.
- Permissions are preserved for copied files where the platform supports it.
- No delete operation exists by design.
- There is no graphical or terminal user interface.

## License

MIT. See [LICENSE](LICENSE).
