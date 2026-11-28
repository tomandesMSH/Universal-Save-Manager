# Universal Save Manager

Desktop app (Tauri 2 + Rust + React) that reads, edits, diffs and snapshots save files of many games. Each game is a small TOML plugin downloaded from a catalog; snapshots are commits in a per-game git repository.

## Download

Grab the latest version from [Releases](https://github.com/tomandesMSH/Universal-Save-Manager/releases):

- `..._x64-setup.exe`: installs with a Start menu shortcut and updates itself when a new version is out.
- `...-Portable.exe`: a single file, double-click to run, nothing installed.

Windows may say "Windows protected your PC" because the app isn't code-signed: click *More info* > *Run anyway*.

## Releasing

1. Bump `version` in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json`.
2. `git tag v0.2.0 && git push --tags`
3. The Release workflow builds, signs the update files and creates a draft release. Check it and publish.

One-time setup: add the repository secrets `TAURI_SIGNING_PRIVATE_KEY` (contents of `~/.tauri/universal-save-manager.key`) and `TAURI_SIGNING_PRIVATE_KEY_PASSWORD` (empty). Keep that key file safe: without it, installed copies can't be updated.

## Develop

```
npm install
npm run tauri dev      # development
npm run tauri build    # exe in src-tauri/target/release, installers in .../bundle
cd src-tauri && cargo test
```

## What it does

- **Quick edit / JSON / Hex**: fields declared by the plugin, the whole decoded document, or raw bytes.
- **Round-trip check**: every load re-encodes the decoded data and says whether it reproduces the file byte for byte.
- **Safe writes**: an edit is encoded, decoded again and compared before anything is written; the current state is snapshotted first.
- **Snapshots**: bare git repo per game in `%APPDATA%\Universal Save Manager\snapshots\<id>.git`. Unchanged states are skipped. Structural diff for JSON saves, byte ranges otherwise. Restore snapshots the current state first.
- **Snapshot on launch**: put `"<path>\universal-save-manager.exe" launch <game id> -- %command%` in the game's Steam launch options (the Launch setup tab has it ready to copy). Snapshots before the game starts and after it exits; failures go to `launch.log` and never block the game.
- CLI: `universal-save-manager launch <id> [-- cmd...]`, `universal-save-manager snapshot <id> [label]`.

`USM_DATA_DIR` moves the data folder (portable use, tests).

## Games

The app ships without games. Click **+** in the sidebar to open the catalog and add the games you play; games whose saves are found on your PC are listed first. The handlers live in [Universal-Save-Manager-Plugins](https://github.com/tomandesMSH/Universal-Save-Manager-Plugins), which also explains how to write one for a new game.

Installed handlers are plain TOML files in `%APPDATA%\Universal Save Manager\plugins\`. You can drop your own there too and use *Reload plugins*. To try a catalog before publishing it, start the app with `USM_CATALOG_URL` set to a local `index.json` path written with forward slashes.

