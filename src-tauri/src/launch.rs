//! Snapshot-before-launch.
//!
//! The reliable route is to put this app in front of the game as a Steam
//! launch option: `"<usm.exe>" launch <game id> -- %command%`. Steam then
//! starts us, we snapshot, run the game, wait for it to exit and snapshot
//! again. The in-app Launch button snapshots and asks Steam to start the
//! game, but can't see when it exits.

use crate::paths;
use crate::plugin::Game;
use crate::snapshot::{self, SnapshotInfo};
use anyhow::{bail, Result};
use std::io::Write;

pub fn steam_launch_option(game_id: &str) -> String {
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|_| "universal-save-manager.exe".into());
    format!("\"{exe}\" launch {game_id} -- %command%")
}

pub fn log(line: &str) {
    let dir = paths::app_data_dir();
    let _ = std::fs::create_dir_all(&dir);
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("launch.log")) {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let _ = writeln!(f, "[{now}] {line}");
    }
}

fn snap(game: &Game, kind: &str, label: &str) -> Option<SnapshotInfo> {
    match snapshot::take(game, kind, label) {
        Ok(Some(s)) => {
            log(&format!("{}: {kind} snapshot {}", game.manifest.id, s.short_id));
            Some(s)
        }
        Ok(None) => {
            log(&format!("{}: {kind}: no changes since last snapshot", game.manifest.id));
            None
        }
        Err(e) => {
            // Never block the game over a failed snapshot, but leave a trace.
            log(&format!("{}: {kind} snapshot failed: {e:#}", game.manifest.id));
            None
        }
    }
}

pub fn open_steam(game: &Game) -> Result<()> {
    let Some(app) = game.manifest.steam_app_id else {
        bail!("{} has no steam_app_id in its plugin", game.manifest.name);
    };
    tauri_plugin_opener::open_url(format!("steam://rungameid/{app}"), None::<&str>)?;
    Ok(())
}

pub fn from_gui(game: &Game) -> Result<Option<SnapshotInfo>> {
    let s = snap(game, "pre-launch", &format!("Before launching {}", game.manifest.name));
    open_steam(game)?;
    Ok(s)
}

/// Wrapper mode. Returns the game's exit code.
pub fn wrap(game: &Game, cmd: &[String]) -> i32 {
    snap(game, "pre-launch", &format!("Before launching {}", game.manifest.name));
    if cmd.is_empty() {
        return match open_steam(game) {
            Ok(()) => 0,
            Err(e) => {
                log(&format!("{}: {e:#}", game.manifest.id));
                1
            }
        };
    }
    log(&format!("{}: running {cmd:?}", game.manifest.id));
    let code = match std::process::Command::new(&cmd[0]).args(&cmd[1..]).status() {
        Ok(s) => s.code().unwrap_or(0),
        Err(e) => {
            log(&format!("{}: could not start {}: {e}", game.manifest.id, cmd[0]));
            return 1;
        }
    };
    snap(game, "post-session", &format!("After playing {}", game.manifest.name));
    code
}
