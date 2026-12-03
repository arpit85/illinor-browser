//! Tab management: one child webview per tab, hosted in the main window
//! below the fixed-height chrome webview.

use std::collections::HashMap;
use std::sync::atomic::Ordering;

use anyhow::Context;
use serde::Serialize;
use serde_json::json;
use tauri::webview::{DownloadEvent, NewWindowResponse, PageLoadEvent, WebviewBuilder};
use tauri::{AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalSize, WebviewUrl};
use url::Url;

use crate::blocklist::{self, BlockInfo};
use crate::guard::{self, GuardAction};
use crate::history;
use crate::plugins;
use crate::search;
use crate::session;
use crate::state::AppState;

/// Height of the browser chrome (tabs strip + navigation bar) in logical points.
pub const CHROME_HEIGHT: f64 = 96.0;

/// Where a content webview points. Internal pages are Tauri app assets.
#[derive(Clone)]
pub enum Target {
    External(Url),
    /// (file inside frontendDist, display URL for the address bar)
    Internal(&'static str, &'static str),
}

impl Target {
    pub fn internal_newtab() -> Self {
        Target::Internal("newtab.html", "illinor://newtab")
    }
    pub fn internal_settings() -> Self {
        Target::Internal("settings.html", "illinor://settings")
    }
    pub fn internal_downloads() -> Self {
        Target::Internal("downloads.html", "illinor://downloads")
    }
    pub fn internal_bookmarks() -> Self {
        Target::Internal("bookmarks.html", "illinor://bookmarks")
    }
    pub fn internal_history() -> Self {
        Target::Internal("history.html", "illinor://history")
    }
    pub fn display(&self) -> String {
        match self {
            Target::External(u) => u.to_string(),
            Target::Internal(_, d) => d.to_string(),
        }
    }
}

pub struct Tab {
    pub id: u64,
    pub label: String,
    /// Bumped every time the webview is recreated so labels stay unique.
    pub gen: u32,
    pub title: String,
    pub display_url: String,
    pub loading: bool,
    pub target: Target,
    /// Private (incognito) tab: non-persistent data store, excluded from
    /// session restore. All its data vanishes when the tab closes.
    pub incognito: bool,
}

#[derive(Default)]
pub struct TabStore {
    pub map: HashMap<u64, Tab>,
    pub order: Vec<u64>,
    pub active: Option<u64>,
}

