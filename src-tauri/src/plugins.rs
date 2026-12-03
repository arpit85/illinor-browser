//! Sandboxed plugin system (WebExtension-inspired).
//!
//! A plugin is a directory under `<config>/plugins/<id>/` containing a
//! `plugin.json` manifest:
//!
//! ```json
//! {
//!   "id": "my-plugin",
//!   "name": "My Plugin",
//!   "version": "1.0.0",
//!   "description": "…",
//!   "permissions": ["tabs", "storage", "notifications", "activeTab", "content.css"],
//!   "main": "main.js",          // optional: runs in a sandboxed iframe in the chrome UI
//!   "content_css": "style.css"  // optional: injected into every page (needs "content.css")
//! }
//! ```
//!
//! `main.js` runs inside a `<iframe sandbox="allow-scripts">` with no DOM
//! access to the browser chrome; it talks to the host via a postMessage
//! bridge (`illinor.call(method, params)`), and every method is gated behind
//! a permission declared in the manifest. See docs/PLUGINS.md.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

use crate::state::AppState;
use crate::tabs;

#[derive(Serialize, Deserialize, Clone)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    pub main: Option<String>,
    pub content_css: Option<String>,
    #[serde(default)]
    pub content_scripts: Vec<ContentScript>,
}

/// A WebExtension-style content script entry.
#[derive(Serialize, Deserialize, Clone)]
pub struct ContentScript {
    /// Match patterns like "https://*.example.com/*" or "*://*/*".
    pub matches: Vec<String>,
    pub js: Option<String>,
    pub css: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginInfo {
    pub manifest: PluginManifest,
    pub enabled: bool,
    pub has_main: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PluginSource {
    pub manifest: PluginManifest,
    pub main_js: Option<String>,
}

pub fn plugins_dir(config_dir: &Path) -> PathBuf {
    config_dir.join("plugins")
}

/// Plugin ids end up in file paths, so keep them strictly safe.
fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// A manifest-declared file name must be a plain relative file name.
fn valid_file(name: &str) -> bool {
    !name.is_empty()
        && !name.contains("..")
        && !name.contains('/')
        && !name.contains('\\')
}

pub fn load_manifest(dir: &Path) -> Option<PluginManifest> {
    let raw = std::fs::read_to_string(dir.join("plugin.json")).ok()?;
    let manifest: PluginManifest = serde_json::from_str(&raw).ok()?;
    if !valid_id(&manifest.id) {
        return None;
    }
    if let Some(f) = &manifest.main {
        if !valid_file(f) {
            return None;
        }
    }
    if let Some(f) = &manifest.content_css {
        if !valid_file(f) {
            return None;
        }
    }
    for cs in &manifest.content_scripts {
        if cs.matches.is_empty() {
            return None;
        }
        if let Some(f) = &cs.js {
            if !valid_file(f) {
                return None;
            }
        }
        if let Some(f) = &cs.css {
            if !valid_file(f) {
                return None;
            }
        }
    }
    Some(manifest)
}

pub fn scan(config_dir: &Path, enabled: &[String]) -> Vec<PluginInfo> {
    let dir = plugins_dir(config_dir);
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            if let Some(manifest) = load_manifest(&path) {
                out.push(PluginInfo {
                    enabled: enabled.contains(&manifest.id),
                    has_main: manifest.main.is_some(),
                    manifest,
                });
            }
        }
    }
    out.sort_by(|a, b| a.manifest.name.cmp(&b.manifest.name));
    out
}

/// On first run, copy the example plugins shipped with the repo into the
/// user's config dir so there is something to play with.
pub fn install_bundled_plugins(config_dir: &Path) {
    let bundled = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("plugins");
    let dest_root = plugins_dir(config_dir);
    let Ok(entries) = std::fs::read_dir(&bundled) else {
        return; // release builds don't ship the repo directory
    };
    for entry in entries.flatten() {
        let src = entry.path();
        if !src.is_dir() {
            continue;
        }
        let Some(name) = src.file_name() else { continue };
        let dest = dest_root.join(name);
        if dest.exists() {
            continue;
        }
        let _ = copy_dir(&src, &dest);
    }
}

