//! Tracker blocking at the webview network layer.
//!
//! Uses a curated tracker domain list (plus `trackerblock-custom.txt` in the
//! config dir) and blocks matching requests in the platform webview:
//!  - macOS: `WKContentRuleList` on each webview's user content controller
//!  - Windows: WebView2 `WebResourceRequested` interception (403 responses)
//!  - Linux: WebKitGTK `WebKitUserContentFilter` (same JSON rule format)

use tauri::{AppHandle, Manager};

use crate::state::AppState;

/// Curated tracker domains; `if-domain` triggers cover subdomains too.
const TRACKER_HOSTS: &[&str] = &[
    "doubleclick.net",
    "googlesyndication.com",
    "google-analytics.com",
    "googletagmanager.com",
    "googletagservices.com",
    "googleadservices.com",
    "pagead2.googlesyndication.com",
    "adservice.google.com",
    "facebook.net",
    "connect.facebook.net",
    "ads.twitter.com",
    "analytics.twitter.com",
    "ads.linkedin.com",
    "ads.microsoft.com",
    "advertising.com",
    "adnxs.com",
    "adsrvr.org",
    "amazon-adsystem.com",
    "criteo.com",
    "criteo.net",
    "pubmatic.com",
    "rubiconproject.com",
    "openx.net",
    "casalemedia.com",
    "indexww.com",
    "sharethrough.com",
    "adform.net",
    "bidswitch.net",
    "smartadserver.com",
    "taboola.com",
    "outbrain.com",
    "scorecardresearch.com",
    "quantserve.com",
    "chartbeat.com",
    "moatads.com",
    "doubleverify.com",
    "adsafeprotected.com",
    "hotjar.com",
    "mouseflow.com",
    "fullstory.com",
    "clarity.ms",
    "mixpanel.com",
    "segment.com",
    "segment.io",
    "amplitude.com",
    "braze.com",
    "branch.io",
    "appsflyer.com",
    "adjust.com",
    "sentry.io",
    "nr-data.net",
    "newrelic.com",
];

/// Curated + user-custom tracker hosts.
fn hosts(app: &AppHandle) -> Vec<String> {
    let mut hosts: Vec<String> = TRACKER_HOSTS.iter().map(|s| s.to_string()).collect();
    let state = app.state::<AppState>();
    if let Ok(raw) = std::fs::read_to_string(state.config_dir.join("trackerblock-custom.txt")) {
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let host = line.split_whitespace().last().unwrap_or("");
            if host.contains('.') {
                hosts.push(host.to_lowercase());
            }
        }
    }
    hosts
}

fn rules_json(app: &AppHandle) -> String {
    let hosts = hosts(app);
    let rules: Vec<serde_json::Value> = hosts
        .iter()
        .map(|h| {
            serde_json::json!({
                "trigger": { "url-filter": ".*", "if-domain": [format!("*{h}")] },
                "action": { "type": "block" }
            })
        })
        .collect();
    serde_json::to_string(&rules).unwrap_or_else(|_| "[]".to_string())
}

/// Initialize blocking once per app run (if enabled).
pub fn ensure_started(app: &AppHandle, state: &AppState) {
    if !state.lock_settings().security.tracker_blocking {
        return;
    }
    imp::ensure(app);
}

/// Attach blocking to a freshly created webview.
pub fn apply_to_webview(webview: &tauri::Webview, state: &AppState) {
    if !state.lock_settings().security.tracker_blocking {
        return;
    }
    imp::apply_to(webview);
}

/// Settings toggle changed.
pub fn apply_toggle(app: &AppHandle, enabled: bool) {
    if enabled {
        imp::ensure(app);
        imp::apply_to_all(app);
    } else {
        imp::remove_from_all(app);
    }
}