#[derive(Serialize, Clone)]
pub struct TabInfo {
    pub id: u64,
    pub title: String,
    pub url: String,
    pub active: bool,
    pub loading: bool,
    pub incognito: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserState {
    pub tabs: Vec<TabInfo>,
    pub active_id: Option<u64>,
}

#[derive(Serialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct DownloadEntry {
    pub id: u64,
    pub url: String,
    pub filename: String,
    pub path: Option<String>,
    /// "in-progress" | "done" | "failed"
    pub status: String,
    pub started_unix: u64,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn emit_downloads(app: &AppHandle) {
    let state = app.state::<AppState>();
    let list = state.downloads.lock().expect("downloads poisoned").clone();
    let _ = app.emit("downloads-changed", json!({ "downloads": list }));
}

/// Handles download events. Returns false to cancel a download (used when
/// the URL is on the phishing/malware blocklist).
fn handle_download_event(app: &AppHandle, event: DownloadEvent) -> bool {
    match event {
        DownloadEvent::Requested { url, destination } => {
            let state = app.state::<AppState>();
            // Block downloads from phishing/malware domains.
            if let Some(reason) = blocklist::check(&state, &url) {
                let _ = app.emit(
                    "guard-event",
                    json!({"kind": "phish", "from": url.to_string(), "reason": reason}),
                );
                let id = state.next_download_id.fetch_add(1, Ordering::SeqCst);
                state
                    .downloads
                    .lock()
                    .expect("downloads poisoned")
                    .insert(
                        0,
                        DownloadEntry {
                            id,
                            url: url.to_string(),
                            filename: url
                                .path_segments()
                                .and_then(|mut s| s.next_back())
                                .filter(|f| !f.is_empty())
                                .unwrap_or("download")
                                .to_string(),
                            path: None,
                            status: "blocked".into(),
                            started_unix: unix_now(),
                        },
                    );
                emit_downloads(app);
                return false;
            }
            let filename = url
                .path_segments()
                .and_then(|mut s| s.next_back())
                .filter(|f| !f.is_empty())
                .unwrap_or("download")
                .to_string();
            let mut path = None;
            if let Ok(dir) = app.path().download_dir() {
                let dest = dir.join(&filename);
                path = Some(dest.to_string_lossy().to_string());
                *destination = dest;
            }
            let id = state.next_download_id.fetch_add(1, Ordering::SeqCst);
            state
                .downloads
                .lock()
                .expect("downloads poisoned")
                .insert(
                    0,
                    DownloadEntry {
                        id,
                        url: url.to_string(),
                        filename,
                        path,
                        status: "in-progress".into(),
                        started_unix: unix_now(),
                    },
                );
            emit_downloads(app);
        }
        DownloadEvent::Finished { url, path, success } => {
            let state = app.state::<AppState>();
            let url_s = url.to_string();
            {
                let mut dls = state.downloads.lock().expect("downloads poisoned");
                if let Some(entry) = dls
                    .iter_mut()
                    .find(|d| d.url == url_s && d.status == "in-progress")
                {
                    entry.status = if success { "done".into() } else { "failed".into() };
                    // macOS reports no path; keep the destination recorded at request time.
                    if let Some(p) = path {
                        entry.path = Some(p.to_string_lossy().to_string());
                    }
                }
            }
            emit_downloads(app);
        }
        _ => {}
    }
    true
}

fn tab_label(id: u64, gen: u32) -> String {
    format!("tab-{id}-{gen}")
}

pub fn snapshot(store: &TabStore) -> Vec<TabInfo> {
    store
        .order
        .iter()
        .filter_map(|id| store.map.get(id))
        .map(|t| TabInfo {
            id: t.id,
            title: t.title.clone(),
            url: t.display_url.clone(),
            active: store.active == Some(t.id),
            loading: t.loading,
            incognito: t.incognito,
        })
        .collect()
}

pub fn emit_tabs(app: &AppHandle) {
    let state = app.state::<AppState>();
    let store = state.lock_store();
    let payload = json!({ "tabs": snapshot(&store), "activeId": store.active });
    drop(store);
    let _ = app.emit("tabs-changed", payload);
    session::maybe_save(app);
}

fn content_bounds(
    window: &tauri::Window,
    comp: f64,
) -> anyhow::Result<(LogicalPosition<f64>, LogicalSize<f64>)> {
    let scale = window.scale_factor()?;
    let logical: LogicalSize<f64> = window.inner_size()?.to_logical(scale);
    // `comp` is the chrome webview's top obscured inset (e.g. a floating
    // titlebar overlapping the content view on macOS). The chrome frame grows
    // upward under it; content tabs start below chrome's *visible* bottom edge.
    Ok((
        LogicalPosition::new(0.0, CHROME_HEIGHT + comp),
        LogicalSize::new(logical.width, (logical.height - CHROME_HEIGHT - comp).max(0.0)),
    ))
}

pub fn relayout(app: &AppHandle, state: &AppState, size: PhysicalSize<u32>) {
    let scale = state.window.scale_factor().unwrap_or(1.0);
    let logical: LogicalSize<f64> = size.to_logical(scale);
    let comp = *state.chrome_comp.lock().expect("chrome_comp poisoned");
    if let Some(chrome) = app.get_webview("chrome") {
        let _ = chrome.set_size(LogicalSize::new(logical.width, CHROME_HEIGHT + comp));
    }
    let store = state.lock_store();
    for tab in store.map.values() {
        if let Some(wv) = app.get_webview(&tab.label) {
            let _ = wv.set_position(LogicalPosition::new(0.0, CHROME_HEIGHT + comp));
            let _ = wv.set_size(LogicalSize::new(
                logical.width,
                (logical.height - CHROME_HEIGHT - comp).max(0.0),
            ));
        }
    }
}

/// The chrome webview reports its real DOM viewport height; if the platform
/// webview's viewport is shorter than the native frame, we compensate by
/// growing the frames. Converges after one call; a no-op elsewhere.
#[tauri::command]
pub fn calibrate_chrome(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    viewport_height: f64,
) {
    let Ok(size) = state.window.inner_size() else {
        return;
    };
    let mut comp = state.chrome_comp.lock().expect("chrome_comp poisoned");
    let frame_now = CHROME_HEIGHT + *comp;
    let deficit = frame_now - viewport_height;
    if (deficit - *comp).abs() < 1.0 {
        return; // converged
    }
    *comp = deficit;
    drop(comp);
    relayout(&app, &state, size);
}

/// Build (but do not register in the store) the content webview for a tab.
fn build_tab_webview(
    app: &AppHandle,
    id: u64,
    gen: u32,
    target: &Target,
    incognito: bool,
) -> anyhow::Result<tauri::Webview> {
    let state = app.state::<AppState>();
    let label = tab_label(id, gen);
    let webview_url = match target {
        Target::External(u) => WebviewUrl::External(u.clone()),
        Target::Internal(file, _) => WebviewUrl::App((*file).into()),
    };

    let app_nav = app.clone();
    let label_nav = label.clone();
    let app_page = app.clone();
    let app_title = app.clone();
    let app_popup = app.clone();
    let app_dl = app.clone();
    let app_perm = app.clone();

    let mut builder = WebviewBuilder::new(label.clone(), webview_url)
        // App assets (internal pages) must never be served stale from cache.
        .on_web_resource_request(|_request, response| {
            response.headers_mut().insert(
                tauri::http::header::CACHE_CONTROL,
                tauri::http::HeaderValue::from_static("no-store"),
            );
        })
        // ---- Phishing/malware blocklist + HTTPS-only enforcement --------
        .on_navigation(move |url| {
            let app = app_nav.clone();
            let label = label_nav.clone();
            {
                let state = app.state::<AppState>();
                if let Some(reason) = blocklist::check(&state, url) {
                    let app2 = app.clone();
                    let url_s = url.to_string();
                    let _ = app.emit(
                        "guard-event",
                        json!({"kind": "phish", "from": url_s, "reason": reason}),
                    );
                    // Cancel the navigation and swap in the warning page.
                    std::thread::spawn(move || {
                        let state = app2.state::<AppState>();
                        let tab_id = {
                            let store = state.lock_store();
                            store
                                .map
                                .iter()
                                .find(|(_, t)| t.label == label)
                                .map(|(id, _)| *id)
                        };
                        if let Some(id) = tab_id {
                            state
                                .last_block
                                .lock()
                                .expect("last_block poisoned")
                                .insert(id, BlockInfo { url: url_s, reason });
                            let _ = rebuild_tab(
                                &app2,
                                &state,
                                id,
                                Target::Internal("blocked.html", "illinor://blocked"),
                            );
                        }
                    });
                    return false;
                }
            }
            let tor_on = app.state::<AppState>().tor_active.load(Ordering::SeqCst);
            match guard::evaluate(url, tor_on) {
                GuardAction::Allow => true,
                GuardAction::Upgrade(target) => {
                    let _ = app.emit(
                        "guard-event",
                        json!({"kind": "upgraded", "from": url.to_string(), "to": target}),
                    );
                    // Cancel the insecure navigation, then re-navigate to HTTPS
                    // off the navigation callback's thread.
                    std::thread::spawn(move || {
                        if let (Some(wv), Ok(u)) =
                            (app.get_webview(&label), Url::parse(&target))
                        {
                            let _ = wv.navigate(u);
                        }
                    });
                    false
                }
                GuardAction::Block(scheme) => {
                    let _ = app.emit(
                        "guard-event",
                        json!({"kind": "blocked", "from": url.to_string(), "scheme": scheme}),
                    );
                    false
                }
            }
        })
        // ---- Tab metadata + plugin content CSS ---------------------------
        .on_page_load(move |webview, payload| {
            let app = app_page.clone();
            let state = app.state::<AppState>();
            let url = payload.url().clone();
            let started = matches!(payload.event(), PageLoadEvent::Started);
            let incognito = {
                let mut store = state.lock_store();
                let incognito = store.map.get(&id).map(|t| t.incognito).unwrap_or(false);
                if let Some(tab) = store.map.get_mut(&id) {
                    tab.loading = started;
                    tab.display_url = display_url(&url);
                    if !guard::is_app_url(&url) {
                        tab.target = Target::External(url.clone());
                    }
                }
                incognito
            };
            if !started {
                let injection = plugins::content_injection(
                    &state.config_dir,
                    &state.lock_settings(),
                    &url,
                );
                if let Some(js) = injection {
                    let _ = webview.eval(&js);
                }
                if !incognito {
                    history::record(&state, &url);
                }
            }
            emit_tabs(&app);
        })
        .on_document_title_changed(move |webview, title| {
            if title.is_empty() {
                return;
            }
            let app = app_title.clone();
            let state = app.state::<AppState>();
            {
                let mut store = state.lock_store();
                if let Some(tab) = store.map.get_mut(&id) {
                    tab.title = title.to_string();
                }
            }
            if let Ok(url) = webview.url() {
                history::update_title(&state, &url, &title);
            }
            emit_tabs(&app);
        })
        // ---- Popups become real tabs -------------------------------------
        .on_new_window(move |url, _features| {
            let app = app_popup.clone();
            let url = url.clone();
            std::thread::spawn(move || {
                let _ = open_popup_in_tab(&app, url);
            });
            NewWindowResponse::Deny
        })
        // ---- Downloads ---------------------------------------------------
        .on_download(move |_webview, event| handle_download_event(&app_dl, event))
        // ---- Per-site web permissions (camera/mic/…) ----------------------
        .on_permission_request(move |webview, kind| {
            if crate::permissions::on_request(&app_perm, &webview, kind) {
                tauri::webview::PermissionResponse::Allow
            } else {
                tauri::webview::PermissionResponse::Deny
            }
        });

    #[cfg(debug_assertions)]
    {
        builder = builder.devtools(true);
    }

    if incognito {
        builder = builder.incognito(true);
    }

    // ---- Tor tunneling: route this tab's traffic through a dedicated
    // SOCKS5 listener on its own Tor circuit (stream isolation per tab) ----
    if state.tor_active.load(Ordering::SeqCst) {
        let port = state
            .tor
            .socks_for_tab(id)
            .unwrap_or_else(|| state.tor.port());
        let proxy = Url::parse(&format!("socks5://127.0.0.1:{port}")).context("invalid proxy URL")?;
        builder = builder.proxy_url(proxy);
    }

    let comp = *state.chrome_comp.lock().expect("chrome_comp poisoned");
    let (pos, size) = content_bounds(&state.window, comp)?;
    let webview = state.window.add_child(builder, pos, size)?;

    // ---- Tracker blocking (WKContentRuleList on macOS) ------------------
    crate::tracker::apply_to_webview(&webview, &state);

    Ok(webview)
}

fn open_popup_in_tab(app: &AppHandle, url: Url) -> anyhow::Result<()> {
    let tor_on = app.state::<AppState>().tor_active.load(Ordering::SeqCst);
    match guard::evaluate(&url, tor_on) {
        GuardAction::Allow => {
            create_tab_impl(app, Target::External(url))?;
        }
        GuardAction::Upgrade(upgraded) => {
            create_tab_impl(app, Target::External(Url::parse(&upgraded)?))?;
        }
        GuardAction::Block(scheme) => {
            let _ = app.emit(
                "guard-event",
                json!({"kind": "blocked", "from": url.to_string(), "scheme": scheme}),
            );
        }
    }
    Ok(())
}

/// Create a tab, register it, make it active. Returns the new tab id.
pub fn create_tab_impl(app: &AppHandle, target: Target) -> anyhow::Result<u64> {
    create_tab_impl_opts(app, target, false)
}

/// `create_tab_impl` with an explicit incognito flag.
pub fn create_tab_impl_opts(
    app: &AppHandle,
    target: Target,
    incognito: bool,
) -> anyhow::Result<u64> {
    let state = app.state::<AppState>();
    let id = state.next_id.fetch_add(1, Ordering::SeqCst);
    let display = target.display();
    let webview = build_tab_webview(app, id, 0, &target, incognito)?;

    let mut store = state.lock_store();
    for tab in store.map.values() {
        if let Some(wv) = app.get_webview(&tab.label) {
            let _ = wv.hide();
        }
    }
    store.map.insert(
        id,
        Tab {
            id,
            label: tab_label(id, 0),
            gen: 0,
            title: "New Tab".to_string(),
            display_url: display,
            loading: true,
            target,
            incognito,
        },
    );
    store.order.push(id);
    store.active = Some(id);
    drop(store);

    let _ = webview.show();
    let _ = webview.set_focus();
    emit_tabs(app);
    Ok(id)
}

/// Close the tab's webview and rebuild it pointing at `target`.
/// Used for internal-page navigation and for Tor on/off rebuilds.
pub fn rebuild_tab(app: &AppHandle, state: &AppState, id: u64, target: Target) -> anyhow::Result<()> {
    let (old_label, gen, was_active, incognito) = {
        let mut store = state.lock_store();
        let was_active = store.active == Some(id);
        let Some(tab) = store.map.get_mut(&id) else {
            anyhow::bail!("no such tab");
        };
        tab.gen += 1;
        tab.target = target.clone();
        tab.display_url = target.display();
        tab.loading = true;
        (tab.label.clone(), tab.gen, was_active, tab.incognito)
    };
    if let Some(old) = app.get_webview(&old_label) {
        let _ = old.close();
    }
    // Drop the old Tor circuit listener before the rebuild creates a new one.
    state.tor.drop_tab(id);
    let webview = build_tab_webview(app, id, gen, &target, incognito)?;
    {
        let mut store = state.lock_store();
        if let Some(tab) = store.map.get_mut(&id) {
            tab.label = tab_label(id, gen);
        }
    }
    if was_active {
        let _ = webview.show();
        let _ = webview.set_focus();
    } else {
        let _ = webview.hide();
    }
    Ok(())
}

/// Recreate every tab's webview (e.g. to attach/detach the Tor proxy).
pub fn rebuild_all(app: &AppHandle, state: &AppState) {
    let ids = state.lock_store().order.clone();
    for id in ids {
        let target = state.lock_store().map.get(&id).map(|t| t.target.clone());
        if let Some(target) = target {
            if let Err(e) = rebuild_tab(app, state, id, target) {
                tracing::error!("failed to rebuild tab {id}: {e:#}");
            }
        }
    }
    emit_tabs(app);
}

pub fn activate_impl(app: &AppHandle, state: &AppState, id: u64) {
    let mut store = state.lock_store();
    if !store.map.contains_key(&id) {
        return;
    }
    store.active = Some(id);
    let bounds = content_bounds(&state.window, *state.chrome_comp.lock().expect("chrome_comp poisoned")).ok();
    for tab in store.map.values() {
        if let Some(wv) = app.get_webview(&tab.label) {
            if tab.id == id {
                if let Some((pos, size)) = &bounds {
                    let _ = wv.set_position(*pos);
                    let _ = wv.set_size(*size);
                }
                let _ = wv.show();
                let _ = wv.set_focus();
            } else {
                let _ = wv.hide();
            }
        }
    }
}

fn navigate_impl(app: &AppHandle, state: &AppState, id: u64, input: &str) -> Result<(), String> {
    let tor_on = state.tor_active.load(Ordering::SeqCst);
    let resolved = search::resolve(&state.lock_settings(), tor_on, input)?;
    match resolved {
        search::Resolved::External(url) => {
            let label = {
                let mut store = state.lock_store();
                let tab = store.map.get_mut(&id).ok_or("No such tab")?;
                tab.target = Target::External(url.clone());
                tab.display_url = url.to_string();
                tab.loading = true;
                tab.label.clone()
            };
            let wv = app
                .get_webview(&label)
                .ok_or_else(|| "Tab webview no longer exists".to_string())?;
            wv.navigate(url).map_err(|e| e.to_string())?;
        }
        search::Resolved::Internal(file, display) => {
            rebuild_tab(app, state, id, Target::Internal(file, display)).map_err(|e| e.to_string())?;
        }
    }
    emit_tabs(app);
    Ok(())
}

/// Public wrapper around `navigate_impl` for the plugin host API.
pub fn navigate_pub(app: &AppHandle, state: &AppState, id: u64, input: &str) -> Result<(), String> {
    navigate_impl(app, state, id, input)
}

fn display_url(url: &Url) -> String {
    // Only Illinor's own app pages get the illinor:// display form; real
    // localhost sites (allowed in debug builds) show their actual URL.
    let is_internal = url.scheme() == "tauri"
        || matches!(url.host_str(), Some("tauri.localhost") | Some("ipc.localhost"));
    if is_internal {
        if let Some(file) = url.path().rsplit('/').next() {
            if let Some(stem) = file.strip_suffix(".html") {
                if !stem.is_empty() {
                    return format!("illinor://{stem}");
                }
            }
        }
        return "illinor://page".to_string();
    }
    url.to_string()
}

fn eval_on_tab(
    app: &AppHandle,
    state: &AppState,
    id: Option<u64>,
    script: &str,
) -> Result<(), String> {
    let id = match id {
        Some(id) => id,
        None => state.lock_store().active.ok_or("No active tab")?,
    };
    let label = state
        .lock_store()
        .map
        .get(&id)
        .map(|t| t.label.clone())
        .ok_or("No such tab")?;
    let wv = app
        .get_webview(&label)
        .ok_or_else(|| "Tab webview no longer exists".to_string())?;
    wv.eval(script).map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

#[tauri::command]
pub async fn create_tab(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: Option<String>,
) -> Result<(), String> {
    let target = match input.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let tor_on = state.tor_active.load(Ordering::SeqCst);
            match search::resolve(&state.lock_settings(), tor_on, s)? {
                search::Resolved::External(u) => Target::External(u),
                search::Resolved::Internal(f, d) => Target::Internal(f, d),
            }
        }
        None => Target::internal_newtab(),
    };
    create_tab_impl(&app, target).map_err(|e| e.to_string())?;
    Ok(())
}

