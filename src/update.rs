use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use indicatif::{ProgressBar, ProgressStyle};
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::blocking::Client;
use sha1::{Digest, Sha1};

use crate::rpcs3::{Rpcs3Layout, discover_games, firmware_cert_path, locate_rpcs3};
use crate::sony::fetch_https;

const PKG_DIGEST_TRAILER: usize = 0x20;
const UPDATE_INDEX_URL: &str = "https://a0.ww.np.dl.playstation.net/tpl/np/{title}/{title}-ver.xml";

#[derive(Debug)]
pub struct UpdateRequest {
    pub rpcs3_dir: Option<PathBuf>,
    pub rpcs3_bin: Option<PathBuf>,
    pub title: Option<String>,
    pub download_only: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePackage {
    pub version: String,
    pub size: u64,
    pub sha1sum: String,
    pub url: String,
}

pub fn run_update(request: UpdateRequest) -> Result<()> {
    let layout = locate_rpcs3(request.rpcs3_dir.as_deref())?;
    let mut games = discover_games(&layout)?;
    if let Some(title) = &request.title {
        let title = title.to_ascii_uppercase();
        games.retain(|game| game.title_id == title);
        ensure!(
            !games.is_empty(),
            "title {title} was not found in this RPCS3 library"
        );
    }

    let client = http_client()?;
    if !(request.dry_run && std::env::var_os("RPCSTOOLS_INDEX_DIR").is_some()) {
        ensure_firmware_cert(&layout)?;
    }

    let download_root = layout.config_dir.join("game_updates");
    let rpcs3_bin = if request.dry_run || request.download_only {
        None
    } else {
        Some(find_rpcs3_bin(request.rpcs3_bin.as_deref(), &layout)?)
    };

    for game in games {
        let xml = fetch_index(&layout, &game.title_id)?;
        let packages = parse_titlepatch(&xml)
            .with_context(|| format!("failed to parse update index for {}", game.title_id))?;
        let planned = packages_to_install(&packages, game.installed_version.as_deref());
        if planned.is_empty() {
            println!("{}: no updates needed", game.title_id);
            continue;
        }

        println!("{}: {} package(s) to apply", game.title_id, planned.len());
        for pkg in &planned {
            println!("  {}  {} bytes", pkg.version, pkg.size);
        }

        if request.dry_run {
            continue;
        }

        let title_dir = download_root.join(&game.title_id);
        fs::create_dir_all(&title_dir)
            .with_context(|| format!("failed to create {}", title_dir.display()))?;

        for pkg in planned {
            let dest = title_dir.join(pkg_filename(&pkg.url)?);
            if !local_pkg_valid(&dest, &pkg)? {
                download_pkg(&client, &pkg, &dest)?;
            } else {
                println!("  already downloaded {}", dest.display());
            }

            if let Some(bin) = &rpcs3_bin {
                install_pkg(bin, &dest)?;
            }
        }
    }

    Ok(())
}

pub fn parse_titlepatch(xml: &str) -> Result<Vec<UpdatePackage>> {
    let trimmed = xml.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let mut reader = Reader::from_str(trimmed);
    reader.config_mut().trim_text(true);
    let mut packages = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Empty(tag)) | Ok(Event::Start(tag)) if tag.name().as_ref() == b"package" => {
                packages.push(package_from_attrs(&tag)?);
            }
            Ok(Event::Eof) => break,
            Ok(_) => {}
            Err(err) => bail!("failed to parse titlepatch XML: {err}"),
        }
    }

    Ok(packages)
}

fn package_from_attrs(tag: &quick_xml::events::BytesStart<'_>) -> Result<UpdatePackage> {
    let mut version = None;
    let mut size = None;
    let mut sha1sum = None;
    let mut url = None;

    for attr in tag.attributes() {
        let attr = attr.context("invalid package attribute")?;
        let key = attr.key.as_ref();
        let value = attr
            .unescape_value()
            .context("invalid package attribute value")?
            .into_owned();
        match key {
            b"version" => version = Some(value),
            b"size" => {
                size = Some(
                    value
                        .parse::<u64>()
                        .context("package size is not an integer")?,
                )
            }
            b"sha1sum" => sha1sum = Some(value),
            b"url" => url = Some(value),
            _ => {}
        }
    }

    Ok(UpdatePackage {
        version: version.context("package is missing version")?,
        size: size.context("package is missing size")?,
        sha1sum: sha1sum.context("package is missing sha1sum")?,
        url: url.context("package is missing url")?,
    })
}