#[cfg(target_os = "macos")]
use macos_impl as imp;
#[cfg(target_os = "windows")]
use windows_impl as imp;
#[cfg(target_os = "linux")]
use linux_impl as imp;
#[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
mod imp {
    use tauri::AppHandle;
    pub fn ensure(_app: &AppHandle) {}
    pub fn apply_to(_webview: &tauri::Webview) {}
    pub fn apply_to_all(_app: &AppHandle) {}
    pub fn remove_from_all(_app: &AppHandle) {}
}

#[cfg(target_os = "macos")]
mod macos_impl {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;

    use block2::RcBlock;
    use objc2::rc::Retained;
    use objc2::MainThreadMarker;
    use objc2_foundation::{NSError, NSString};
    use objc2_web_kit::{WKContentRuleList, WKContentRuleListStore, WKUserContentController};
    use tauri::{AppHandle, Manager};

    use crate::state::AppState;

    /// WKContentRuleList is immutable after compilation and only touched on
    /// the main thread (with_webview dispatches there), so sharing the handle
    /// across threads for storage purposes is sound.
    struct SharedList(Retained<WKContentRuleList>);
    unsafe impl Send for SharedList {}
    unsafe impl Sync for SharedList {}

    static COMPILED: Mutex<Option<SharedList>> = Mutex::new(None);
    static STARTED: AtomicBool = AtomicBool::new(false);

    const LIST_ID: &str = "com.illinor.browser.tracker-rules";

    fn compiled() -> Option<Retained<WKContentRuleList>> {
        COMPILED
            .lock()
            .expect("compiled rules poisoned")
            .as_ref()
            .map(|l| Retained::clone(&l.0))
    }

    pub fn ensure(app: &AppHandle) {
        if STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        let app_handle = app.clone();
        let _ = app.run_on_main_thread(move || unsafe {
            let mtm = MainThreadMarker::new_unchecked();
            let Some(store) = WKContentRuleListStore::defaultStore(mtm) else {
                return;
            };
            let id = NSString::from_str(LIST_ID);
            let json = NSString::from_str(&super::rules_json(&app_handle));
            let app2 = app_handle.clone();
            let block = RcBlock::new(
                move |list: *mut WKContentRuleList, error: *mut NSError| {
                    if !error.is_null() {
                        tracing::warn!("tracker rule list compilation failed");
                        return;
                    }
                    if let Some(retained) = Retained::retain(list) {
                        *COMPILED.lock().expect("compiled rules poisoned") =
                            Some(SharedList(retained));
                        apply_to_all(&app2);
                    }
                },
            );
            store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
                Some(&id),
                Some(&json),
                Some(&*block),
            );
        });
    }

    /// The Retained in `compiled()` keeps the list alive; only a raw pointer
    /// crosses into the main-thread dispatch closure (which requires Send).
    pub fn apply_to(webview: &tauri::Webview) {
        let Some(list) = compiled() else {
            return;
        };
        let ptr = Retained::as_ptr(&list) as usize;
        let _ = webview.with_webview(move |wv| unsafe {
            let list: &WKContentRuleList = &*(ptr as *const WKContentRuleList);
            let controller: &WKUserContentController = &*wv.controller().cast();
            controller.addContentRuleList(list);
        });
    }

    pub fn remove_from(webview: &tauri::Webview) {
        let Some(list) = compiled() else {
            return;
        };
        let ptr = Retained::as_ptr(&list) as usize;
        let _ = webview.with_webview(move |wv| unsafe {
            let list: &WKContentRuleList = &*(ptr as *const WKContentRuleList);
            let controller: &WKUserContentController = &*wv.controller().cast();
            controller.removeContentRuleList(list);
        });
    }

    pub fn apply_to_all(app: &AppHandle) {
        for_each_tab_webview(app, apply_to);
    }

    pub fn remove_from_all(app: &AppHandle) {
        for_each_tab_webview(app, remove_from);
    }

    fn for_each_tab_webview(app: &AppHandle, f: fn(&tauri::Webview)) {
        let state = app.state::<AppState>();
        let labels: Vec<String> = {
            let store = state.lock_store();
            store.map.values().map(|t| t.label.clone()).collect()
        };
        for label in labels {
            if let Some(wv) = app.get_webview(&label) {
                f(&wv);
            }
        }
    }
}