/// Open a private (incognito) tab: non-persistent data store, excluded
/// from session restore; everything vanishes when the tab is closed.
#[tauri::command]
pub async fn create_private_tab(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: Option<String>,
) -> Result<(), String> {
    let target = match input.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(s) => {
            let tor_on = state.tor_active.load(Ordering::SeqCst);
            match search::resolve(&state.lock_settings(), tor_on, s)? {
                search::Resolved::External(u) => Target::External(u),
                search::Resolved::Internal(f, d) => Target::Internal(f, d),
            }
        }
        None => Target::internal_newtab(),
    };
    create_tab_impl_opts(&app, target, true).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub async fn close_tab(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: u64,
) -> Result<(), String> {
    close_tab_impl(&app, &state, id)
}

/// Shared by the close-tab command and the native menu shortcut.
pub fn close_tab_impl(app: &AppHandle, state: &AppState, id: u64) -> Result<(), String> {
    let (label, was_active, fallback) = {
        let mut store = state.lock_store();
        let Some(tab) = store.map.remove(&id) else {
            return Ok(());
        };
        store.order.retain(|x| *x != id);
        let was_active = store.active == Some(id);
        if was_active {
            store.active = None;
        }
        // Prefer the left neighbor (the tab that now sits where the closed one was).
        let idx = store.order.len().saturating_sub(1);
        (tab.label, was_active, store.order.get(idx).copied())
    };
    if let Some(wv) = app.get_webview(&label) {
        let _ = wv.close();
    }
    state.tor.drop_tab(id);
    if was_active {
        match fallback {
            Some(next) => activate_impl(&app, &state, next),
            None => {
                create_tab_impl(&app, Target::internal_newtab()).map_err(|e| e.to_string())?;
            }
        }
    }
    emit_tabs(&app);
    Ok(())
}

