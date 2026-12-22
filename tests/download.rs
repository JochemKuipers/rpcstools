use std::fs;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::process::Command;
use std::thread;

use tempfile::TempDir;

const PKG_BODY: &[u8] = b"rpcstools fixture pkg";
const PKG_SHA1: &str = "4733e9ed5764c2be8cffa656d9697d7886def5d8";
const PKG_SIZE: usize = 53;

fn rpcstools() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rpcstools"))
}

fn fixture_pkg() -> Vec<u8> {
    let mut pkg = PKG_BODY.to_vec();
    pkg.extend_from_slice(&[0u8; 32]);
    pkg
}

fn serve_pkg() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let pkg = fixture_pkg();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut buf = [0u8; 1024];
            let _ = stream.read(&mut buf);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                pkg.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(&pkg);
        }
    });
    port
}

fn fake_library(installed: Option<&str>) -> (TempDir, std::path::PathBuf, std::path::PathBuf) {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("rpcs3");
    fs::create_dir_all(root.join("dev_hdd0").join("game")).unwrap();
    fs::create_dir_all(root.join("dev_flash").join("data").join("cert")).unwrap();
    fs::write(
        root.join("games.yml"),
        "BLES01396: \"/roms/Dark Souls.iso\"\n",
    )
    .unwrap();
    if let Some(app_ver) = installed {
        let game = root.join("dev_hdd0").join("game").join("BLES01396");
        fs::create_dir_all(&game).unwrap();
        fs::write(game.join("PARAM.SFO"), encode_sfo("BLES01396", app_ver)).unwrap();
    }
    let index = tmp.path().join("index");
    fs::create_dir_all(&index).unwrap();
    (tmp, root, index)
}

fn write_index(index: &std::path::Path, url: &str) {
    fs::write(
        index.join("BLES01396-ver.xml"),
        format!(
            r#"<?xml version='1.0' encoding='UTF-8'?>
<titlepatch titleid="BLES01396"><tag name="BLES01396_T5"><package version="01.09" size="{PKG_SIZE}" sha1sum="{PKG_SHA1}" url="{url}"/></tag></titlepatch>"#
        ),
    )
    .unwrap();
}

fn encode_sfo(title_id: &str, app_ver: &str) -> Vec<u8> {
    let entries = [("TITLE_ID", title_id), ("APP_VER", app_ver)];
    let mut keys = Vec::new();
    let mut key_offsets = Vec::new();
    for (key, _) in entries {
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
    for (_, value) in entries {
        data_offsets.push(data.len() as u32);
        data.extend_from_slice(value.as_bytes());
        data.push(0);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"\0PSF");
    out.extend_from_slice(&0x0000_0101u32.to_le_bytes());
    out.extend_from_slice(&(key_table_start as u32).to_le_bytes());
    out.extend_from_slice(&(data_table_start as u32).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for (i, (_, value)) in entries.iter().enumerate() {
        let len = (value.len() + 1) as u32;
        out.extend_from_slice(&key_offsets[i].to_le_bytes());
        out.extend_from_slice(&0x0204u16.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(&data_offsets[i].to_le_bytes());
    }
    out.extend_from_slice(&keys);
    out.extend_from_slice(&data);
    out
}

#[test]
fn update_saves_downloaded_pkg_to_output_folder() {
    let port = serve_pkg();
    let (tmp, root, index) = fake_library(None);
    write_index(&index, &format!("http://127.0.0.1:{port}/patch.pkg"));
    let output = tmp.path().join("saved-updates");

    let result = rpcstools()
        .env("RPCSTOOLS_INDEX_DIR", &index)
        .args([
            "update",
            "--rpcs3-dir",
            root.to_str().unwrap(),
            "--download-only",
            "--output",
            output.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(
        result.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let saved = output.join("BLES01396").join("patch.pkg");
    assert_eq!(fs::read(&saved).unwrap(), fixture_pkg());
}

#[test]
fn download_fetches_all_packages_even_when_game_is_current() {
    let port = serve_pkg();
    let (tmp, root, index) = fake_library(Some("01.09"));
    write_index(&index, &format!("http://127.0.0.1:{port}/patch.pkg"));
    let output = tmp.path().join("all-updates");

    let update = rpcstools()
        .env("RPCSTOOLS_INDEX_DIR", &index)
        .args(["update", "--rpcs3-dir", root.to_str().unwrap(), "--dry-run"])
        .output()
        .unwrap();
    assert!(update.status.success());
    assert!(String::from_utf8_lossy(&update.stdout).contains("BLES01396: no updates needed"));

    let result = rpcstools()
        .env("RPCSTOOLS_INDEX_DIR", &index)
        .args([
            "download",
            "--rpcs3-dir",
            root.to_str().unwrap(),
            "--output",
            output.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(
        result.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let saved = output.join("BLES01396").join("patch.pkg");
    assert_eq!(fs::read(&saved).unwrap(), fixture_pkg());
}

#[test]
fn update_uses_local_pkg_from_input_folder() {
    let (tmp, root, index) = fake_library(None);
    write_index(&index, "http://127.0.0.1:1/patch.pkg");
    let input = tmp.path().join("cached-updates");
    let cached = input.join("BLES01396").join("patch.pkg");
    fs::create_dir_all(cached.parent().unwrap()).unwrap();
    fs::write(&cached, fixture_pkg()).unwrap();

    let result = rpcstools()
        .env("RPCSTOOLS_INDEX_DIR", &index)
        .args([
            "update",
            "--rpcs3-dir",
            root.to_str().unwrap(),
            "--download-only",
            "--input",
            input.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(
        result.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(cached.is_file());
    assert!(
        !root
            .join("game_updates")
            .join("BLES01396")
            .join("patch.pkg")
            .exists()
    );
}

#[test]
fn update_downloads_missing_input_pkg_to_output_folder() {
    let port = serve_pkg();
    let (tmp, root, index) = fake_library(None);
    write_index(&index, &format!("http://127.0.0.1:{port}/patch.pkg"));
    let input = tmp.path().join("cached-updates");
    fs::create_dir_all(&input).unwrap();
    let output_dir = tmp.path().join("saved-updates");

    let result = rpcstools()
        .env("RPCSTOOLS_INDEX_DIR", &index)
        .args([
            "update",
            "--rpcs3-dir",
            root.to_str().unwrap(),
            "--download-only",
            "--input",
            input.to_str().unwrap(),
            "--output",
            output_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();

    assert!(
        result.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    let saved = output_dir.join("BLES01396").join("patch.pkg");
    assert_eq!(fs::read(&saved).unwrap(), fixture_pkg());
}
