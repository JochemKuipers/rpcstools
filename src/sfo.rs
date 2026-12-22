use std::fs;
use std::path::Path;

use anyhow::{Context, Result, ensure};

const MAGIC: &[u8; 4] = b"\0PSF";
const FMT_UTF8_SPECIAL: u16 = 0x0004;
const FMT_UTF8: u16 = 0x0204;
const FMT_INT32: u16 = 0x0404;

/// Read-only PARAM.SFO fields used to identify a game and its installed version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SfoInfo {
    pub title_id: Option<String>,
    pub app_ver: Option<String>,
    pub title: Option<String>,
}

pub fn parse_sfo_file(path: &Path) -> Result<SfoInfo> {
    let bytes = fs::read(path).with_context(|| format!("failed to read {}", path.display()))?;
    parse_sfo(&bytes).with_context(|| format!("failed to parse {}", path.display()))
}

pub fn parse_sfo(bytes: &[u8]) -> Result<SfoInfo> {
    ensure!(bytes.len() >= 20, "PARAM.SFO is truncated");
    ensure!(&bytes[..4] == MAGIC, "PARAM.SFO magic is invalid");

    let key_table_start = read_u32(bytes, 8)? as usize;
    let data_table_start = read_u32(bytes, 12)? as usize;
    let entry_count = read_u32(bytes, 16)? as usize;
    let index_end = 20 + entry_count * 16;
    ensure!(
        bytes.len() >= index_end,
        "PARAM.SFO index table is truncated"
    );
    ensure!(
        key_table_start <= bytes.len() && data_table_start <= bytes.len(),
        "PARAM.SFO tables are out of range"
    );

    let mut title_id = None;
    let mut app_ver = None;
    let mut title = None;

    for i in 0..entry_count {
        let base = 20 + i * 16;
        let key_offset = read_u16(bytes, base)? as usize;
        let data_fmt = read_u16(bytes, base + 2)?;
        let data_len = read_u32(bytes, base + 4)? as usize;
        let data_offset = read_u32(bytes, base + 12)? as usize;

        let key = read_cstr(bytes, key_table_start + key_offset)?;
        let value_start = data_table_start + data_offset;
        let value_end = value_start
            .checked_add(data_len)
            .filter(|end| *end <= bytes.len())
            .context("PARAM.SFO value is out of range")?;
        let raw = &bytes[value_start..value_end];

        let value = match data_fmt {
            FMT_UTF8 | FMT_UTF8_SPECIAL => Some(decode_utf8(raw)),
            FMT_INT32 => None,
            _ => None,
        };

        match key.as_str() {
            "TITLE_ID" => title_id = value,
            "APP_VER" => app_ver = value,
            "TITLE" => title = value,
            _ => {}
        }
    }

    Ok(SfoInfo {
        title_id,
        app_ver,
        title,
    })
}

fn read_u16(bytes: &[u8], offset: usize) -> Result<u16> {
    let slice = bytes
        .get(offset..offset + 2)
        .context("PARAM.SFO is truncated")?;
    Ok(u16::from_le_bytes([slice[0], slice[1]]))
}

fn read_u32(bytes: &[u8], offset: usize) -> Result<u32> {
    let slice = bytes
        .get(offset..offset + 4)
        .context("PARAM.SFO is truncated")?;
    Ok(u32::from_le_bytes([slice[0], slice[1], slice[2], slice[3]]))
}

fn read_cstr(bytes: &[u8], offset: usize) -> Result<String> {
    ensure!(offset < bytes.len(), "PARAM.SFO key is out of range");
    let end = bytes[offset..]
        .iter()
        .position(|b| *b == 0)
        .map(|pos| offset + pos)
        .unwrap_or(bytes.len());
    String::from_utf8(bytes[offset..end].to_vec()).context("PARAM.SFO key is not UTF-8")
}

fn decode_utf8(raw: &[u8]) -> String {
    let end = raw.iter().position(|b| *b == 0).unwrap_or(raw.len());
    String::from_utf8_lossy(&raw[..end]).into_owned()
}

pub fn title_id_from_game_dir(game_dir: &Path) -> Result<Option<String>> {
    for candidate in [
        game_dir.join("PARAM.SFO"),
        game_dir.join("PS3_GAME").join("PARAM.SFO"),
    ] {
        if candidate.is_file() {
            return Ok(parse_sfo_file(&candidate)?.title_id);
        }
    }
    Ok(None)
}