#[tauri::command]
pub fn activate_tab(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: u64,
) -> Result<(), String> {
    activate_impl(&app, &state, id);
    emit_tabs(&app);
    Ok(())
}

#[tauri::command]
pub fn navigate(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: String,
) -> Result<(), String> {
    let id = state.lock_store().active.ok_or("No active tab")?;
    navigate_impl(&app, &state, id, &input)
}

/// Like [`navigate`], but acts on the tab that the *calling* webview belongs
/// to. Used by internal pages (new-tab page) so they work even when another
/// tab is active.
#[tauri::command]
pub fn navigate_here(
    webview: tauri::Webview,
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    input: String,
) -> Result<(), String> {
    let label = webview.label().to_string();
    let id = {
        let store = state.lock_store();
        store
            .map
            .iter()
            .find(|(_, t)| t.label == label)
            .map(|(id, _)| *id)
    }
    .ok_or("Calling webview is not a browser tab")?;
    navigate_impl(&app, &state, id, &input)
}

#[tauri::command]
pub fn tab_go_back(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: Option<u64>,
) -> Result<(), String> {
    eval_on_tab(&app, &state, id, "history.back()")
}

#[tauri::command]
pub fn tab_go_forward(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: Option<u64>,
) -> Result<(), String> {
    eval_on_tab(&app, &state, id, "history.forward()")
}

