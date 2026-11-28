# Universal Save Manager

Desktop app (Tauri 2 + Rust + React) that reads, edits, diffs and snapshots save files of many games. Each game is a small TOML plugin; snapshots are commits in a per-game git repository.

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

## Plugins

Built-ins live in `plugins/`. Drop your own into `%APPDATA%\Universal Save Manager\plugins\` as `<name>.toml` or `<name>/game.toml`; same `id` replaces a built-in. Use *Reload plugins* in the app.

```toml
id = "mygame"
name = "My Game"
steam_app_id = 123456          # optional, enables "Snapshot & launch"
notes = ["Shown above the editor."]

[[save]]
id = "main"
label = "Save slots"
paths = ["{locallow}/Studio/MyGame/slot*.sav"]   # globs; several allowed
pipeline = ["utf8", "base64", "zlib", { codec = "xor", key = "secret" }, "utf8", "json"]

  [[save.field]]
  group = "Player"
  label = "Gold"
  path = "player.gold"        # or player.items[0].count
  type = "int"                # int, float, bool, string, json
  warning = "Optional caution shown on edit"
```

Placeholders: `{steam}`, `{steam_userdata}`, `{appdata}`, `{localappdata}`, `{locallow}`, `{documents}`, `{savedgames}`, `{home}`.

Codecs (decode direction; encode runs backwards and restores what decode stripped):

| codec | from → to | notes |
|---|---|---|
| `utf8` | bytes → text | keeps a BOM |
| `latin1` | bytes → text | one char per byte, always lossless; for files that aren't valid UTF-8 |
| `json` | text → json | keeps compact/pretty form, indent and exponent style; numbers kept verbatim |
| `lines` | text → json | array of lines, keeps line endings; for line-based saves (GameMaker) |
| `base64` | text → bytes | `url_safe = true` for the `-_` alphabet; padding kept as found |
| `zlib`, `gzip` | bytes → bytes | content round-trips exactly, compressed bytes may differ from the game's |
| `xor` | bytes → bytes | `key = "..."` or `key_hex = "..."` |
| `aes_ecb` | bytes → bytes | AES-128/192/256 ECB, PKCS#7; `key` or `key_hex` |
| `skip` | bytes → bytes | `bytes = N` header, `tail = N` trailer, both put back on encode |
| `dotnet_string` | bytes → bytes | .NET BinaryWriter 7-bit length prefix |
| `struct` | bytes → json | `fields = [{ name, offset, type = "u32", big_endian = false }]`, patches the original bytes |
| `jsab_json` | text → json | Just Shapes & Beats obfuscation |

No pipeline = raw bytes, hex view only.
