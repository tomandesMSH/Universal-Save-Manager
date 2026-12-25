<div style="display: flex; gap: 1rem;">
  <img src="src-tauri/icons/128x128@2x.png" alt="Universal Save Manager app icon" width="160" height="160" />
  <div>
      <h1>Universal Save Manager</h1>
      <h3>Edit, diff and back up save files for any game, with git snapshots before every launch</h3>
      <div style="display: flex; gap: 1rem;">
        <a href="https://github.com/tomandesMSH/Universal-Save-Manager/releases"><img src="https://img.shields.io/github/v/release/tomandesMSH/Universal-Save-Manager?style=for-the-badge&labelColor=0d1117" alt="Latest release" /></a>
        <a href="https://github.com/tomandesMSH/Universal-Save-Manager/blob/main/LICENSE"><img src="https://img.shields.io/github/license/tomandesMSH/Universal-Save-Manager?style=for-the-badge&labelColor=0d1117" alt="License" /></a>
        <a href="https://github.com/tomandesMSH/Universal-Save-Manager/releases"><img src="https://img.shields.io/github/downloads/tomandesMSH/Universal-Save-Manager/total?style=for-the-badge&labelColor=0d1117" alt="Downloads" /></a>
      </div>
  </div>
</div>

<br>

> [!WARNING]
> Don't edit saves of online or competitive games. Anti-cheat can detect changed values and get your account banned. Universal Save Manager is meant for single-player saves.

<div align="center">

<h1><a id="screenshots"></a>Screenshots</h1>

<img src="assets/screenshots/demo.gif" alt="Editing the geo value in a Hollow Knight save, viewing the diff, then restoring the snapshot" width="98%" />

<img src="assets/screenshots/editor.png" alt="Quick edit view of a Hollow Knight save" width="32%" />
<img src="assets/screenshots/snapshots.png" alt="Snapshot history with a diff of two values" width="32%" />
<img src="assets/screenshots/catalog.png" alt="Add games window listing the plugin catalog" width="32%" />

</div>

<div align="center">
<h1>Features</h1>
</div>

- Add only the games you play from a catalog of game plugins; games found on your PC are listed first
- Quick edit for the values that matter, searchable and with dropdowns, plus a full JSON or text editor and a hex editor
- Reads obfuscated, compressed and encrypted saves (XOR, base64, zlib and gzip, AES in ECB and CBC mode, .NET binary strings, Godot binary and encrypted files, Easy Save 3, .NET PasswordDeriveBytes, CRC-32 trailers, Flash AMF3 and SharedObject (.sol) files, .NET BinaryFormatter, PSE savegame, Forager .cin, Klei (Don't Starve Together) files, Defold sys.save, Hades .sav with LZ4 and Lua state, sequential binary records with arrays and big integers, SQLite key/value tables, UTF-16 text, shifted characters, Unreal Engine GVAS, Odin Serializer JSON, JSON with NaN or Infinity)
- Round-trip check that shows whether a save is written back byte for byte
- Every edit is checked before it is written, and the previous save is snapshotted first
- Snapshot history in git with diffs of the changed values; restore any snapshot, and undo the restore
- Notes and pins on snapshots, a filter for the history, and export or import of any snapshot as a .zip
- Automatic snapshots before every launch and after every session through a Steam launch option
- Steam accounts, profiles and save slots kept apart
- Updates itself, and plugins update from the catalog
- No account and no telemetry: it only contacts GitHub for the catalog and updates

> [!TIP]
> Game missing? Each game is a small TOML file. See [Universal-Save-Manager-Plugins](https://github.com/tomandesMSH/Universal-Save-Manager-Plugins) to add one.

<br>

<div align="center">

<h1><a id="download-now"></a>Download now</h1>

<h3>Windows</h3>
<p><sub>Windows 10 and 11 · x64 · unsigned, so Windows may ask you to confirm on first launch</sub></p>
<p>
  <a href="https://github.com/tomandesMSH/Universal-Save-Manager/releases/latest"><img alt="Download the latest release" src="https://img.shields.io/badge/Download-Latest%20release-0078D4?style=for-the-badge&logo=github&logoColor=white" /></a>
</p>
<p><sub><b>...-setup.exe</b> installs it with a Start menu shortcut and updates itself. <b>...-Portable.exe</b> runs from anywhere without installing.<br>If Windows says "Windows protected your PC", click <b>More info</b> and then <b>Run anyway</b>.</sub></p>

</div>

<br>

<div align="center">

<h1>Tools used</h1>

Universal Save Manager is built on these projects, and its game support on this research.

<table>
  <thead>
    <tr>
      <th align="center">Project</th>
      <th align="center">Used for</th>
    </tr>
  </thead>
  <tbody>
    <tr>
      <td align="center"><a href="https://github.com/crumblingstatue/FloweysTimeMachine">FloweysTimeMachine</a></td>
      <td>UNDERTALE save layout</td>
    </tr>
    <tr>
      <td align="center"><a href="https://code.deltarune.wiki/">code.deltarune.wiki</a></td>
      <td>DELTARUNE save layout, from the game's save code</td>
    </tr>
    <tr>
      <td align="center"><a href="https://github.com/bloodorca/hollow">hollow</a></td>
      <td>Hollow Knight save encryption</td>
    </tr>
    <tr>
      <td align="center"><a href="https://github.com/tomandesMSH/Just-Shapes-and-Beats-save-editor">Just-Shapes-and-Beats-save-editor</a></td>
      <td>Just Shapes &amp; Beats save format</td>
    </tr>
    <tr>
      <td align="center"><a href="https://tauri.app/">Tauri</a></td>
      <td>Desktop app, installer and updates</td>
    </tr>
    <tr>
      <td align="center"><a href="https://github.com/rust-lang/git2-rs">git2-rs</a> and <a href="https://libgit2.org/">libgit2</a></td>
      <td>Snapshot history</td>
    </tr>
    <tr>
      <td align="center"><a href="https://react.dev/">React</a> and <a href="https://vite.dev/">Vite</a></td>
      <td>Interface</td>
    </tr>
  </tbody>
</table>
</div>

<br>

<div align="center">
<h1>Contributing</h1>
<p>To add a game, write a plugin in <a href="https://github.com/tomandesMSH/Universal-Save-Manager-Plugins">Universal-Save-Manager-Plugins</a>.<br>To work on the app itself, start with the <a href="docs/DEVELOPMENT.md">developer docs</a>.</p>
<a href="https://github.com/tomandesMSH/Universal-Save-Manager/graphs/contributors">
  <img src="https://contrib.rocks/image?repo=tomandesMSH/Universal-Save-Manager" alt="Contributors" />
</a>
</div>

<br>

> [!WARNING]
> <h2>Legal disclaimer</h2>
> <p>This project is not affiliated with, funded, authorized or endorsed by Valve, Steam, or any of the developers or publishers of the games it supports.</p>
>
> <p>All trademarks, service marks, and intellectual property rights referenced in this project belong to their respective owners.</p>

<br/>

<div align="center">

**Developed by [tomandesMSH](https://github.com/tomandesMSH)** · [MIT License](LICENSE)

</div>