#[tauri::command]
pub fn tab_reload(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
    id: Option<u64>,
) -> Result<(), String> {
    let id = match id {
        Some(id) => id,
        None => state.lock_store().active.ok_or("No active tab")?,
    };
    let label = state
        .lock_store()
        .map
        .get(&id)
        .map(|t| t.label.clone())
        .ok_or("No such tab")?;
    let wv = app
        .get_webview(&label)
        .ok_or_else(|| "Tab webview no longer exists".to_string())?;
    wv.reload().map_err(|e| e.to_string())
}

/// Open an internal page (settings, downloads) in a tab, focusing an
/// existing tab for that page when there is one.
pub fn open_internal_page(app: &AppHandle, state: &AppState, target: Target) -> Result<(), String> {
    let Target::Internal(file, _) = &target else {
        return Err("not an internal page".into());
    };
    let _guard = state
        .internal_page_lock
        .lock()
        .expect("internal page lock poisoned");
    let existing = {
        let store = state.lock_store();
        store
            .map
            .iter()
            .find(|(_, t)| matches!(&t.target, Target::Internal(f, _) if f == file))
            .map(|(id, _)| *id)
    };
    match existing {
        Some(id) => activate_impl(app, state, id),
        None => {
            create_tab_impl(app, target).map_err(|e| e.to_string())?;
        }
    }
    emit_tabs(app);
    Ok(())
}