#[cfg(target_os = "windows")]
mod windows_impl {
    use std::collections::{HashMap, HashSet};
    use std::sync::{Mutex, OnceLock};

    use tauri::{AppHandle, Manager};
    use webview2_com::Microsoft::Web::WebView2::Win32::{
        ICoreWebView2, COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
    };
    use webview2_com::WebResourceRequestedEventHandler;
    use windows_core::{w, PWSTR};

    use crate::state::AppState;

    static HOSTS: OnceLock<HashSet<String>> = OnceLock::new();
    /// WebResourceRequested registration tokens, by webview label.
    static TOKENS: Mutex<Option<HashMap<String, i64>>> = Mutex::new(None);

    pub fn ensure(app: &AppHandle) {
        let _ = HOSTS.set(super::hosts(app).into_iter().collect());
    }

    fn is_blocked(host: &str) -> bool {
        let Some(set) = HOSTS.get() else {
            return false;
        };
        let host = host.trim_end_matches('.').to_lowercase();
        let mut candidate = host.as_str();
        loop {
            if set.contains(candidate) {
                return true;
            }
            match candidate.split_once('.') {
                Some((_, rest)) => candidate = rest,
                None => return false,
            }
        }
    }

    fn host_of(uri: &str) -> &str {
        let rest = uri.split_once("://").map(|(_, r)| r).unwrap_or(uri);
        let authority = rest.split('/').next().unwrap_or("");
        authority
            .rsplit('@')
            .next()
            .unwrap_or(authority)
            .split(':')
            .next()
            .unwrap_or("")
    }

    pub fn apply_to(webview: &tauri::Webview) {
        if HOSTS.get().is_none() {
            return;
        }
        let label = webview.label().to_string();
        let _ = webview.with_webview(move |wv| unsafe {
            let controller = wv.controller();
            let environment = wv.environment();
            let Ok(wv2) = controller.CoreWebView2() else {
                return;
            };
            let _ = wv2.AddWebResourceRequestedFilter(
                w!("*"),
                COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
            );
            let handler = WebResourceRequestedEventHandler::create(Box::new(
                move |_sender: Option<ICoreWebView2>, args| {
                    let Some(args) = args else {
                        return Ok(());
                    };
                    let request = args.Request()?;
                    let mut uri = PWSTR::null();
                    request.Uri(&mut uri)?;
                    let uri_string = uri.to_string().unwrap_or_default();
                    if is_blocked(host_of(&uri_string)) {
                        let response = environment.CreateWebResourceResponse(
                            None,
                            403,
                            w!("Blocked by Illinor tracker protection"),
                            w!(""),
                        )?;
                        args.SetResponse(&response)?;
                    }
                    Ok(())
                },
            ));
            let mut token = 0i64;
            if wv2.add_WebResourceRequested(&handler, &mut token).is_ok() {
                TOKENS
                    .lock()
                    .expect("tokens poisoned")
                    .get_or_insert_with(HashMap::new)
                    .insert(label, token);
            }
        });
    }

    pub fn apply_to_all(app: &AppHandle) {
        for_each_tab_webview(app, apply_to);
    }

    pub fn remove_from_all(app: &AppHandle) {
        for_each_tab_webview(app, remove_from);
    }

    fn remove_from(webview: &tauri::Webview) {
        let label = webview.label().to_string();
        let token = TOKENS
            .lock()
            .expect("tokens poisoned")
            .as_mut()
            .and_then(|m| m.remove(&label));
        if let Some(token) = token {
            let _ = webview.with_webview(move |wv| unsafe {
                if let Ok(wv2) = wv.controller().CoreWebView2() {
                    let _ = wv2.remove_WebResourceRequested(token);
                }
            });
        }
    }