pub fn packages_to_install(
    packages: &[UpdatePackage],
    installed_version: Option<&str>,
) -> Vec<UpdatePackage> {
    packages
        .iter()
        .filter(|pkg| match installed_version {
            Some(installed) => version_gt(&pkg.version, installed),
            None => true,
        })
        .cloned()
        .collect()
}

pub fn pkg_digest(bytes: &[u8]) -> Result<String> {
    ensure!(
        bytes.len() >= PKG_DIGEST_TRAILER,
        "PKG is too small to contain a digest"
    );
    let hashed = &bytes[..bytes.len() - PKG_DIGEST_TRAILER];
    Ok(hex_sha1(hashed))
}

pub fn local_pkg_valid(path: &Path, pkg: &UpdatePackage) -> Result<bool> {
    if !path.is_file() {
        return Ok(false);
    }
    let meta = fs::metadata(path)?;
    if meta.len() != pkg.size {
        return Ok(false);
    }
    let bytes = fs::read(path)?;
    Ok(pkg_digest(&bytes)? == pkg.sha1sum.to_ascii_lowercase())
}

fn version_gt(left: &str, right: &str) -> bool {
    parse_version(left) > parse_version(right)
}

fn parse_version(value: &str) -> Vec<u32> {
    value
        .split('.')
        .map(|part| part.parse::<u32>().unwrap_or(0))
        .collect()
}

fn hex_sha1(bytes: &[u8]) -> String {
    let digest = Sha1::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

fn http_client() -> Result<Client> {
    Client::builder()
        .timeout(Duration::from_secs(60 * 30))
        .build()
        .context("failed to build HTTP client")
}

fn ensure_firmware_cert(layout: &Rpcs3Layout) -> Result<PathBuf> {
    let cert_path = firmware_cert_path(layout);
    ensure!(
        cert_path.is_file(),
        "RPCS3 firmware certificate not found at {}; install PS3 firmware first",
        cert_path.display()
    );
    Ok(cert_path)
}

fn fetch_index(layout: &Rpcs3Layout, title_id: &str) -> Result<String> {
    if let Some(dir) = std::env::var_os("RPCSTOOLS_INDEX_DIR") {
        let path = PathBuf::from(dir).join(format!("{title_id}-ver.xml"));
        if path.is_file() {
            return fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()));
        }
        return Ok(String::new());
    }

    let cert_path = ensure_firmware_cert(layout)?;
    let url = UPDATE_INDEX_URL.replace("{title}", title_id);
    let (status, body) = fetch_https(&url, &cert_path)
        .with_context(|| format!("failed to fetch update index for {title_id}"))?;
    if status == 404 {
        return Ok(String::new());
    }
    ensure!(
        (200..300).contains(&status),
        "update index for {title_id} returned {status}"
    );
    Ok(body)
}

fn pkg_filename(url: &str) -> Result<String> {
    url.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .context("package URL has no filename")
}

fn download_pkg(client: &Client, pkg: &UpdatePackage, dest: &Path) -> Result<()> {
    let tmp = dest.with_extension("pkg.part");
    let mut response = client
        .get(&pkg.url)
        .send()
        .with_context(|| format!("failed to download {}", pkg.url))?;
    ensure!(
        response.status().is_success(),
        "download of {} returned {}",
        pkg.url,
        response.status()
    );

    let pb = ProgressBar::new(pkg.size);
    pb.set_style(
        ProgressStyle::with_template("{msg} [{bar:40}] {bytes}/{total_bytes}")
            .unwrap_or_else(|_| ProgressStyle::default_bar()),
    );
    pb.set_message(pkg_filename(&pkg.url)?);

    let mut file =
        File::create(&tmp).with_context(|| format!("failed to create {}", tmp.display()))?;
    let mut hasher = Sha1::new();
    let mut written = 0u64;
    let mut buf = [0u8; 64 * 1024];
    let mut trailer = Vec::new();

    loop {
        let n = response.read(&mut buf)?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n])?;
        written += n as u64;
        pb.set_position(written.min(pkg.size));

        trailer.extend_from_slice(&buf[..n]);
        if trailer.len() > PKG_DIGEST_TRAILER {
            let keep_from = trailer.len() - PKG_DIGEST_TRAILER;
            hasher.update(&trailer[..keep_from]);
            trailer.drain(..keep_from);
        }
    }
    pb.finish_and_clear();
    file.flush()?;
    drop(file);

    ensure!(
        written == pkg.size,
        "downloaded size {written} did not match expected {}",
        pkg.size
    );
    ensure!(
        trailer.len() == PKG_DIGEST_TRAILER,
        "downloaded PKG is missing its digest trailer"
    );
    let digest = hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    ensure!(
        digest == pkg.sha1sum.to_ascii_lowercase(),
        "SHA-1 mismatch for {}",
        dest.display()
    );

    fs::rename(&tmp, dest).with_context(|| format!("failed to store {}", dest.display()))?;
    println!("  downloaded {}", dest.display());
    Ok(())
}

