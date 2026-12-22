use anyhow::{Result, bail};

/// Read-only PARAM.SFO fields used to identify a game and its installed version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SfoInfo {
    pub title_id: Option<String>,
    pub app_ver: Option<String>,
    pub title: Option<String>,
}

pub fn parse_sfo(_bytes: &[u8]) -> Result<SfoInfo> {
    bail!("PARAM.SFO parser is not implemented yet")
}