    fn for_each_tab_webview(app: &AppHandle, f: fn(&tauri::Webview)) {
        let state = app.state::<AppState>();
        let labels: Vec<String> = {
            let store = state.lock_store();
            store.map.values().map(|t| t.label.clone()).collect()
        };
        for label in labels {
            if let Some(wv) = app.get_webview(&label) {
                f(&wv);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_impl {
    use std::ffi::CString;

    use gio::ffi::GAsyncResult;
    use glib::ffi as glib_ffi;
    use glib::gobject_ffi::{g_object_ref, g_object_unref, GObject};
    use glib::translate::ToGlibPtr;
    use tauri::{AppHandle, Manager};
    use webkit2gtk::ffi;
    use webkit2gtk::WebViewExt;

    use crate::state::AppState;

    const FILTER_ID: &str = "illinor-tracker";

    pub fn ensure(_app: &AppHandle) {}

    pub fn apply_to(webview: &tauri::Webview) {
        let json = super::rules_json(webview.app_handle());
        let store_dir = {
            let state = webview.app_handle().state::<AppState>();
            let dir = state.config_dir.join("tracker-filter-store");
            let _ = std::fs::create_dir_all(&dir);
            dir
        };
        let _ = webview.with_webview(move |wv| unsafe {
            let gtk_view = wv.inner();
            let Some(manager) = gtk_view.user_content_manager() else {
                return;
            };
            let manager_ptr: *mut ffi::WebKitUserContentManager = manager.to_glib_none().0;
            // Keep the manager alive until the async save completes.
            g_object_ref(manager_ptr as *mut _);
            let path = CString::new(store_dir.to_string_lossy().as_bytes()).unwrap();
            let id = CString::new(FILTER_ID).unwrap();
            let store = ffi::webkit_user_content_filter_store_new(path.as_ptr());
            let bytes = glib_ffi::g_bytes_new(json.as_ptr() as *const _, json.len());
            ffi::webkit_user_content_filter_store_save(
                store,
                id.as_ptr(),
                bytes,
                std::ptr::null_mut(),
                Some(on_saved),
                manager_ptr as glib_ffi::gpointer,
            );
            glib_ffi::g_bytes_unref(bytes);
            g_object_unref(store as *mut _);
        });
    }

    unsafe extern "C" fn on_saved(
        source: *mut GObject,
        result: *mut GAsyncResult,
        data: glib_ffi::gpointer,
    ) {
        unsafe {
            let store = source as *mut ffi::WebKitUserContentFilterStore;
            let manager = data as *mut ffi::WebKitUserContentManager;
            let filter =
                ffi::webkit_user_content_filter_store_save_finish(store, result, std::ptr::null_mut());
            if !filter.is_null() {
                ffi::webkit_user_content_manager_add_filter(manager, filter);
                g_object_unref(filter as *mut _);
            }
            g_object_unref(manager as *mut _);
        }
    }

    pub fn apply_to_all(app: &AppHandle) {
        for_each_tab_webview(app, apply_to);
    }

    pub fn remove_from_all(app: &AppHandle) {
        for_each_tab_webview(app, remove_from);
    }

    fn remove_from(webview: &tauri::Webview) {
        let _ = webview.with_webview(|wv| unsafe {
            let gtk_view = wv.inner();
            let Some(manager) = gtk_view.user_content_manager() else {
                return;
            };
            let manager_ptr: *mut ffi::WebKitUserContentManager = manager.to_glib_none().0;
            let id = CString::new(FILTER_ID).unwrap();
            ffi::webkit_user_content_manager_remove_filter_by_id(manager_ptr, id.as_ptr());
        });
    }

    fn for_each_tab_webview(app: &AppHandle, f: fn(&tauri::Webview)) {
        let state = app.state::<AppState>();
        let labels: Vec<String> = {
            let store = state.lock_store();
            store.map.values().map(|t| t.label.clone()).collect()
        };
        for label in labels {
            if let Some(wv) = app.get_webview(&label) {
                f(&wv);
            }
        }
    }
}