#[cfg(test)]
pub(crate) mod tests_support {
    pub fn encode(title_id: &str, app_ver: &str, title: &str) -> Vec<u8> {
        encode_entries(&[
            ("TITLE_ID", title_id),
            ("APP_VER", app_ver),
            ("TITLE", title),
        ])
    }

    fn encode_entries(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut keys = Vec::new();
        let mut key_offsets = Vec::new();
        let mut values = Vec::new();
        for (key, value) in entries {
            key_offsets.push(keys.len() as u16);
            keys.extend_from_slice(key.as_bytes());
            keys.push(0);
            let mut data = value.as_bytes().to_vec();
            data.push(0);
            values.push(data);
        }

        let key_table_start = 20 + entries.len() * 16;
        let data_table_start = key_table_start + keys.len();
        let mut data_offsets = Vec::new();
        let mut data = Vec::new();
        for value in &values {
            data_offsets.push(data.len() as u32);
            data.extend_from_slice(value);
        }

        let mut out = Vec::new();
        out.extend_from_slice(b"\0PSF");
        out.extend_from_slice(&0x0000_0101u32.to_le_bytes());
        out.extend_from_slice(&(key_table_start as u32).to_le_bytes());
        out.extend_from_slice(&(data_table_start as u32).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        for (i, value) in values.iter().enumerate() {
            out.extend_from_slice(&key_offsets[i].to_le_bytes());
            out.extend_from_slice(&0x0204u16.to_le_bytes());
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(&data_offsets[i].to_le_bytes());
        }
        out.extend_from_slice(&keys);
        out.extend_from_slice(&data);
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf8_entry(key: &str, value: &str) -> (String, u16, Vec<u8>) {
        let mut data = value.as_bytes().to_vec();
        data.push(0);
        (key.to_string(), 0x0204, data)
    }

    fn build_sfo(entries: &[(String, u16, Vec<u8>)]) -> Vec<u8> {
        let mut keys = Vec::new();
        let mut key_offsets = Vec::new();
        for (key, _, _) in entries {
            key_offsets.push(keys.len() as u16);
            keys.extend_from_slice(key.as_bytes());
            keys.push(0);
        }

        let header_len = 20;
        let index_len = entries.len() * 16;
        let key_table_start = header_len + index_len;
        let data_table_start = key_table_start + keys.len();

        let mut data = Vec::new();
        let mut data_offsets = Vec::new();
        for (_, _, value) in entries {
            data_offsets.push(data.len() as u32);
            data.extend_from_slice(value);
        }

        let mut out = Vec::new();
        out.extend_from_slice(b"\0PSF");
        out.extend_from_slice(&0x0000_0101u32.to_le_bytes());
        out.extend_from_slice(&(key_table_start as u32).to_le_bytes());
        out.extend_from_slice(&(data_table_start as u32).to_le_bytes());
        out.extend_from_slice(&(entries.len() as u32).to_le_bytes());

        for (i, (_, fmt, value)) in entries.iter().enumerate() {
            out.extend_from_slice(&key_offsets[i].to_le_bytes());
            out.extend_from_slice(&fmt.to_le_bytes());
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(&(value.len() as u32).to_le_bytes());
            out.extend_from_slice(&data_offsets[i].to_le_bytes());
        }

        out.extend_from_slice(&keys);
        out.extend_from_slice(&data);
        out
    }

    #[test]
    fn parse_sfo_reads_title_id_and_app_ver() {
        let bytes = build_sfo(&[
            utf8_entry("TITLE_ID", "BCES00511"),
            utf8_entry("APP_VER", "01.20"),
            utf8_entry("TITLE", "Ratchet & Clank: A Crack In Time"),
        ]);

        let info = parse_sfo(&bytes).expect("fixture SFO should parse");
        assert_eq!(info.title_id.as_deref(), Some("BCES00511"));
        assert_eq!(info.app_ver.as_deref(), Some("01.20"));
        assert_eq!(
            info.title.as_deref(),
            Some("Ratchet & Clank: A Crack In Time")
        );
    }

    #[test]
    fn parse_sfo_rejects_bad_magic() {
        let err = parse_sfo(b"not-an-sfo-file-pad!!").unwrap_err();
        assert!(err.to_string().contains("magic"));
    }
}
