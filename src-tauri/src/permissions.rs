//! Per-site web permissions (camera, microphone, geolocation, …).
//!
//! Policy: everything is **denied by default**. When a site requests a
//! capability it shows up as a pending request (toast + Settings page);
//! the user can then explicitly allow or deny it per host. Decisions are
//! stored in `site-permissions.json`; grants apply on the next request.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};
use tauri::webview::PermissionKind;

use crate::state::AppState;

pub type SiteRules = HashMap<String, HashMap<String, String>>;

fn rules_path(config_dir: &Path) -> PathBuf {
    config_dir.join("site-permissions.json")
}

fn read_rules(config_dir: &Path) -> SiteRules {
    std::fs::read_to_string(rules_path(config_dir))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

fn write_rules(config_dir: &Path, rules: &SiteRules) {
    if let Ok(raw) = serde_json::to_string_pretty(rules) {
        let _ = std::fs::write(rules_path(config_dir), raw);
    }
}

/// Stable string key for a permission kind (used in storage and the UI).
pub fn kind_key(kind: PermissionKind) -> &'static str {
    match kind {
        PermissionKind::Camera => "camera",
        PermissionKind::Microphone => "microphone",
        PermissionKind::Geolocation => "geolocation",
        PermissionKind::Notifications => "notifications",
        PermissionKind::ClipboardRead => "clipboard-read",
        PermissionKind::DisplayCapture => "display-capture",
        PermissionKind::Midi => "midi",
        _ => "other",
    }
}

/// Pending requests (host, kind) since app start, shown in Settings.
pub struct PermissionState {
    pub pending: Mutex<Vec<(String, String)>>,
}

impl Default for PermissionState {
    fn default() -> Self {
        Self {
            pending: Mutex::new(Vec::new()),
        }
    }
}

/// Decide a permission request synchronously (the platform handler cannot
/// prompt). Explicitly allowed kinds pass; everything else is denied and
/// recorded as a pending request for the user to review.
pub fn on_request(app: &AppHandle, webview: &tauri::Webview, kind: PermissionKind) -> bool {
    let state = app.state::<AppState>();
    let key = kind_key(kind);
    let host = webview
        .url()
        .ok()
        .and_then(|u| u.host_str().map(|h| h.to_lowercase()))
        .unwrap_or_default();
    if host.is_empty() {
        return false;
    }
    let rules = read_rules(&state.config_dir);
    match rules.get(&host).and_then(|h| h.get(key)).map(String::as_str) {
        Some("allow") => true,
        Some("deny") => false,
        _ => {
            // No rule yet: deny, remember, and tell the user.
            let mut pending = state.permissions.pending.lock().expect("permissions poisoned");
            let entry = (host.clone(), key.to_string());
            if !pending.contains(&entry) {
                pending.push(entry);
                drop(pending);
                let _ = app.emit(
                    "permission-request",
                    json!({ "host": host, "kind": key }),
                );
                let _ = app.emit(
                    "guard-event",
                    json!({"kind": "info", "from": host,
                           "to": format!("{host} asked for {key} access — review in Settings → Site permissions")}),
                );
            }
            false
        }
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SitePermissionsInfo {
    pub rules: SiteRules,
    pub pending: Vec<(String, String)>,
}

#[tauri::command]
pub fn list_site_permissions(state: tauri::State<'_, AppState>) -> SitePermissionsInfo {
    SitePermissionsInfo {
        rules: read_rules(&state.config_dir),
        pending: state
            .permissions
            .pending
            .lock()
            .expect("permissions poisoned")
            .clone(),
    }
}

/// Set or clear a per-site rule. decision: "allow" | "deny" | null (clear).
#[tauri::command]
pub fn set_site_permission(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    host: String,
    kind: String,
    decision: Option<String>,
) -> Result<SitePermissionsInfo, String> {
    let host = host.trim().to_lowercase();
    if host.is_empty() {
        return Err("host must not be empty".into());
    }
    let mut rules = read_rules(&state.config_dir);
    match decision.as_deref() {
        Some("allow") | Some("deny") => {
            rules
                .entry(host.clone())
                .or_default()
                .insert(kind.clone(), decision.unwrap());
        }
        None => {
            if let Some(h) = rules.get_mut(&host) {
                h.remove(&kind);
                if h.is_empty() {
                    rules.remove(&host);
                }
            }
        }
        Some(other) => return Err(format!("invalid decision: {other}")),
    }
    write_rules(&state.config_dir, &rules);
    // A decided request is no longer pending.
    state
        .permissions
        .pending
        .lock()
        .expect("permissions poisoned")
        .retain(|(h, k)| !(h == &host && k == &kind));
    let _ = app.emit("site-permissions-changed", json!({}));
    Ok(list_site_permissions(state))
}

#[tauri::command]
pub fn clear_pending_permissions(state: tauri::State<'_, AppState>) {
    state
        .permissions
        .pending
        .lock()
        .expect("permissions poisoned")
        .clear();
}
