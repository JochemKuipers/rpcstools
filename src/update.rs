use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use indicatif::{MultiProgress, ProgressBar, ProgressStyle};
use quick_xml::Reader;
use quick_xml::events::Event;
use reqwest::blocking::Client;
use sha1::{Digest, Sha1};

use crate::rpcs3::{DiscoveredGame, Rpcs3Layout, discover_games, firmware_cert_path, locate_rpcs3};
use crate::sony::SonyHttps;

const PKG_DIGEST_TRAILER: usize = 0x20;
const UPDATE_INDEX_URL: &str = "https://a0.ww.np.dl.playstation.net/tpl/np/{title}/{title}-ver.xml";
const INDEX_JOBS: usize = 8;
const DOWNLOAD_JOBS: usize = 4;
const DOWNLOAD_ATTEMPTS: u32 = 4;

#[derive(Debug)]
pub struct UpdateRequest {
    pub rpcs3_dir: Option<PathBuf>,
    pub rpcs3_bin: Option<PathBuf>,
    pub title: Option<String>,
    pub download_only: bool,
    pub input: Option<PathBuf>,
    pub output: Option<PathBuf>,
    pub dry_run: bool,
    pub all_packages: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePackage {
    pub version: String,
    pub size: u64,
    pub sha1sum: String,
    pub url: String,
}

struct TitlePlan {
    game: DiscoveredGame,
    packages: Vec<UpdatePackage>,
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

    let index_dir = std::env::var_os("RPCSTOOLS_INDEX_DIR").map(PathBuf::from);
    let sony = if index_dir.is_some() {
        None
    } else {
        Some(SonyHttps::new(&ensure_firmware_cert(&layout)?)?)
    };

    if let Some(input) = &request.input {
        ensure!(
            input.is_dir(),
            "input folder not found at {}",
            input.display()
        );
    }
    let download_root = request
        .output
        .clone()
        .unwrap_or_else(|| layout.config_dir.join("game_updates"));
    let download_only = request.download_only || request.all_packages;
    let rpcs3_bin = if request.dry_run || download_only {
        None
    } else {
        Some(find_rpcs3_bin(request.rpcs3_bin.as_deref(), &layout)?)
    };

    let plans = map_parallel(&games, INDEX_JOBS, |game| {
        let xml = fetch_index(index_dir.as_deref(), sony.as_ref(), &game.title_id)?;
        let packages = parse_titlepatch(&xml)
            .with_context(|| format!("failed to parse update index for {}", game.title_id))?;
        let packages = if request.all_packages {
            packages
        } else {
            packages_to_install(&packages, game.installed_version.as_deref())
        };
        Ok(TitlePlan {
            packages,
            game: game.clone(),
        })
    })?;

    for plan in &plans {
        if plan.packages.is_empty() {
            println!("{}: no updates needed", plan.game.title_id);
            continue;
        }
        let action = if download_only { "download" } else { "apply" };
        println!(
            "{}: {} package(s) to {action}",
            plan.game.title_id,
            plan.packages.len()
        );
        for pkg in &plan.packages {
            println!("  {}  {} bytes", pkg.version, pkg.size);
        }
    }

    if request.dry_run {
        return Ok(());
    }

    let pending: Vec<&TitlePlan> = plans
        .iter()
        .filter(|plan| !plan.packages.is_empty())
        .collect();
    if pending.is_empty() {
        return Ok(());
    }

    let client = http_client()?;
    let progress = MultiProgress::new();
    let downloaded = map_parallel(&pending, DOWNLOAD_JOBS, |plan| {
        download_title(
            &client,
            &progress,
            request.input.as_deref(),
            &download_root,
            plan,
        )
    })?;

