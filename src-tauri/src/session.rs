//! Session persistence: reopen the tabs that were open at last shutdown.

use std::path::Path;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

use crate::state::AppState;
use crate::tabs::{self, Target};

#[derive(Serialize, Deserialize, Clone)]
struct SessionEntry {
    url: String,
    active: bool,
}

fn session_path(config_dir: &Path) -> std::path::PathBuf {
    config_dir.join("session.json")
}

/// Persist the current tab set if it changed since the last save.
/// Called from `emit_tabs`, i.e. on every meaningful tab/URL change.
pub fn maybe_save(app: &AppHandle) {
    let state = app.state::<AppState>();
    let entries: Vec<SessionEntry> = {
        let store = state.lock_store();
        store
            .order
            .iter()
            .filter_map(|id| store.map.get(id))
            // Private tabs are never persisted.
            .filter(|t| !t.incognito)
            .map(|t| SessionEntry {
                url: t.target.display(),
                active: store.active == Some(t.id),
            })
            .collect()
    };
    if entries.is_empty() {
        return;
    }
    let Ok(raw) = serde_json::to_string(&entries) else {
        return;
    };
    let mut last = state.last_session.lock().expect("session poisoned");
    if *last == raw {
        return;
    }
    if std::fs::write(session_path(&state.config_dir), &raw).is_ok() {
        *last = raw;
    }
}

/// Restore the saved session. Returns the number of tabs restored.
pub fn restore(app: &AppHandle) -> usize {
    let state = app.state::<AppState>();
    let Ok(raw) = std::fs::read_to_string(session_path(&state.config_dir)) else {
        return 0;
    };
    let Ok(entries) = serde_json::from_str::<Vec<SessionEntry>>(&raw) else {
        return 0;
    };
    let mut count = 0;
    let mut active_id = None;
    for entry in &entries {
        let Some(target) = parse_target(&entry.url) else {
            continue;
        };
        if let Ok(id) = tabs::create_tab_impl(app, target) {
            count += 1;
            if entry.active {
                active_id = Some(id);
            }
        }
    }
    if let Some(id) = active_id {
        tabs::activate_impl(app, &state, id);
    }
    count
}

fn parse_target(url: &str) -> Option<Target> {
    if let Some(stem) = url.strip_prefix("illinor://") {
        return Some(match stem {
            "settings" => Target::internal_settings(),
            "downloads" => Target::internal_downloads(),
            "bookmarks" => Target::internal_bookmarks(),
            "history" => Target::internal_history(),
            // Restoring a warning page makes no sense; go to the new-tab page.
            "blocked" | "newtab" | "page" => Target::internal_newtab(),
            _ => Target::internal_newtab(),
        });
    }
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    Some(Target::External(parsed))
}
