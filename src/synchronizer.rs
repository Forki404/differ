use std::path::Path;

use anyhow::Result;

use crate::config::RuntimeOptions;
use crate::plan::TransferMode;
use crate::transfer;

pub fn run(source: &Path, destination: &Path, options: &RuntimeOptions) -> Result<i32> {
    transfer::run(TransferMode::Sync, source, destination, false, options)
}
