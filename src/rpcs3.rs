use std::path::Path;

use anyhow::{Result, bail};

pub fn list_games(_rpcs3_dir: Option<&Path>) -> Result<()> {
    bail!("game discovery is not implemented yet")
}
