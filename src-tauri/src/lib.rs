pub mod archive;
pub mod catalog;
pub mod cli;
pub mod codec;
mod commands;
pub mod diff;
pub mod launch;
pub mod paths;
pub mod plugin;
pub mod saves;
pub mod snapshot;

use commands::AppState;
use std::sync::RwLock;

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .plugin(tauri_plugin_clipboard_manager::init())
        .manage(AppState(RwLock::new(plugin::Registry::load())))
        .invoke_handler(tauri::generate_handler![
            commands::overview,
            commands::reload_plugins,
            commands::load_save,
            commands::write_save,
            commands::take_snapshot,
            commands::list_snapshots,
            commands::set_snapshot_meta,
            commands::export_snapshot,
            commands::import_snapshot,
            commands::diff_states,
            commands::restore_snapshot,
            commands::launch_game,
            commands::open_path,
            commands::open_url,
            commands::catalog_list,
            commands::catalog_install,
            commands::plugin_uninstall,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
