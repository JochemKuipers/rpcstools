use std::fs;
use std::process::Command;

use tempfile::TempDir;

fn rpcstools() -> Command {
    Command::new(env!("CARGO_BIN_EXE_rpcstools"))
}

#[test]
fn dry_run_prints_planned_titles_without_network() {
    let tmp = TempDir::new().unwrap();
    let root = tmp.path().join("rpcs3");
    fs::create_dir_all(root.join("dev_hdd0").join("game")).unwrap();
    fs::create_dir_all(root.join("dev_flash").join("data").join("cert")).unwrap();
    fs::write(
        root.join("games.yml"),
        "BLES01396: \"/roms/Dark Souls.iso\"\n",
    )
    .unwrap();

    let index = tmp.path().join("index");
    fs::create_dir_all(&index).unwrap();
    fs::write(
        index.join("BLES01396-ver.xml"),
        r#"<?xml version='1.0' encoding='UTF-8'?>
<titlepatch titleid="BLES01396"><tag name="BLES01396_T5"><package version="01.09" size="10" sha1sum="00" url="http://example.invalid/patch.pkg"/></tag></titlepatch>"#,
    )
    .unwrap();

    let output = rpcstools()
        .env("RPCSTOOLS_INDEX_DIR", &index)
        .args([
            "update",
            "--rpcs3-dir",
            root.to_str().unwrap(),
            "--title",
            "BLES01396",
            "--dry-run",
        ])
        .output()
        .unwrap();

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("BLES01396"));
    assert!(stdout.contains("01.09"));
}