fn copy_dir(src: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dest.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Content injection (content_css + content_scripts with match patterns)
// ---------------------------------------------------------------------------

/// WebExtension-style match pattern: `<scheme>://<host>/<path>`.
/// `*` scheme matches http+https; host `*` matches all, `*.d` matches d and
/// subdomains; path supports `*` wildcards.
pub fn matches_pattern(pattern: &str, url: &url::Url) -> bool {
    let Some((scheme_pat, rest)) = pattern.split_once("://") else {
        return false;
    };
    let scheme_ok = match scheme_pat {
        "*" => matches!(url.scheme(), "http" | "https"),
        s => s == url.scheme(),
    };
    if !scheme_ok {
        return false;
    }
    let (host_pat, path_pat) = match rest.split_once('/') {
        Some((h, p)) => (h, format!("/{p}")),
        None => (rest, "/*".to_string()),
    };
    let host = url.host_str().unwrap_or("").to_lowercase();
    let host_pat = host_pat.to_lowercase();
    let host_ok = if host_pat == "*" {
        true
    } else if let Some(suffix) = host_pat.strip_prefix("*.") {
        host == suffix || host.ends_with(&format!(".{suffix}"))
    } else {
        host == host_pat
    };
    if !host_ok {
        return false;
    }
    glob_match(&path_pat, url.path())
}

/// `*` matches any (possibly empty) sequence; everything else is literal.
fn glob_match(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut pi, mut ti) = (0usize, 0usize);
    let (mut star, mut star_t) = (usize::MAX, 0usize);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = pi;
            star_t = ti;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            star_t += 1;
            ti = star_t;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn style_injection(element_id: &str, css: &str) -> String {
    format!(
        "(function(){{var css={css};var s=document.getElementById({id});\
         if(!s){{s=document.createElement('style');s.id={id};\
         (document.head||document.documentElement).appendChild(s);}}s.textContent=css;}})();",
        css = serde_json::to_string(css).unwrap_or_else(|_| "null".into()),
        id = serde_json::to_string(element_id).unwrap_or_else(|_| "null".into()),
    )
}

fn script_injection(plugin_id: &str, source: &str) -> String {
    format!(
        "try{{(function(){{\n{source}\n}})();}}catch(e){{console.error({tag}, e);}}",
        source = source,
        tag = serde_json::to_string(&format!("[illinor plugin: {plugin_id}]"))
            .unwrap_or_else(|_| "\"plugin\"".into()),
    )
}

/// Combined JS injected into a page after load: global `content_css` plus
/// every enabled plugin's content scripts whose patterns match `url`.
pub fn content_injection(
    config_dir: &Path,
    settings: &crate::settings::Settings,
    url: &url::Url,
) -> Option<String> {
    let mut js = String::new();
    for info in scan(config_dir, &settings.enabled_plugins) {
        if !info.enabled {
            continue;
        }
        let manifest = &info.manifest;
        let dir = plugins_dir(config_dir).join(&manifest.id);

        // Global declarative CSS (applies to every page).
        if let Some(file) = &manifest.content_css {
            if manifest.permissions.iter().any(|p| p == "content.css") {
                if let Ok(css) = std::fs::read_to_string(dir.join(file)) {
                    let id = format!("illinor-plugin-css-{}", manifest.id);
                    js.push_str(&style_injection(&id, &css));
                }
            }
        }

        // Matched content scripts.
        for (n, cs) in manifest.content_scripts.iter().enumerate() {
            if !cs.matches.iter().any(|m| matches_pattern(m, url)) {
                continue;
            }
            if let Some(file) = &cs.css {
                if manifest.permissions.iter().any(|p| p == "content.css") {
                    if let Ok(css) = std::fs::read_to_string(dir.join(file)) {
                        let id = format!("illinor-plugin-css-{}-{n}", manifest.id);
                        js.push_str(&style_injection(&id, &css));
                    }
                }
            }
            if let Some(file) = &cs.js {
                if manifest.permissions.iter().any(|p| p == "content.script") {
                    if let Ok(source) = std::fs::read_to_string(dir.join(file)) {
                        js.push_str(&script_injection(&manifest.id, &source));
                    }
                }
            }
        }
    }
    if js.is_empty() {
        None
    } else {
        Some(js)
    }
}

// ---------------------------------------------------------------------------
// Permission-gated plugin host API
// ---------------------------------------------------------------------------

fn required_permission(method: &str) -> Option<&'static str> {
    match method {
        "tabs.list" | "tabs.activate" | "tabs.navigate" => Some("tabs"),
        "activeTab.injectCSS" => Some("activeTab"),
        "storage.get" | "storage.set" => Some("storage"),
        "notify" => Some("notifications"),
        _ => None,
    }
}

fn storage_file(config_dir: &Path, id: &str) -> PathBuf {
    config_dir
        .join("plugin-storage")
        .join(format!("{id}.json"))
}

fn read_storage(config_dir: &Path, id: &str) -> Value {
    std::fs::read_to_string(storage_file(config_dir, id))
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_else(|| json!({}))
}

