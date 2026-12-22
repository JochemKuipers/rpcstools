# rpcstools

CLI to find RPCS3 games, download official PS3 title updates, and install them into a current RPCS3 build.

This is a Rust rewrite of [rodjun/rpcstools](https://github.com/rodjun/rpcstools). It is not affiliated with the RPCS3 team.

## Features

- Finds games from `games.yml` (including ISO paths), VFS `/games/`, `dev_hdd0/game`, and `dev_hdd0/disc`
- Understands current RPCS3 layout: Linux/macOS config dirs, Windows `config/`, Flatpak, and relocated `vfs.yml` paths
- Downloads official update PKGs from Sony and verifies size plus PackageDigest SHA-1
- Installs updates in order with `rpcs3 --headless --installpkg`

RPCS3 firmware must be installed so `dev_flash/data/cert/CA05.cer` can verify Sony's update index. The index host still uses a legacy SHA-1 certificate, so rpcstools pins that firmware CA instead of the public Web PKI.

## Usage

```text
rpcstools list [--rpcs3-dir DIR]
rpcstools update [--rpcs3-dir DIR] [--rpcs3-bin PATH] [--title TITLEID] [--download-only] [--input DIR] [--output DIR] [--dry-run]
rpcstools download --output DIR [--rpcs3-dir DIR] [--title TITLEID] [--dry-run]
```

`update` downloads missing packages and installs them. `--download-only` fetches PKGs without installing. `--input` reuses valid PKGs already stored under `DIR/TITLEID/`. Missing packages are downloaded, and `--output` saves those downloads under `DIR/TITLEID/`. `download` writes every official update PKG for each discovered game into that folder, including packages already covered by the installed version. `--dry-run` prints the plan and writes nothing.

Arch users can install from the AUR:

```text
yay -S rpcstools
```

## Release

Push a version tag that matches `Cargo.toml`:

```text
git tag v0.1.3
git push origin v0.1.3
```

GitHub Actions tests the crate, publishes a GitHub Release with a Linux binary, and updates the `rpcstools` AUR package. Pushes to `main` update `rpcstools-git` with a pkgver from `git describe`.

## License

MIT