fn find_rpcs3_bin(explicit: Option<&Path>, layout: &Rpcs3Layout) -> Result<PathBuf> {
    if let Some(path) = explicit {
        ensure!(
            path.is_file(),
            "rpcs3 binary not found at {}",
            path.display()
        );
        return Ok(path.to_path_buf());
    }

    if let Some(path) = find_in_path(if cfg!(windows) { "rpcs3.exe" } else { "rpcs3" }) {
        return Ok(path);
    }

    for candidate in [
        layout.data_dir.join("rpcs3"),
        layout.data_dir.join("rpcs3.exe"),
        layout.data_dir.join("rpcs3.AppImage"),
    ] {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }

    bail!("could not find rpcs3; pass --rpcs3-bin")
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

fn install_pkg(rpcs3_bin: &Path, pkg: &Path) -> Result<()> {
    println!("  installing {}", pkg.display());
    let status = Command::new(rpcs3_bin)
        .arg("--headless")
        .arg("--installpkg")
        .arg(pkg)
        .status()
        .with_context(|| format!("failed to run {}", rpcs3_bin.display()))?;
    ensure!(
        status.success(),
        "rpcs3 failed to install {} ({status})",
        pkg.display()
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const DARK_SOULS_XML: &str = r#"<?xml version='1.0' encoding='UTF-8'?>
<titlepatch status="alive" titleid="BLES01396"><tag name="BLES01396_T5" popup="true" signoff="true"><package version="01.06" size="388625952" sha1sum="4f5f137aa70419789d7d3d8dd64ee434e8950ed0" url="http://b0.ww.np.dl.playstation.net/tppkg/np/BLES01396/BLES01396_T5/1ec2a165f6cb0f9f/EP0700-BLES01396_00-PATCH20120920MAS-A0106-V0100-PE.pkg" ps3_system_ver="04.1000"/><package version="01.07" size="9929456" sha1sum="1b8481bb491402b041cd63ee635cf8019f3b4c97" url="http://b0.ww.np.dl.playstation.net/tppkg/np/BLES01396/BLES01396_T5/1ec2a165f6cb0f9f/EP0700-BLES01396_00-PATCH20121115MAS-A0107-V0100-PE.pkg" ps3_system_ver="04.1000"/><package version="01.08" size="9941296" sha1sum="c23ab760cbd97fe52375a28ca9ff7c11a6168fb3" url="http://b0.ww.np.dl.playstation.net/tppkg/np/BLES01396/BLES01396_T5/1ec2a165f6cb0f9f/EP0700-BLES01396_00-PATCH20130328MAS-A0108-V0100-PE.pkg" ps3_system_ver="04.1000"/><package version="01.09" size="9939120" sha1sum="4cfef11b686dd251015ccb39ab4ecf836b6a7643" url="http://b0.ww.np.dl.playstation.net/tppkg/np/BLES01396/BLES01396_T5/1ec2a165f6cb0f9f/EP0700-BLES01396_00-PATCH20130505MAS-A0109-V0100-PE.pkg" ps3_system_ver="04.1000"><paramsfo><TITLE>DARK SOULS</TITLE></paramsfo></package></tag></titlepatch>"#;

    #[test]
    fn parse_titlepatch_reads_sequential_packages() {
        let packages = parse_titlepatch(DARK_SOULS_XML).unwrap();
        let versions: Vec<_> = packages.iter().map(|p| p.version.as_str()).collect();
        assert_eq!(versions, ["01.06", "01.07", "01.08", "01.09"]);
        assert_eq!(packages[0].size, 388625952);
        assert_eq!(
            packages[3].sha1sum,
            "4cfef11b686dd251015ccb39ab4ecf836b6a7643"
        );
    }

    #[test]
    fn planner_skips_packages_already_covered_by_app_ver() {
        let packages = parse_titlepatch(DARK_SOULS_XML).unwrap();
        let planned = packages_to_install(&packages, Some("01.08"));
        let versions: Vec<_> = planned.iter().map(|p| p.version.as_str()).collect();
        assert_eq!(versions, ["01.09"]);
    }

    #[test]
    fn pkg_digest_hashes_all_but_last_32_bytes() {
        let mut bytes = b"NPDRM-PKG-BODY".to_vec();
        let expected = hex_sha1(&bytes);
        bytes.extend_from_slice(&[0u8; 32]);
        assert_eq!(pkg_digest(&bytes).unwrap(), expected);
    }
}
