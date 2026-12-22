use std::path::PathBuf;

use anyhow::{Result, bail};

#[derive(Debug)]
pub struct UpdateRequest {
    pub rpcs3_dir: Option<PathBuf>,
    pub rpcs3_bin: Option<PathBuf>,
    pub title: Option<String>,
    pub download_only: bool,
    pub dry_run: bool,
}

pub fn run_update(_request: UpdateRequest) -> Result<()> {
    bail!("update is not implemented yet")
}
