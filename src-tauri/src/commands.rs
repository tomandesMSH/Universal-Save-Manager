use crate::diff::{self, FileDiff};
use crate::plugin::{plugins_dir, PluginError, Registry};
use crate::saves::{self, Edit, LoadedSave, WriteResult};
use crate::snapshot::{self, FileSet, SnapshotInfo};
use crate::{catalog, launch, paths};
use serde::Serialize;
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::UNIX_EPOCH;
use tauri::State;

pub struct AppState(pub RwLock<Registry>);

type R<T> = Result<T, String>;

fn err(e: anyhow::Error) -> String {
    format!("{e:#}")
}

#[derive(Serialize)]
pub struct FileInfo {
    pub path: String,
    /// Folder name that tells instances apart (Steam account, profile).
    pub instance: String,
    pub size: u64,
    pub modified: Option<i64>,
}

#[derive(Serialize)]
pub struct SaveInfo {
    pub id: String,
    pub label: String,
    pub kind: &'static str,
    pub pipeline: Vec<&'static str>,
    pub patterns: Vec<String>,
    pub files: Vec<FileInfo>,
}

#[derive(Serialize)]
pub struct GameInfo {
    pub id: String,
    pub name: String,
    pub steam_app_id: Option<u32>,
    pub version: Option<String>,
    pub notes: Vec<String>,
    pub source: String,
    pub saves: Vec<SaveInfo>,
    pub snapshot_count: usize,
    pub last_snapshot: Option<i64>,
    pub launch_option: String,
}

#[derive(Serialize)]
pub struct Overview {
    pub games: Vec<GameInfo>,
    pub errors: Vec<PluginError>,
    pub plugins_dir: String,
    pub data_dir: String,
}

/// The part of a path that differs between files of the same save, e.g. the
/// Steam account folder. Falls back to the file name.
fn instance_label(files: &[PathBuf], f: &PathBuf) -> String {
    let parts = |p: &PathBuf| p.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>();
    let mine = parts(f);
    if files.len() > 1 {
        let all: Vec<Vec<String>> = files.iter().map(parts).collect();
        let varying: Vec<&str> = mine
            .iter()
            .enumerate()
            .filter(|(i, seg)| all.iter().any(|o| o.get(*i) != Some(seg)))
            .map(|(_, s)| s.as_str())
            .collect();
        if !varying.is_empty() {
            return varying.join(" / ");
        }
    }
    mine.last().cloned().unwrap_or_default()
}

#[tauri::command]
pub fn overview(state: State<AppState>) -> R<Overview> {
    let reg = state.0.read().unwrap();
    let mut games = Vec::new();
    for g in &reg.games {
        let saves = g
            .manifest
            .saves
            .iter()
            .zip(&g.pipelines)
            .map(|(s, p)| {
                let found = paths::resolve(&s.paths);
                let files = found
                    .iter()
                    .map(|f| {
                        let meta = std::fs::metadata(f).ok();
                        FileInfo {
                            path: f.display().to_string(),
                            instance: instance_label(&found, f),
                            size: meta.as_ref().map_or(0, |m| m.len()),
                            modified: meta
                                .and_then(|m| m.modified().ok())
                                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                                .map(|d| d.as_secs() as i64),
                        }
                    })
                    .collect();
                SaveInfo {
                    id: s.id.clone(),
                    label: s.label.clone(),
                    kind: p.output_kind(),
                    pipeline: p.stages.iter().map(|st| st.name()).collect(),
                    patterns: s.paths.clone(),
                    files,
                }
            })
            .collect();
        let snaps = snapshot::list(&g.manifest.id, 1000).unwrap_or_default();
        games.push(GameInfo {
            id: g.manifest.id.clone(),
            name: g.manifest.name.clone(),
            steam_app_id: g.manifest.steam_app_id,
            version: g.manifest.version.clone(),
            notes: g.manifest.notes.clone(),
            source: g.source.clone(),
            saves,
            snapshot_count: snaps.len(),
            last_snapshot: snaps.first().map(|s| s.time),
            launch_option: launch::steam_launch_option(&g.manifest.id),
        });
    }
    Ok(Overview {
        games,
        errors: reg.errors.clone(),
        plugins_dir: plugins_dir().display().to_string(),
        data_dir: paths::app_data_dir().display().to_string(),
    })
}

#[tauri::command]
pub fn reload_plugins(state: State<AppState>) -> R<()> {
    *state.0.write().unwrap() = Registry::load();
    Ok(())
}

#[tauri::command]
pub fn load_save(state: State<AppState>, game: String, save: String, path: String) -> R<LoadedSave> {
    let reg = state.0.read().unwrap();
    let g = reg.game(&game).map_err(err)?;
    saves::load(g, &save, &PathBuf::from(path)).map_err(err)
}

