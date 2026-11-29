pub mod cache;
pub mod commands;
pub mod ctl;
pub mod db;
pub mod install;
pub mod paths;
pub mod restore;
pub mod scripts;
pub mod store;
pub mod updater;
pub mod verify;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use tauri::Manager;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_process::init())
        .setup(|app| {
            let dir = app.path().app_data_dir()?;
            std::fs::create_dir_all(&dir)?;
            let tmp = dir.join("tmp");
            let _ = std::fs::remove_dir_all(&tmp); // leftovers from a crash
            std::fs::create_dir_all(&tmp)?;
            let conn = db::open(&dir.join("modpatcher.db"))?;
            let store = store::Store::new(dir.join("blobs"))?;
            let cache = cache::Cache::new(dir.join("sources"))?;
            // Finish the undo of any install interrupted by a crash.
            if let Err(e) = restore::recover(&conn, &store) {
                eprintln!("startup recovery: {e}");
            }
            app.manage(Arc::new(commands::AppState {
                db: Mutex::new(conn),
                store,
                cache,
                tmp,
                cancel: Arc::new(AtomicBool::new(false)),
            }));
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            commands::preview,
            commands::install,
            commands::list_installed,
            commands::install_files,
            commands::plan_undo,
            commands::run_undo,
            commands::cancel_operation,
            commands::verify_install,
            commands::cache_size,
            commands::clear_cache,
            commands::open_folder,
            commands::list_scripts,
            commands::save_script,
            commands::delete_script,
            commands::run_script,
            commands::list_links,
            commands::link_github,
            commands::unlink_github,
            commands::check_updates,
            commands::apply_update,
        ])
        .run(tauri::generate_context!())
        .expect("error while running ModPatcher");
}
