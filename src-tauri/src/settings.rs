//! Persistent user settings (stored as JSON in the app config directory).

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone)]
pub struct SearchEngine {
    pub name: String,
    /// URL template; `%s` is replaced by the URL-encoded query.
    pub template: String,
    pub builtin: bool,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct TorSettings {
    pub enabled: bool,
    /// Local port for the embedded SOCKS5 listener (Tor entry point).
    pub socks_port: u16,
}

fn default_true() -> bool {
    true
}

#[derive(Serialize, Deserialize, Clone)]
pub struct SecuritySettings {
    /// Offline phishing/malware domain blocklist checks.
    pub phishing_protection: bool,
    /// Reopen the tabs that were open when the browser was closed.
    pub restore_session: bool,
    /// Block known tracker domains at the webview network layer.
    #[serde(default = "default_true")]
    pub tracker_blocking: bool,
    /// Record browsing history locally. OFF by default (opt-in).
    #[serde(default)]
    pub history_enabled: bool,
}

impl Default for SecuritySettings {
    fn default() -> Self {
        Self {
            phishing_protection: true,
            restore_session: true,
            tracker_blocking: true,
            history_enabled: false,
        }
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Settings {
    pub default_search_engine: String,
    pub search_engines: Vec<SearchEngine>,
    pub tor: TorSettings,
    pub enabled_plugins: Vec<String>,
    #[serde(default)]
    pub security: SecuritySettings,
}

impl Default for Settings {
    fn default() -> Self {
        let engine = |name: &str, template: &str| SearchEngine {
            name: name.to_string(),
            template: template.to_string(),
            builtin: true,
        };
        Self {
            default_search_engine: "DuckDuckGo".to_string(),
            search_engines: vec![
                engine("DuckDuckGo", "https://duckduckgo.com/?q=%s"),
                engine("Brave", "https://search.brave.com/search?q=%s"),
                engine("Startpage", "https://www.startpage.com/sp/search?query=%s"),
                engine("Kagi", "https://kagi.com/search?q=%s"),
                engine("Google", "https://www.google.com/search?q=%s"),
                engine("Bing", "https://www.bing.com/search?q=%s"),
            ],
            tor: TorSettings {
                enabled: false,
                // Deliberately not 9050 so we don't clash with a system Tor daemon.
                socks_port: 19050,
            },
            enabled_plugins: Vec::new(),
            security: SecuritySettings::default(),
        }
    }
}

fn settings_path(config_dir: &Path) -> PathBuf {
    config_dir.join("settings.json")
}

pub fn load(config_dir: &Path) -> Settings {
    let path = settings_path(config_dir);
    match std::fs::read_to_string(&path) {
        Ok(raw) => match serde_json::from_str::<Settings>(&raw) {
            Ok(mut s) => {
                // Forward-fill any engines introduced after the user's settings file
                // was written, so upgrades don't hide new built-ins.
                let defaults = Settings::default();
                for d in defaults.search_engines {
                    if !s.search_engines.iter().any(|e| e.name == d.name) {
                        s.search_engines.push(d);
                    }
                }
                s
            }
            Err(_) => Settings::default(),
        },
        Err(_) => {
            let s = Settings::default();
            let _ = save(config_dir, &s);
            s
        }
    }
}

pub fn save(config_dir: &Path, settings: &Settings) -> std::io::Result<()> {
    let raw = serde_json::to_string_pretty(settings)?;
    std::fs::write(settings_path(config_dir), raw)
}

#[tauri::command]
pub fn get_settings(state: tauri::State<'_, crate::state::AppState>) -> Settings {
    state.lock_settings().clone()
}

#[tauri::command]
pub fn set_default_search_engine(
    state: tauri::State<'_, crate::state::AppState>,
    name: String,
) -> Result<Settings, String> {
    let mut settings = state.lock_settings();
    if !settings.search_engines.iter().any(|e| e.name == name) {
        return Err(format!("Unknown search engine: {name}"));
    }
    settings.default_search_engine = name;
    save(&state.config_dir, &settings).map_err(|e| e.to_string())?;
    Ok(settings.clone())
}

#[tauri::command]
pub fn upsert_search_engine(
    state: tauri::State<'_, crate::state::AppState>,
    name: String,
    template: String,
) -> Result<Settings, String> {
    let name = name.trim().to_string();
    let template = template.trim().to_string();
    if name.is_empty() {
        return Err("Engine name must not be empty".into());
    }
    if !template.contains("%s") {
        return Err("Template must contain %s where the query should go".into());
    }
    url::Url::parse(&template.replace("%s", "test")).map_err(|e| format!("Invalid URL: {e}"))?;

    let mut settings = state.lock_settings();
    match settings.search_engines.iter_mut().find(|e| e.name == name) {
        Some(existing) if existing.builtin => {
            return Err(format!("{name} is a built-in engine and cannot be replaced"))
        }
        Some(existing) => existing.template = template,
        None => settings.search_engines.push(SearchEngine {
            name,
            template,
            builtin: false,
        }),
    }
    save(&state.config_dir, &settings).map_err(|e| e.to_string())?;
    Ok(settings.clone())
}

#[tauri::command]
pub fn update_security(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::state::AppState>,
    phishing_protection: Option<bool>,
    restore_session: Option<bool>,
    tracker_blocking: Option<bool>,
    history_enabled: Option<bool>,
) -> Result<Settings, String> {
    let mut settings = state.lock_settings();
    if let Some(v) = phishing_protection {
        settings.security.phishing_protection = v;
    }
    if let Some(v) = restore_session {
        settings.security.restore_session = v;
    }
    if let Some(v) = tracker_blocking {
        settings.security.tracker_blocking = v;
        crate::tracker::apply_toggle(&app, v);
    }
    if let Some(v) = history_enabled {
        settings.security.history_enabled = v;
    }
    save(&state.config_dir, &settings).map_err(|e| e.to_string())?;
    Ok(settings.clone())
}

#[tauri::command]
pub fn remove_search_engine(
    state: tauri::State<'_, crate::state::AppState>,
    name: String,
) -> Result<Settings, String> {
    let mut settings = state.lock_settings();
    let Some(pos) = settings.search_engines.iter().position(|e| e.name == name) else {
        return Err(format!("Unknown search engine: {name}"));
    };
    if settings.search_engines[pos].builtin {
        return Err("Built-in engines cannot be removed".into());
    }
    settings.search_engines.remove(pos);
    if settings.default_search_engine == name {
        settings.default_search_engine = settings
            .search_engines
            .first()
            .map(|e| e.name.clone())
            .unwrap_or_default();
    }
    save(&state.config_dir, &settings).map_err(|e| e.to_string())?;
    Ok(settings.clone())
}