#[tauri::command]
pub fn write_save(state: State<AppState>, game: String, save: String, path: String, edit: Edit) -> R<WriteResult> {
    let reg = state.0.read().unwrap();
    let g = reg.game(&game).map_err(err)?;
    saves::write(g, &save, &PathBuf::from(path), edit).map_err(err)
}

#[tauri::command]
pub fn take_snapshot(state: State<AppState>, game: String, label: Option<String>) -> R<Option<SnapshotInfo>> {
    let reg = state.0.read().unwrap();
    let g = reg.game(&game).map_err(err)?;
    let label = label.filter(|l| !l.trim().is_empty()).unwrap_or_else(|| "Manual snapshot".into());
    snapshot::take(g, "manual", label.trim()).map_err(err)
}

#[tauri::command]
pub fn list_snapshots(game: String) -> R<Vec<SnapshotInfo>> {
    snapshot::list(&game, 1000).map_err(err)
}

#[tauri::command]
pub fn export_snapshot(state: State<AppState>, game: String, id: String, dest: String) -> R<usize> {
    let reg = state.0.read().unwrap();
    let g = reg.game(&game).map_err(err)?;
    crate::archive::export(g, &id, std::path::Path::new(&dest)).map_err(err)
}

#[tauri::command]
pub fn import_snapshot(state: State<AppState>, game: String, src: String) -> R<Option<SnapshotInfo>> {
    let reg = state.0.read().unwrap();
    let g = reg.game(&game).map_err(err)?;
    crate::archive::import(g, std::path::Path::new(&src)).map_err(err)
}

#[tauri::command]
pub fn set_snapshot_meta(game: String, id: String, note: Option<String>, pinned: bool) -> R<SnapshotInfo> {
    snapshot::set_meta(&game, &id, note.as_deref(), pinned).map_err(err)
}

/// `base`: snapshot id, or none for an empty state. `target`: snapshot id, or
/// none for the files on disk right now.
#[tauri::command]
pub fn diff_states(state: State<AppState>, game: String, base: Option<String>, target: Option<String>) -> R<Vec<FileDiff>> {
    let reg = state.0.read().unwrap();
    let g = reg.game(&game).map_err(err)?;
    let load = |id: &Option<String>, live: bool| -> anyhow::Result<FileSet> {
        match id {
            Some(c) => snapshot::files_at(&game, c),
            None if live => snapshot::live_files(g),
            None => Ok(FileSet::new()),
        }
    };
    let a = load(&base, false).map_err(err)?;
    let b = load(&target, true).map_err(err)?;
    Ok(diff::sets(g, &a, &b))
}

#[derive(Serialize)]
pub struct RestoreResult {
    pub backup: Option<SnapshotInfo>,
    pub files: usize,
}

#[tauri::command]
pub fn restore_snapshot(state: State<AppState>, game: String, id: String) -> R<RestoreResult> {
    let reg = state.0.read().unwrap();
    let g = reg.game(&game).map_err(err)?;
    let (backup, files) = snapshot::restore(g, &id).map_err(err)?;
    Ok(RestoreResult { backup, files })
}

#[tauri::command]
pub fn launch_game(state: State<AppState>, game: String) -> R<Option<SnapshotInfo>> {
    let reg = state.0.read().unwrap();
    let g = reg.game(&game).map_err(err)?;
    launch::from_gui(g).map_err(err)
}

#[tauri::command]
pub fn open_path(path: String) -> R<()> {
    let p = PathBuf::from(&path);
    let target = if p.is_file() { p.parent().map(PathBuf::from).unwrap_or(p) } else { p };
    std::fs::create_dir_all(&target).ok();
    tauri_plugin_opener::open_path(target, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn open_url(url: String) -> R<()> {
    if !url.starts_with("https://") {
        return Err("only https links can be opened".into());
    }
    tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn catalog_list(state: State<'_, AppState>) -> R<catalog::Catalog> {
    let installed = {
        let reg = state.0.read().unwrap();
        reg.games
            .iter()
            .map(|g| (g.manifest.id.clone(), g.manifest.version.clone().unwrap_or_else(|| "0".into())))
            .collect()
    };
    catalog::list(installed).await.map_err(err)
}

#[tauri::command]
pub async fn catalog_install(state: State<'_, AppState>, id: String) -> R<catalog::CatalogEntry> {
    let entry = catalog::install(&id).await.map_err(err)?;
    *state.0.write().unwrap() = Registry::load();
    Ok(entry)
}

#[tauri::command]
pub fn plugin_uninstall(state: State<AppState>, id: String) -> R<()> {
    catalog::uninstall(&id).map_err(err)?;
    *state.0.write().unwrap() = Registry::load();
    Ok(())
}