#[tauri::command]
pub async fn open_settings(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    open_internal_page(&app, &state, Target::internal_settings())
}

#[tauri::command]
pub async fn open_downloads(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    open_internal_page(&app, &state, Target::internal_downloads())
}

#[tauri::command]
pub async fn open_bookmarks(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    open_internal_page(&app, &state, Target::internal_bookmarks())
}

#[tauri::command]
pub async fn open_history(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    open_internal_page(&app, &state, Target::internal_history())
}

#[tauri::command]
pub fn list_downloads(state: tauri::State<'_, AppState>) -> Vec<DownloadEntry> {
    state.downloads.lock().expect("downloads poisoned").clone()
}

#[tauri::command]
pub fn clear_downloads(app: AppHandle, state: tauri::State<'_, AppState>) {
    state.downloads.lock().expect("downloads poisoned").clear();
    emit_downloads(&app);
}

#[tauri::command]
pub fn reveal_download(state: tauri::State<'_, AppState>, id: u64) -> Result<(), String> {
    let path = state
        .downloads
        .lock()
        .expect("downloads poisoned")
        .iter()
        .find(|d| d.id == id)
        .and_then(|d| d.path.clone())
        .ok_or("No file path recorded for this download")?;
    reveal_in_folder(&path)
}

fn reveal_in_folder(path: &str) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open").arg("-R").arg(path).status();
    #[cfg(target_os = "windows")]
    let status = std::process::Command::new("explorer")
        .arg(format!("/select,{path}"))
        .status();
    #[cfg(target_os = "linux")]
    let status = {
        let dir = std::path::Path::new(path)
            .parent()
            .unwrap_or(std::path::Path::new("/"));
        std::process::Command::new("xdg-open").arg(dir).status()
    };
    status.map_err(|e| e.to_string())?;
    Ok(())
}