fn write_storage(config_dir: &Path, id: &str, value: &Value) -> Result<(), String> {
    let file = storage_file(config_dir, id);
    if let Some(parent) = file.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    std::fs::write(&file, serde_json::to_string_pretty(value).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn list_plugins(state: tauri::State<'_, AppState>) -> Vec<PluginInfo> {
    let settings = state.lock_settings();
    scan(&state.config_dir, &settings.enabled_plugins)
}

#[tauri::command]
pub fn set_plugin_enabled(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    enabled: bool,
) -> Result<(), String> {
    if !valid_id(&id) {
        return Err("Invalid plugin id".into());
    }
    {
        let mut settings = state.lock_settings();
        if enabled {
            if !settings.enabled_plugins.contains(&id) {
                settings.enabled_plugins.push(id.clone());
            }
        } else {
            settings.enabled_plugins.retain(|p| p != &id);
        }
        crate::settings::save(&state.config_dir, &settings).map_err(|e| e.to_string())?;
    }
    let _ = app.emit("plugins-changed", json!({}));
    Ok(())
}

#[tauri::command]
pub fn plugin_source(
    state: tauri::State<'_, AppState>,
    id: String,
) -> Result<PluginSource, String> {
    if !valid_id(&id) {
        return Err("Invalid plugin id".into());
    }
    let settings = state.lock_settings();
    if !settings.enabled_plugins.contains(&id) {
        return Err("Plugin is not enabled".into());
    }
    let dir = plugins_dir(&state.config_dir).join(&id);
    let manifest = load_manifest(&dir).ok_or("Plugin manifest not found or invalid")?;
    let main_js = match &manifest.main {
        Some(file) => Some(
            std::fs::read_to_string(dir.join(file))
                .map_err(|e| format!("Cannot read plugin main: {e}"))?,
        ),
        None => None,
    };
    Ok(PluginSource { manifest, main_js })
}

#[tauri::command]
pub async fn plugin_call(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: String,
    method: String,
    params: Value,
) -> Result<Value, String> {
    if !valid_id(&id) {
        return Err("Invalid plugin id".into());
    }
    let manifest = {
        let settings = state.lock_settings();
        if !settings.enabled_plugins.contains(&id) {
            return Err("Plugin is not enabled".into());
        }
        load_manifest(&plugins_dir(&state.config_dir).join(&id))
            .ok_or("Plugin manifest not found or invalid")?
    };
    let permission = required_permission(&method)
        .ok_or_else(|| format!("Unknown plugin API method: {method}"))?;
    if !manifest.permissions.iter().any(|p| p == permission) {
        return Err(format!(
            "Plugin “{id}” lacks the required “{permission}” permission"
        ));
    }

    match method.as_str() {
        "tabs.list" => {
            let store = state.lock_store();
            let tabs = tabs::snapshot(&store);
            Ok(serde_json::to_value(tabs).map_err(|e| e.to_string())?)
        }
        "tabs.activate" => {
            let tab_id = params
                .get("id")
                .and_then(Value::as_u64)
                .ok_or("missing param: id")?;
            tabs::activate_impl(&app, &state, tab_id);
            tabs::emit_tabs(&app);
            Ok(Value::Null)
        }
        "tabs.navigate" => {
            let input = params
                .get("input")
                .and_then(Value::as_str)
                .ok_or("missing param: input")?
                .to_string();
            let tab_id = params.get("id").and_then(Value::as_u64);
            let id = match tab_id {
                Some(id) => id,
                None => state.lock_store().active.ok_or("No active tab")?,
            };
            // Reuse the same code path as the address bar.
            tabs::navigate_pub(&app, &state, id, &input)
                .map(|_| Value::Null)
        }
        "activeTab.injectCSS" => {
            let css = params
                .get("css")
                .and_then(Value::as_str)
                .ok_or("missing param: css")?;
            let active = state.lock_store().active.ok_or("No active tab")?;
            let label = state
                .lock_store()
                .map
                .get(&active)
                .map(|t| t.label.clone())
                .ok_or("No such tab")?;
            let wv = app
                .get_webview(&label)
                .ok_or_else(|| "Tab webview no longer exists".to_string())?;
            let css_json = serde_json::to_string(css).map_err(|e| e.to_string())?;
            let style_id = format!("illinor-plugin-css-{id}");
            let style_id_json = serde_json::to_string(&style_id).map_err(|e| e.to_string())?;
            wv.eval(&format!(
                "(function(){{var css={css_json};var s=document.getElementById({style_id_json});\
                 if(!s){{s=document.createElement('style');s.id={style_id_json};\
                 (document.head||document.documentElement).appendChild(s);}}s.textContent=css;}})();"
            ))
            .map_err(|e| e.to_string())?;
            Ok(Value::Null)
        }
        "storage.get" => {
            let key = params
                .get("key")
                .and_then(Value::as_str)
                .ok_or("missing param: key")?;
            let store = read_storage(&state.config_dir, &id);
            Ok(store.get(key).cloned().unwrap_or(Value::Null))
        }
        "storage.set" => {
            let key = params
                .get("key")
                .and_then(Value::as_str)
                .ok_or("missing param: key")?
                .to_string();
            let value = params.get("value").cloned().unwrap_or(Value::Null);
            let mut store = read_storage(&state.config_dir, &id);
            store[key] = value;
            write_storage(&state.config_dir, &id, &store)?;
            Ok(Value::Null)
        }
        "notify" => {
            let message = params
                .get("message")
                .and_then(Value::as_str)
                .ok_or("missing param: message")?;
            let _ = app.emit(
                "plugin-notification",
                json!({ "pluginId": id, "message": message }),
            );
            Ok(Value::Null)
        }
        other => Err(format!("Unknown plugin API method: {other}")),
    }
}
