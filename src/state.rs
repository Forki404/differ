use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::scanner::STATE_FILE_NAME;

pub const STATE_VERSION: u32 = 1;

/// State written after a successful import/sync. It records where the data
/// came from so that `differ status` can show meaningful changes later.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedState {
    pub version: u32,
    pub command: String,
    pub source: PathBuf,
    pub destination: PathBuf,
    pub compare_source: PathBuf,
    pub compare_destination: PathBuf,
    pub folder: bool,
    pub saved_at_unix: u64,
}

pub fn state_path(destination_root: &Path) -> PathBuf {
    destination_root.join(STATE_FILE_NAME)
}

pub fn load(destination_root: &Path) -> Result<Option<SavedState>> {
    let path = state_path(destination_root);
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(error)
                .with_context(|| format!("cannot read saved state {}", path.display()));
        }
    };
    let state: SavedState = serde_json::from_slice(&bytes)
        .with_context(|| format!("cannot parse saved state {}", path.display()))?;
    if state.version != STATE_VERSION {
        bail!(
            "unsupported saved state version {} in {} (expected {})",
            state.version,
            path.display(),
            STATE_VERSION
        );
    }
    Ok(Some(state))
}

pub fn save(destination_root: &Path, state: &SavedState) -> Result<PathBuf> {
    let path = state_path(destination_root);
    let bytes = serde_json::to_vec_pretty(state)?;
    crate::safety::atomic_write_bytes(&path, &bytes)
        .with_context(|| format!("cannot save state to {}", path.display()))?;
    Ok(path)
}

pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}
