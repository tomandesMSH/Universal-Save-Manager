# Developing Universal Save Manager

Tauri 2 desktop app: a Rust backend (`src-tauri/`) and a React + Vite frontend (`src/`). Game support lives in a separate repository, [Universal-Save-Manager-Plugins](https://github.com/tomandesMSH/Universal-Save-Manager-Plugins).

## Build and run

Needs Rust (stable, MSVC toolchain on Windows) and Node.js 24.

```sh
npm install
npm run tauri dev      # development build with hot reload
npm run tauri build    # exe in src-tauri/target/release, installers in src-tauri/target/release/bundle
cd src-tauri && cargo test
```

A release build creates updater signatures and needs the signing key in the environment:

```sh
export TAURI_SIGNING_PRIVATE_KEY="$(cat ~/.tauri/universal-save-manager.key)"
export TAURI_SIGNING_PRIVATE_KEY_PASSWORD=""
```

### Tests against real saves

`src-tauri/tests/snapshot_flow.rs` runs snapshot, edit, diff and restore. Most cases use generated saves. The per-game cases run only when given a copy of a real save and a checkout of the plugins repository:

```sh
USM_PLUGINS_DIR=../Universal-Save-Manager-Plugins/plugins \
USM_TEST_HK=/path/to/copy/of/user1.dat \
cargo test --test snapshot_flow -- --test-threads=1
```

Variables: `USM_TEST_JSAB`, `USM_TEST_BROTATO`, `USM_TEST_HK`, `USM_TEST_CUPHEAD`, `USM_TEST_DELTARUNE`, `USM_TEST_UNDERTALE`.

`cargo run --example probe -- <plugin.toml> <save id> <file>...` decodes files with a plugin and reports whether they round-trip byte for byte.

## Releasing

1. Bump `version` in `package.json`, `src-tauri/Cargo.toml` and `src-tauri/tauri.conf.json`.
2. `git tag v0.2.0 && git push --tags`
3. The Release workflow tests, builds, signs the update files and creates a draft release. Check it and publish.

One-time setup: the repository secret `TAURI_SIGNING_PRIVATE_KEY` holds the contents of `~/.tauri/universal-save-manager.key` (no password). Keep that key file safe: without it, installed copies can't be updated.

Each release has the versioned installers the updater uses, plus `Universal-Save-Manager-Setup.exe` and `Universal-Save-Manager-Portable.exe` under fixed names, so `releases/latest/download/...` links in the README always work.

## How it works

- **Plugins**: one TOML manifest per game: where its saves are, a codec pipeline to decode them, quick-edit fields. Installed ones live in `%APPDATA%\Universal Save Manager\plugins\`. Format and codec reference: see the plugins repository.
- **Catalog**: the app asks the GitHub API for the latest commit of the plugins repository and reads `index.json` and plugin files at that commit (raw links to a branch are cached for minutes). Downloads are checked against the SHA-256 in the index.
- **Snapshots**: one bare git repository per game in `%APPDATA%\Universal Save Manager\snapshots\<id>.git`. Each commit holds the save files plus `usm-manifest.json`, which maps them back to their real paths. Unchanged states don't create commits.
- **Writes**: an edit is encoded, decoded again and compared with what was asked for; the current state is snapshotted, then the file is replaced.

## Command line

```text
"Universal Save Manager.exe" launch <game id> [-- <command...>]   snapshot, run the command, wait, snapshot again
"Universal Save Manager.exe" snapshot <game id> [label]           take one snapshot
```

As a Steam launch option: `"C:\path\to\Universal Save Manager.exe" launch <game id> -- %command%` (the Launch setup tab in the app shows it with the right path). Output goes to `launch.log` in the data folder; a failed snapshot never stops the game from starting.

## Environment variables

| Variable | Effect |
|---|---|
| `USM_DATA_DIR` | Use another data folder (portable use, tests) |
| `USM_CATALOG_URL` | Read the plugin catalog from another `index.json`: a URL or a local path with forward slashes, to try plugins before publishing them |