/// Returns the block details for the calling webview's tab (block page).
#[tauri::command]
pub fn get_block_info(
    webview: tauri::Webview,
    state: tauri::State<'_, AppState>,
) -> Option<BlockInfo> {
    let label = webview.label();
    let store = state.lock_store();
    let id = store
        .map
        .iter()
        .find(|(_, t)| t.label == label)
        .map(|(id, _)| *id)?;
    state
        .last_block
        .lock()
        .expect("last_block poisoned")
        .get(&id)
        .cloned()
}

/// "Continue anyway" on the block page: bypass this host for the session
/// and navigate to it.
#[tauri::command]
pub fn bypass_block(
    webview: tauri::Webview,
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let label = webview.label().to_string();
    let (id, url) = {
        let store = state.lock_store();
        let id = store
            .map
            .iter()
            .find(|(_, t)| t.label == label)
            .map(|(id, _)| *id)
            .ok_or("Unknown tab")?;
        let url = state
            .last_block
            .lock()
            .expect("last_block poisoned")
            .get(&id)
            .map(|b| b.url.clone())
            .ok_or("Nothing was blocked for this tab")?;
        (id, url)
    };
    let parsed = Url::parse(&url).map_err(|e| e.to_string())?;
    if let Some(host) = parsed.host_str() {
        state
            .session_allow_hosts
            .lock()
            .expect("allow hosts poisoned")
            .insert(host.trim_end_matches('.').to_lowercase());
    }
    navigate_impl(&app, &state, id, &url)
}

#[tauri::command]
pub fn get_browser_state(state: tauri::State<'_, AppState>) -> BrowserState {
    let store = state.lock_store();
    BrowserState {
        tabs: snapshot(&store),
        active_id: store.active,
    }
}

/// Clear cookies, cache, storage and service workers for every tab's data
/// store — useful after a blocked/broken page (e.g. a CDN rejecting Tor exit
/// nodes) and as a general privacy control.
#[tauri::command]
pub fn clear_browsing_data(
    app: AppHandle,
    state: tauri::State<'_, AppState>,
) -> Result<(), String> {
    let labels: Vec<String> = state
        .lock_store()
        .map
        .values()
        .map(|t| t.label.clone())
        .collect();
    for label in labels {
        if let Some(wv) = app.get_webview(&label) {
            wv.clear_all_browsing_data().map_err(|e| e.to_string())?;
        }
    }
    let _ = app.emit(
        "guard-event",
        json!({"kind": "info", "from": "browser", "to": "Browsing data cleared — reload tabs to refetch"}),
    );
    Ok(())
}
