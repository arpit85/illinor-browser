//! Persistent user settings (JSON in the app config directory).
//! Ported from the Tauri app; the `#[tauri::command]` wrappers are replaced
//! by CEF message-router / command-channel handlers in the engine.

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
    pub phishing_protection: bool,
    pub restore_session: bool,
    #[serde(default = "default_true")]
    pub tracker_blocking: bool,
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
