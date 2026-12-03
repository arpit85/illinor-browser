//! Bookmarks: a simple JSON list in the config dir, managed via the
//! address-bar star or `illinor://bookmarks`.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};

use crate::state::AppState;

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    pub added_unix: u64,
}

fn bookmarks_path(config_dir: &Path) -> PathBuf {
    config_dir.join("bookmarks.json")
}

fn read(config_dir: &Path) -> Vec<Bookmark> {
    std::fs::read_to_string(bookmarks_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write(config_dir: &Path, bookmarks: &[Bookmark]) {
    if let Ok(raw) = serde_json::to_string_pretty(bookmarks) {
        let _ = std::fs::write(bookmarks_path(config_dir), raw);
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn emit_changed(app: &AppHandle) {
    let _ = app.emit("bookmarks-changed", json!({}));
}

/// Add (or re-title) a bookmark. Used by the command and the native menu.
pub fn add(app: &AppHandle, url: &str, title: &str) -> Vec<Bookmark> {
    let state = app.state::<AppState>();
    let mut bookmarks = read(&state.config_dir);
    bookmarks.retain(|b| b.url != url);
    bookmarks.insert(
        0,
        Bookmark {
            url: url.to_string(),
            title: title.to_string(),
            added_unix: unix_now(),
        },
    );
    write(&state.config_dir, &bookmarks);
    emit_changed(app);
    bookmarks
}

#[tauri::command]
pub fn list_bookmarks(state: tauri::State<'_, AppState>) -> Vec<Bookmark> {
    read(&state.config_dir)
}

#[tauri::command]
pub fn add_bookmark(
    app: AppHandle,
    url: String,
    title: Option<String>,
) -> Result<Vec<Bookmark>, String> {
    if !url.starts_with("https://") {
        return Err("Only HTTPS pages can be bookmarked".into());
    }
    Ok(add(&app, &url, title.as_deref().unwrap_or(&url)))
}

#[tauri::command]
pub fn remove_bookmark(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    url: String,
) -> Vec<Bookmark> {
    let mut bookmarks = read(&state.config_dir);
    bookmarks.retain(|b| b.url != url);
    write(&state.config_dir, &bookmarks);
    emit_changed(&app);
    bookmarks
}

#[tauri::command]
pub fn is_bookmarked(state: tauri::State<'_, AppState>, url: String) -> bool {
    read(&state.config_dir).iter().any(|b| b.url == url)
}
