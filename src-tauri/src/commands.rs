//! Thin Tauri command handlers. All logic lives in testable modules.

use crate::cache::Cache;
use crate::ctl::Ctl;
use crate::db::{self, Destination, FileRec, Install};
use crate::install::{self, Outcome, Preview};
use crate::paths::Res;
use crate::restore::{self, Policy, UndoPlan};
use crate::{scripts, updater};
use crate::store::Store;
use crate::verify::{self, VerifyReport};
use rusqlite::Connection;
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, State};

pub struct AppState {
    pub db: Mutex<Connection>,
    pub store: Store,
    pub cache: Cache,
    pub tmp: PathBuf,
    pub cancel: Arc<AtomicBool>,
}

#[derive(Serialize)]
pub struct DestinationView {
    #[serde(flatten)]
    pub destination: Destination,
    pub installs: Vec<Install>,
}

/// Run blocking work off the main thread so the UI stays responsive.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Res<T> + Send + 'static) -> Res<T> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| format!("Internal error: {e}"))?
}

fn progress_emitter(app: AppHandle) -> impl Fn(crate::ctl::Progress) {
    move |p| {
        let _ = app.emit("progress", p);
    }
}

#[tauri::command]
pub async fn preview(state: State<'_, Arc<AppState>>, source: String,
    destination: String,
    subdir: Option<String>,
    rename: Option<String>,
    name: String,
    replace: Option<String>,
) -> Res<Preview> {
    let s = state.inner().clone();
    blocking(move || {
        let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        install::preview(&conn, &s.tmp, Path::new(&destination), Path::new(&source), subdir.as_deref().unwrap_or(""), rename.as_deref().unwrap_or(""), &name, replace.as_deref())
    })
    .await
}

#[tauri::command]
pub async fn install(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    source: String,
    destination: String,
    subdir: Option<String>,
    rename: Option<String>,
    name: String,
    version: String,
    replace: Option<String>,
) -> Res<Outcome> {
    let s = state.inner().clone();
    s.cancel.store(false, Ordering::SeqCst);
    blocking(move || {
        let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        let progress = progress_emitter(app);
        let ctl = Ctl { cancel: &s.cancel, progress: &progress, crash_after: None };
        install::install(
            &conn, &s.store, &s.cache, &s.tmp, Path::new(&destination), Path::new(&source), subdir.as_deref().unwrap_or(""), rename.as_deref().unwrap_or(""), &name, &version, replace.as_deref(), &ctl,
        )
    })
    .await
}

#[tauri::command]
pub async fn list_installed(state: State<'_, Arc<AppState>>) -> Res<Vec<DestinationView>> {
    let s = state.inner().clone();
    blocking(move || {
        let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        db::destinations(&conn)?
            .into_iter()
            .map(|d| Ok(DestinationView { installs: db::installs_for(&conn, d.id)?, destination: d }))
            .collect()
    })
    .await
}

#[tauri::command]
pub async fn install_files(state: State<'_, Arc<AppState>>, install_id: String) -> Res<Vec<FileRec>> {
    let s = state.inner().clone();
    blocking(move || {
        let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        db::files_for(&conn, &install_id)
    })
    .await
}

/// `kind`: "uninstall" | "rollback" (id = install id) or "restore" (id = destination id).
#[tauri::command]
pub async fn plan_undo(state: State<'_, Arc<AppState>>, kind: String, id: String) -> Res<UndoPlan> {
    let s = state.inner().clone();
    blocking(move || {
        let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        restore::plan(&conn, &kind, &id)
    })
    .await
}

#[tauri::command]
pub async fn run_undo(
    app: AppHandle,
    state: State<'_, Arc<AppState>>,
    kind: String,
    id: String,
    policy: Policy,
) -> Res<()> {
    let s = state.inner().clone();
    s.cancel.store(false, Ordering::SeqCst);
    blocking(move || {
        let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        let progress = progress_emitter(app);
        let ctl = Ctl { cancel: &s.cancel, progress: &progress, crash_after: None };
        restore::run(&conn, &s.store, &kind, &id, policy, &ctl)
    })
    .await
}

#[tauri::command]
pub fn cancel_operation(state: State<'_, Arc<AppState>>) {
    state.cancel.store(true, Ordering::SeqCst);
}

#[tauri::command]
pub async fn verify_install(state: State<'_, Arc<AppState>>, install_id: String) -> Res<VerifyReport> {
    let s = state.inner().clone();
    blocking(move || {
        let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        verify::verify(&conn, &install_id)
    })
    .await
}

