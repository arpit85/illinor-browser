//! Opt-in browsing history. OFF by default; private tabs are never
//! recorded; only https page loads count. Stored as JSON in the config dir.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::state::AppState;

const MAX_ENTRIES: usize = 5000;

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub ts: u64,
}

fn history_path(config_dir: &Path) -> PathBuf {
    config_dir.join("history.json")
}

fn read(config_dir: &Path) -> Vec<HistoryEntry> {
    std::fs::read_to_string(history_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write(config_dir: &Path, entries: &[HistoryEntry]) {
    if let Ok(raw) = serde_json::to_string(entries) {
        let _ = std::fs::write(history_path(config_dir), raw);
    }
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Record a finished page load (called only for non-incognito tabs).
pub fn record(state: &AppState, url: &url::Url) {
    if !state.lock_settings().security.history_enabled {
        return;
    }
    if url.scheme() != "https" {
        return;
    }
    let url_s = url.to_string();
    let mut entries = read(&state.config_dir);
    if let Some(last) = entries.last_mut() {
        if last.url == url_s {
            last.ts = unix_now();
            write(&state.config_dir, &entries);
            return;
        }
    }
    entries.push(HistoryEntry {
        url: url_s,
        title: String::new(),
        ts: unix_now(),
    });
    if entries.len() > MAX_ENTRIES {
        let excess = entries.len() - MAX_ENTRIES;
        entries.drain(0..excess);
    }
    write(&state.config_dir, &entries);
}

/// Fill in the title for the most recent entry with this URL.
pub fn update_title(state: &AppState, url: &url::Url, title: &str) {
    if !state.lock_settings().security.history_enabled || title.is_empty() {
        return;
    }
    let mut entries = read(&state.config_dir);
    let url_s = url.to_string();
    if let Some(entry) = entries.iter_mut().rev().find(|e| e.url == url_s) {
        entry.title = title.to_string();
        write(&state.config_dir, &entries);
    }
}

#[tauri::command]
pub fn list_history(state: tauri::State<'_, AppState>) -> Vec<HistoryEntry> {
    let mut entries = read(&state.config_dir);
    entries.reverse();
    entries.truncate(500);
    entries
}

#[tauri::command]
pub fn clear_history(state: tauri::State<'_, AppState>) {
    write(&state.config_dir, &[]);
}
