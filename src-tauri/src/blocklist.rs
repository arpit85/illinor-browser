//! Offline phishing/malware domain protection.
//!
//! Checks every navigation's host against a local blocklist:
//!  - a small built-in seed list (includes test domains),
//!  - a downloaded community feed (URLhaus hostfile, abuse.ch),
//!  - a user-maintained `blocklist-custom.txt` in the config dir.
//!
//! The feed is refreshed in the background (startup + daily). Checking is
//! purely local — no browsing data ever leaves the machine.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::SystemTime;

use serde::Serialize;
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};

use crate::state::AppState;

/// Community phishing-domain blocklist (aggregates openphish.com,
/// phishtank.org and ipthreat.net); free, no API key, hostfile format.
const FEED_URL: &str = "https://malware-filter.gitlab.io/malware-filter/phishing-filter-hosts.txt";

/// Built-in seed entries. The two `*.test` domains let users verify the
/// protection works without visiting anything dangerous.
const SEED: &[&str] = &["malware.test", "phishing.test"];

#[derive(Default)]
pub struct Blocklist {
    downloaded: RwLock<HashSet<String>>,
    custom: RwLock<HashSet<String>>,
    updated_unix: RwLock<Option<u64>>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct BlocklistStatus {
    pub enabled: bool,
    pub entries: usize,
    pub updated_unix: Option<u64>,
    pub source: String,
}

/// Details of the most recent block for a tab, shown on the block page.
#[derive(Serialize, Clone)]
pub struct BlockInfo {
    pub url: String,
    pub reason: String,
}

impl Blocklist {
    pub fn load(config_dir: &Path) -> Self {
        let bl = Self::default();
        let cache = cache_path(config_dir);
        *bl.downloaded.write().expect("blocklist poisoned") = read_hosts_file(&cache);
        *bl.custom.write().expect("blocklist poisoned") = read_hosts_file(&custom_path(config_dir));
        *bl.updated_unix.write().expect("blocklist poisoned") = std::fs::metadata(&cache)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        bl
    }

    pub fn is_blocked(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_lowercase();
        if host.is_empty() {
            return false;
        }
        // Match the host and each parent domain (evil.example.com -> example.com).
        let mut candidate = host.as_str();
        loop {
            if SEED.contains(&candidate)
                || self.downloaded.read().expect("blocklist poisoned").contains(candidate)
                || self.custom.read().expect("blocklist poisoned").contains(candidate)
            {
                return true;
            }
            match candidate.split_once('.') {
                Some((_, rest)) => candidate = rest,
                None => return false,
            }
        }
    }

    pub fn status(&self, enabled: bool) -> BlocklistStatus {
        let entries = SEED.len()
            + self.downloaded.read().expect("blocklist poisoned").len()
            + self.custom.read().expect("blocklist poisoned").len();
        BlocklistStatus {
            enabled,
            entries,
            updated_unix: *self.updated_unix.read().expect("blocklist poisoned"),
            source: FEED_URL.to_string(),
        }
    }
}

fn cache_path(config_dir: &Path) -> PathBuf {
    config_dir.join("blocklist-feed.txt")
}

fn custom_path(config_dir: &Path) -> PathBuf {
    config_dir.join("blocklist-custom.txt")
}

fn parse_hosts(raw: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Support hostfile format ("127.0.0.1 host") and plain "host" lines.
        let host = line.split_whitespace().last().unwrap_or("");
        let host = host.trim_end_matches('.').to_lowercase();
        if host.contains('.') && host != "localhost" && !host.ends_with(".local") {
            out.insert(host);
        }
    }
    out
}

fn read_hosts_file(path: &Path) -> HashSet<String> {
    std::fs::read_to_string(path)
        .map(|raw| parse_hosts(&raw))
        .unwrap_or_default()
}

/// Returns a block reason if `url` points at a blocklisted host.
/// Skips non-web schemes, the disabled setting, and session bypasses.
pub fn check(state: &AppState, url: &url::Url) -> Option<String> {
    if !state.lock_settings().security.phishing_protection {
        return None;
    }
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?;
    if state
        .session_allow_hosts
        .lock()
        .expect("allow hosts poisoned")
        .contains(&host.trim_end_matches('.').to_lowercase())
    {
        return None;
    }
    if state.blocklist.is_blocked(host) {
        Some(format!(
            "{host} appears on the phishing/malware blocklist"
        ))
    } else {
        None
    }
}

/// Download the feed and swap it in. Failures keep the previous list.
pub fn refresh(app: AppHandle) {
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        match fetch() {
            Ok((body, count)) => {
                if let Err(e) = std::fs::write(cache_path(&state.config_dir), &body) {
                    tracing::warn!("cannot write blocklist cache: {e}");
                    return;
                }
                *state.blocklist.downloaded.write().expect("blocklist poisoned") =
                    parse_hosts(&body);
                *state.blocklist.updated_unix.write().expect("blocklist poisoned") =
                    SystemTime::now()
                        .duration_since(SystemTime::UNIX_EPOCH)
                        .ok()
                        .map(|d| d.as_secs());
                let _ = app.emit("blocklist-updated", json!({ "entries": count }));
            }
            Err(e) => {
                tracing::warn!("blocklist refresh failed: {e}");
                let _ = app.emit("blocklist-update-failed", json!({ "error": e }));
            }
        }
    });
}

fn fetch() -> Result<(String, usize), String> {
    let mut resp = ureq::get(FEED_URL)
        .header("User-Agent", "illinor-browser/0.1 (blocklist updater)")
        .call()
        .map_err(|e| format!("download failed: {e}"))?;
    let body = resp
        .body_mut()
        .read_to_string()
        .map_err(|e| format!("read failed: {e}"))?;
    let count = parse_hosts(&body).len();
    if count < 100 {
        return Err(format!("feed looks truncated ({count} entries)"));
    }
    Ok((body, count))
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn blocklist_status(state: tauri::State<'_, AppState>) -> BlocklistStatus {
    let enabled = state.lock_settings().security.phishing_protection;
    state.blocklist.status(enabled)
}

#[tauri::command]
pub fn blocklist_update_now(app: AppHandle, state: tauri::State<'_, AppState>) -> BlocklistStatus {
    refresh(app);
    let enabled = state.lock_settings().security.phishing_protection;
    state.blocklist.status(enabled)
}
