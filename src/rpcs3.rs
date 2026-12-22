use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

use crate::sfo::{parse_sfo_file, title_id_from_game_dir};

const TITLE_ID_LEN: usize = 9;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rpcs3Layout {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub games_yml: PathBuf,
    pub vfs_yml: PathBuf,
    pub hdd0_dir: PathBuf,
    pub games_dir: PathBuf,
    pub flash_dir: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredGame {
    pub title_id: String,
    pub path: Option<PathBuf>,
    pub installed_version: Option<String>,
    pub title: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct VfsFile {
    #[serde(rename = "$(EmulatorDir)", default)]
    emulator_dir: String,
    #[serde(rename = "/dev_hdd0/", default)]
    dev_hdd0: String,
    #[serde(rename = "/dev_flash/", default)]
    dev_flash: String,
    #[serde(rename = "/games/", default)]
    games_dir: String,
}

pub fn list_games(rpcs3_dir: Option<&Path>) -> Result<()> {
    let layout = locate_rpcs3(rpcs3_dir)?;
    let games = discover_games(&layout)?;
    if games.is_empty() {
        println!("No games found in {}", layout.config_dir.display());
        return Ok(());
    }

    for game in games {
        let version = game.installed_version.as_deref().unwrap_or("-");
        let title = game.title.as_deref().unwrap_or("");
        let path = game
            .path
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "-".to_string());
        println!("{}  {version}  {title}  {path}", game.title_id);
    }
    Ok(())
}

pub fn locate_rpcs3(explicit: Option<&Path>) -> Result<Rpcs3Layout> {
    if let Some(dir) = explicit {
        return layout_from_root(dir)
            .with_context(|| format!("no RPCS3 install found at {}", dir.display()));
    }

    if let Ok(cwd) = std::env::current_dir()
        && let Some(layout) = layout_from_root(&cwd)
    {
        return Ok(layout);
    }

    for candidate in default_roots() {
        if let Some(layout) = layout_from_root(&candidate) {
            return Ok(layout);
        }
    }

    bail!("could not find an RPCS3 directory; pass --rpcs3-dir")
}

pub fn discover_games(layout: &Rpcs3Layout) -> Result<Vec<DiscoveredGame>> {
    let mut games: BTreeMap<String, DiscoveredGame> = BTreeMap::new();

    if layout.games_yml.is_file() {
        let text = fs::read_to_string(&layout.games_yml)
            .with_context(|| format!("failed to read {}", layout.games_yml.display()))?;
        let parsed: BTreeMap<String, String> = if text.trim().is_empty() {
            BTreeMap::new()
        } else {
            serde_yaml::from_str(&text)
                .with_context(|| format!("failed to parse {}", layout.games_yml.display()))?
        };
        for (title_id, path) in parsed {
            if !is_title_id(&title_id) {
                continue;
            }
            insert_game(
                &mut games,
                title_id.to_ascii_uppercase(),
                Some(PathBuf::from(path)),
            );
        }
    }

    scan_dir_for_games(&layout.games_dir, &mut games)?;
    scan_dir_for_games(&layout.hdd0_dir.join("game"), &mut games)?;
    scan_dir_for_games(&layout.hdd0_dir.join("disc"), &mut games)?;

    for game in games.values_mut() {
        fill_installed_metadata(layout, game);
    }

    Ok(games.into_values().collect())
}

fn insert_game(
    games: &mut BTreeMap<String, DiscoveredGame>,
    title_id: String,
    path: Option<PathBuf>,
) {
    games.entry(title_id.clone()).or_insert(DiscoveredGame {
        title_id,
        path,
        installed_version: None,
        title: None,
    });
}

fn scan_dir_for_games(dir: &Path, games: &mut BTreeMap<String, DiscoveredGame>) -> Result<()> {
    if !dir.is_dir() {
        return Ok(());
    }

    for entry in fs::read_dir(dir).with_context(|| format!("failed to read {}", dir.display()))? {
        let entry = entry?;
        let path = entry.path();
        if path.is_file() {
            continue;
        }
        if let Some(title_id) = title_id_from_game_dir(&path)? {
            insert_game(games, title_id.to_ascii_uppercase(), Some(path));
            continue;
        }
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if is_title_id(&name) {
            insert_game(games, name.to_ascii_uppercase(), Some(path));
        }
    }
    Ok(())
}

fn fill_installed_metadata(layout: &Rpcs3Layout, game: &mut DiscoveredGame) {
    let installed = layout
        .hdd0_dir
        .join("game")
        .join(&game.title_id)
        .join("PARAM.SFO");
    if let Ok(info) = parse_sfo_file(&installed) {
        game.installed_version = info.app_ver.or(game.installed_version.take());
        game.title = info.title.or(game.title.take());
        return;
    }

    if let Some(path) = &game.path
        && path.is_dir()
        && let Ok(Some(_)) = title_id_from_game_dir(path)
    {
        let sfo = if path.join("PARAM.SFO").is_file() {
            path.join("PARAM.SFO")
        } else {
            path.join("PS3_GAME").join("PARAM.SFO")
        };
        if let Ok(info) = parse_sfo_file(&sfo) {
            game.installed_version = info.app_ver;
            game.title = info.title;
        }
    }
}

fn layout_from_root(root: &Path) -> Option<Rpcs3Layout> {
    if !root.is_dir() {
        return None;
    }

    let (config_dir, data_dir) = split_config_and_data(root)?;
    let games_yml = first_existing(&[
        config_dir.join("games.yml"),
        data_dir.join("games.yml"),
        data_dir.join("config").join("games.yml"),
    ])
    .unwrap_or_else(|| config_dir.join("games.yml"));
    let vfs_yml = first_existing(&[
        config_dir.join("vfs.yml"),
        data_dir.join("config").join("vfs.yml"),
        data_dir.join("vfs.yml"),
    ])
    .unwrap_or_else(|| config_dir.join("vfs.yml"));

    let vfs = load_vfs(&vfs_yml, &data_dir);
    Some(Rpcs3Layout {
        games_yml,
        vfs_yml,
        hdd0_dir: vfs.hdd0,
        games_dir: vfs.games,
        flash_dir: vfs.flash,
        config_dir,
        data_dir,
    })
}

fn split_config_and_data(root: &Path) -> Option<(PathBuf, PathBuf)> {
    if looks_like_config_dir(root) {
        let data_dir = if root.file_name().is_some_and(|name| name == "config")
            && root.parent().is_some_and(|parent| {
                looks_like_data_dir(parent) || parent.join("dev_hdd0").is_dir()
            }) {
            root.parent().unwrap().to_path_buf()
        } else {
            root.to_path_buf()
        };
        return Some((root.to_path_buf(), data_dir));
    }

    if looks_like_data_dir(root) {
        let config_dir = if root.join("config").is_dir()
            && (root.join("config").join("games.yml").is_file()
                || root.join("config").join("vfs.yml").is_file()
                || !root.join("games.yml").is_file())
        {
            root.join("config")
        } else {
            root.to_path_buf()
        };
        return Some((config_dir, root.to_path_buf()));
    }

    None
}

fn looks_like_config_dir(path: &Path) -> bool {
    path.join("games.yml").is_file()
        || path.join("vfs.yml").is_file()
        || path.join("config.yml").is_file()
        || path.join("GuiConfigs").is_dir()
}

fn looks_like_data_dir(path: &Path) -> bool {
    path.join("dev_hdd0").is_dir() || path.join("dev_flash").is_dir() || path.join("games").is_dir()
}

struct ResolvedVfs {
    hdd0: PathBuf,
    games: PathBuf,
    flash: PathBuf,
}

fn load_vfs(vfs_yml: &Path, data_dir: &Path) -> ResolvedVfs {
    let parsed = fs::read_to_string(vfs_yml)
        .ok()
        .and_then(|text| serde_yaml::from_str::<VfsFile>(&text).ok())
        .unwrap_or_default();

    let emulator_dir = expand_emulator_dir(&parsed.emulator_dir, data_dir);
    ResolvedVfs {
        hdd0: resolve_vfs_path(&parsed.dev_hdd0, &emulator_dir, data_dir.join("dev_hdd0")),
        games: resolve_vfs_path(&parsed.games_dir, &emulator_dir, data_dir.join("games")),
        flash: resolve_vfs_path(&parsed.dev_flash, &emulator_dir, data_dir.join("dev_flash")),
    }
}

fn expand_emulator_dir(value: &str, data_dir: &Path) -> PathBuf {
    if value.is_empty() || value == "$(EmulatorDir)" {
        data_dir.to_path_buf()
    } else {
        PathBuf::from(value)
    }
}

fn resolve_vfs_path(value: &str, emulator_dir: &Path, default: PathBuf) -> PathBuf {
    if value.is_empty() {
        return default;
    }
    let expanded = value.replace("$(EmulatorDir)", &emulator_dir.to_string_lossy());
    PathBuf::from(expanded)
}

fn first_existing(paths: &[PathBuf]) -> Option<PathBuf> {
    paths.iter().find(|path| path.is_file()).cloned()
}

fn default_roots() -> Vec<PathBuf> {
    let mut roots = Vec::new();
    if let Some(config_home) = std::env::var_os("XDG_CONFIG_HOME") {
        roots.push(PathBuf::from(config_home).join("rpcs3"));
    }
    if let Some(home) = std::env::var_os("HOME") {
        let home = PathBuf::from(home);
        roots.push(home.join(".config").join("rpcs3"));
        roots.push(
            home.join(".var")
                .join("app")
                .join("net.rpcs3.RPCS3")
                .join("config")
                .join("rpcs3"),
        );
        roots.push(
            home.join("Library")
                .join("Application Support")
                .join("rpcs3"),
        );
    }
    if let Some(appdata) = std::env::var_os("RPCS3_CONFIG_DIR") {
        roots.push(PathBuf::from(appdata));
    }
    roots
}

fn is_title_id(value: &str) -> bool {
    value.len() == TITLE_ID_LEN
        && value.chars().take(4).all(|c| c.is_ascii_alphabetic())
        && value.chars().skip(4).all(|c| c.is_ascii_digit())
}

pub fn firmware_cert_path(layout: &Rpcs3Layout) -> PathBuf {
    layout.flash_dir.join("data").join("cert").join("CA05.cer")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn write_sfo(path: &Path, title_id: &str, app_ver: &str, title: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(
            path,
            crate::sfo::tests_support::encode(title_id, app_ver, title),
        )
        .unwrap();
    }

    fn fake_linux_tree() -> (TempDir, PathBuf) {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("rpcs3");
        fs::create_dir_all(root.join("dev_hdd0").join("game").join("BCES00511")).unwrap();
        fs::create_dir_all(root.join("games")).unwrap();
        fs::create_dir_all(root.join("dev_flash").join("data").join("cert")).unwrap();
        write_sfo(
            &root
                .join("dev_hdd0")
                .join("game")
                .join("BCES00511")
                .join("PARAM.SFO"),
            "BCES00511",
            "01.20",
            "Ratchet",
        );
        fs::write(
            root.join("games.yml"),
            "BLES01396: \"/roms/Dark Souls.iso\"\nBCES00511: \"/roms/Ratchet.iso\"\n",
        )
        .unwrap();
        (tmp, root)
    }

    #[test]
    fn discover_games_uses_games_yml_iso_keys() {
        let (_tmp, root) = fake_linux_tree();
        let layout = locate_rpcs3(Some(&root)).unwrap();
        let games = discover_games(&layout).unwrap();
        let ids: Vec<_> = games.iter().map(|g| g.title_id.as_str()).collect();
        assert!(ids.contains(&"BLES01396"));
        assert!(ids.contains(&"BCES00511"));
        let ratchet = games.iter().find(|g| g.title_id == "BCES00511").unwrap();
        assert_eq!(ratchet.installed_version.as_deref(), Some("01.20"));
    }

    #[test]
    fn discover_games_honors_relocated_vfs_paths() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("rpcs3");
        let hdd0 = tmp.path().join("storage").join("dev_hdd0");
        let games_dir = tmp.path().join("roms");
        fs::create_dir_all(root.join("GuiConfigs")).unwrap();
        fs::create_dir_all(hdd0.join("game").join("BLES01396")).unwrap();
        fs::create_dir_all(games_dir.join("BLES00909")).unwrap();
        write_sfo(
            &hdd0.join("game").join("BLES01396").join("PARAM.SFO"),
            "BLES01396",
            "01.09",
            "DARK SOULS",
        );
        write_sfo(
            &games_dir
                .join("BLES00909")
                .join("PS3_GAME")
                .join("PARAM.SFO"),
            "BLES00909",
            "01.00",
            "Demon's Souls",
        );
        fs::write(
            root.join("vfs.yml"),
            format!(
                "$(EmulatorDir): \"\"\n/dev_hdd0/: {}\n/games/: {}\n",
                hdd0.display(),
                games_dir.display()
            ),
        )
        .unwrap();

        let layout = locate_rpcs3(Some(&root)).unwrap();
        let games = discover_games(&layout).unwrap();
        let ids: Vec<_> = games.iter().map(|g| g.title_id.as_str()).collect();
        assert!(ids.contains(&"BLES01396"));
        assert!(ids.contains(&"BLES00909"));
        let souls = games.iter().find(|g| g.title_id == "BLES01396").unwrap();
        assert_eq!(souls.installed_version.as_deref(), Some("01.09"));
    }
}