    if let Some(bin) = &rpcs3_bin {
        let mut failures = Vec::new();
        for (plan, paths) in pending.iter().zip(downloaded) {
            for (pkg, path) in plan.packages.iter().zip(paths) {
                if let Err(err) = install_pkg(bin, &layout, &plan.game.title_id, pkg, &path) {
                    eprintln!("  {err:#}");
                    failures.push(format!("{} {}", plan.game.title_id, pkg.version));
                    break;
                }
            }
        }
        ensure!(
            failures.is_empty(),
            "failed to install updates for {}",
            failures.join(", ")
        );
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
        .connect_timeout(Duration::from_secs(15))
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

fn fetch_index(
    index_dir: Option<&Path>,
    sony: Option<&SonyHttps>,
    title_id: &str,
) -> Result<String> {
    if let Some(dir) = index_dir {
        let path = dir.join(format!("{title_id}-ver.xml"));
        if path.is_file() {
            return fs::read_to_string(&path)
                .with_context(|| format!("failed to read {}", path.display()));
        }
        return Ok(String::new());
    }

    let sony = sony.context("Sony HTTPS client was not initialized")?;
    let url = UPDATE_INDEX_URL.replace("{title}", title_id);
    let (status, body) = sony
        .get(&url)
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

fn download_title(
    client: &Client,
    progress: &MultiProgress,
    input_root: Option<&Path>,
    download_root: &Path,
    plan: &TitlePlan,
) -> Result<Vec<PathBuf>> {
    let title_dir = download_root.join(&plan.game.title_id);
    fs::create_dir_all(&title_dir)
        .with_context(|| format!("failed to create {}", title_dir.display()))?;

    let mut paths = Vec::new();
    for pkg in &plan.packages {
        let filename = pkg_filename(&pkg.url)?;
        if let Some(input_root) = input_root {
            let cached = input_root.join(&plan.game.title_id).join(&filename);
            if local_pkg_valid(&cached, pkg)? {
                let _ = progress.println(format!("  already downloaded {}", cached.display()));
                paths.push(cached);
                continue;
            }
        }

        let dest = title_dir.join(&filename);
        if local_pkg_valid(&dest, pkg)? {
            let _ = progress.println(format!("  already downloaded {}", dest.display()));
        } else {
            download_pkg(client, progress, pkg, &dest)?;
        }
        paths.push(dest);
    }
    Ok(paths)
}

fn map_parallel<T, R, F>(items: &[T], jobs: usize, f: F) -> Result<Vec<R>>
where
    T: Sync,
    R: Send,
    F: Fn(&T) -> Result<R> + Sync,
{
    if items.is_empty() {
        return Ok(Vec::new());
    }

    let jobs = jobs.max(1).min(items.len());
    let next = AtomicUsize::new(0);
    let slots: Vec<Mutex<Option<Result<R>>>> = (0..items.len()).map(|_| Mutex::new(None)).collect();

    thread::scope(|scope| {
        for _ in 0..jobs {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= items.len() {
                        break;
                    }
                    let result = f(&items[index]);
                    *slots[index]
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(result);
                }
            });
        }
    });

    slots
        .into_iter()
        .map(|slot| {
            slot.into_inner()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .expect("parallel worker filled every slot")
        })
        .collect()
}

fn pkg_filename(url: &str) -> Result<String> {
    url.rsplit('/')
        .next()
        .filter(|name| !name.is_empty())
        .map(ToOwned::to_owned)
        .context("package URL has no filename")
}

fn download_pkg(
    client: &Client,
    progress: &MultiProgress,
    pkg: &UpdatePackage,
    dest: &Path,
) -> Result<()> {
    let mut attempt = 1;
    loop {
        match download_pkg_once(client, progress, pkg, dest) {
            Ok(()) => return Ok(()),
            Err(err) if attempt < DOWNLOAD_ATTEMPTS && download_is_transient(&err) => {
                thread::sleep(Duration::from_millis(200 * u64::from(attempt)));
                attempt += 1;
            }
            Err(err) => return Err(err),
        }
    }
}

fn download_is_transient(err: &anyhow::Error) -> bool {
    let text = format!("{err:#}").to_ascii_lowercase();
    [
        "connection reset",
        "connection aborted",
        "broken pipe",
        "timed out",
        "timeout",
        "unexpected eof",
        "temporarily unavailable",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

fn download_pkg_once(
    client: &Client,
    progress: &MultiProgress,
    pkg: &UpdatePackage,
    dest: &Path,
) -> Result<()> {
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

    let pb = progress.add(ProgressBar::new(pkg.size));
    pb.set_style(
        ProgressStyle::with_template("{msg:.42} [{bar:24}] {bytes}/{total_bytes}")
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
    let _ = progress.println(format!("  downloaded {}", dest.display()));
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

fn install_pkg(
    rpcs3_bin: &Path,
    layout: &Rpcs3Layout,
    title_id: &str,
    pkg: &UpdatePackage,
    path: &Path,
) -> Result<()> {
    println!("  installing {}", path.display());
    let output = Command::new(rpcs3_bin)
        .arg("--headless")
        .arg("--installpkg")
        .arg(path)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("failed to run {}", rpcs3_bin.display()))?;
    if output.status.success() || installed_version_covers(layout, title_id, &pkg.version) {
        println!("  installed {}", path.display());
        return Ok(());
    }
    eprint!("{}", String::from_utf8_lossy(&output.stdout));
    eprint!("{}", String::from_utf8_lossy(&output.stderr));
    bail!(
        "rpcs3 failed to install {} ({})",
        path.display(),
        output.status
    );
}

fn installed_version_covers(layout: &Rpcs3Layout, title_id: &str, version: &str) -> bool {
    let sfo = layout
        .hdd0_dir
        .join("game")
        .join(title_id)
        .join("PARAM.SFO");
    parse_sfo_installed_version(&sfo).is_some_and(|installed| version_ge(&installed, version))
}

fn parse_sfo_installed_version(path: &Path) -> Option<String> {
    crate::sfo::parse_sfo_file(path)
        .ok()
        .and_then(|info| info.app_ver)
}

fn version_ge(left: &str, right: &str) -> bool {
    parse_version(left) >= parse_version(right)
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

    #[test]
    fn parallel_map_keeps_input_order() {
        let items = [3, 1, 2];
        let mapped = map_parallel(&items, 3, |n| Ok(n * 10)).unwrap();
        assert_eq!(mapped, vec![30, 10, 20]);
    }

    #[test]
    fn installed_version_covers_equal_or_newer_app_ver() {
        assert!(version_ge("01.11", "01.11"));
        assert!(version_ge("01.11", "01.03"));
        assert!(!version_ge("01.00", "01.03"));
    }
}