#[tauri::command]
pub fn cache_size(state: State<'_, Arc<AppState>>) -> u64 {
    state.cache.size()
}

#[derive(Serialize)]
pub struct ClearResult {
    pub removed: usize,
    pub bytes: u64,
}

/// Delete cached sources no applied install needs. Backups are never touched.
#[tauri::command]
pub async fn clear_cache(state: State<'_, Arc<AppState>>) -> Res<ClearResult> {
    let s = state.inner().clone();
    blocking(move || {
        let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?;
        let (removed, bytes) = s.cache.clear_unused(&conn)?;
        Ok(ClearResult { removed, bytes })
    })
    .await
}

// ---------------- game folder, scripts, GitHub updates ----------------

/// Open a known game folder in the file manager. Only folders ModPatcher has installed into can be opened.
#[tauri::command]
pub async fn open_folder(state: State<'_, Arc<AppState>>, destination_id: i64) -> Res<()> {
    let s = state.inner().clone();
    blocking(move || {
        let path = {
            let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?;
            db::destination_by_id(&conn, destination_id)?.path
        };
        if !Path::new(&path).is_dir() {
            return Err(format!("The game folder '{path}' no longer exists. Check the drive is connected."));
        }
        let opener = if cfg!(windows) { "explorer" } else if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
        // Explorer reports exit code 1 even on success, so only a failure to start is an error.
        std::process::Command::new(opener)
            .arg(&path)
            .spawn()
            .map_err(|e| format!("Could not open '{path}': {e}. Open it from File Explorer instead."))?;
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn list_scripts(state: State<'_, Arc<AppState>>, destination_id: i64) -> Res<Vec<scripts::Script>> {
    let s = state.inner().clone();
    blocking(move || { let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?; scripts::list(&conn, destination_id) }).await
}

#[tauri::command]
pub async fn save_script(
    state: State<'_, Arc<AppState>>, id: Option<i64>, destination_id: i64, name: String, command: String, args: String,
) -> Res<i64> {
    let s = state.inner().clone();
    blocking(move || { let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?; scripts::save(&conn, id, destination_id, &name, &command, &args) }).await
}

#[tauri::command]
pub async fn delete_script(state: State<'_, Arc<AppState>>, id: i64) -> Res<()> {
    let s = state.inner().clone();
    blocking(move || { let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?; scripts::delete(&conn, id) }).await
}

/// Launch a saved script; returns the process id.
#[tauri::command]
pub async fn run_script(state: State<'_, Arc<AppState>>, id: i64) -> Res<u32> {
    let s = state.inner().clone();
    blocking(move || { let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?; scripts::run(&conn, id) }).await
}

#[tauri::command]
pub async fn list_links(state: State<'_, Arc<AppState>>) -> Res<Vec<updater::Link>> {
    let s = state.inner().clone();
    blocking(move || { let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?; updater::links(&conn) }).await
}

#[tauri::command]
pub async fn link_github(state: State<'_, Arc<AppState>>, destination_id: i64, patch_name: String, repo: String, pattern: String, auto: bool) -> Res<()> {
    let s = state.inner().clone();
    blocking(move || { let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?; updater::link_set(&conn, destination_id, &patch_name, &repo, &pattern, auto) }).await
}

#[tauri::command]
pub async fn unlink_github(state: State<'_, Arc<AppState>>, destination_id: i64, patch_name: String) -> Res<()> {
    let s = state.inner().clone();
    blocking(move || { let conn = s.db.lock().map_err(|_| "Database lock poisoned".to_string())?; updater::link_remove(&conn, destination_id, &patch_name) }).await
}

/// Ask GitHub about every linked patch. Called when the app starts and on demand.
#[tauri::command]
pub async fn check_updates(state: State<'_, Arc<AppState>>) -> Res<Vec<updater::UpdateStatus>> {
    let s = state.inner().clone();
    blocking(move || updater::check_all(&s.db)).await
}

#[tauri::command]
pub async fn apply_update(app: AppHandle, state: State<'_, Arc<AppState>>, destination_id: i64, patch_name: String) -> Res<Outcome> {
    let s = state.inner().clone();
    s.cancel.store(false, Ordering::SeqCst);
    blocking(move || {
        let progress = progress_emitter(app);
        let ctl = Ctl { cancel: &s.cancel, progress: &progress, crash_after: None };
        updater::apply(&s.db, &s.store, &s.cache, &s.tmp, destination_id, &patch_name, &ctl)
    })
    .await
}
