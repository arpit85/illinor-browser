//! Tab layer: the CEF replacement for the Tauri child-webview tabs.
//!
//! CEF object handles (`Browser`, `BrowserView`, `Window`) are reference-
//! counted and may only be touched on the CEF UI thread. Every CEF callback
//! (request/load/display/lifespan handlers) and every chrome command runs on
//! that thread, so the registry below is only ever accessed there. The
//! `UiOnly` wrapper documents and enforces that invariant at compile time by
//! marking the globals `Send + Sync` (they are stored in `static`s) while
//! remaining logically single-threaded.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

use cef::*;

use crate::client::TabClient;

/// Marker type for data that is logically confined to the CEF UI thread but
/// must live in a `static` (hence `Send + Sync`). Never send the contents
/// across threads; all access happens on the CEF UI thread.
pub struct UiOnly<T>(Mutex<T>);
// SAFETY: contents are only ever touched on the CEF UI thread.
unsafe impl<T> Send for UiOnly<T> {}
unsafe impl<T> Sync for UiOnly<T> {}

impl<T> UiOnly<T> {
    pub const fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }
    pub fn lock(&self) -> MutexGuard<'_, T> {
        self.0.lock().expect("UI-thread state poisoned")
    }
}

/// One open content tab.
pub struct TabEntry {
    pub id: u64,
    /// Set once CEF reports the browser created (see `set_browser`).
    pub browser: Option<Browser>,
    pub browser_view: BrowserView,
    pub title: String,
    pub url: String,
    pub loading: bool,
}

static TABS: LazyLock<UiOnly<HashMap<u64, TabEntry>>> =
    LazyLock::new(|| UiOnly::new(HashMap::new()));
static TAB_ORDER: UiOnly<Vec<u64>> = UiOnly::new(Vec::new());
static ACTIVE: UiOnly<Option<u64>> = UiOnly::new(None);
/// The top-level window hosting the chrome view + all tab views.
static MAIN_WINDOW: UiOnly<Option<Window>> = UiOnly::new(None);
/// The chrome UI browser view (toolbar), pinned to the top of the window.
static CHROME_VIEW: UiOnly<Option<BrowserView>> = UiOnly::new(None);
/// Height of the chrome toolbar, in window-bounds units.
pub const CHROME_HEIGHT: i32 = 96;

pub fn register_window(window: Window) {
    *MAIN_WINDOW.lock() = Some(window);
}

pub fn register_chrome_view(view: BrowserView) {
    *CHROME_VIEW.lock() = Some(view);
}

pub fn active_id() -> Option<u64> {
    *ACTIVE.lock()
}

pub fn tab_ids() -> Vec<u64> {
    TAB_ORDER.lock().clone()
}

pub fn tab_title(id: u64) -> Option<String> {
    TABS.lock().get(&id).map(|t| t.title.clone())
}

pub fn tab_url(id: u64) -> Option<String> {
    TABS.lock().get(&id).map(|t| t.url.clone())
}

/// Create a content tab pointing at `url`, add it to the window, and make it
/// active. Returns the new tab id.
pub fn create_tab(url: &str) -> Option<u64> {
    let window = MAIN_WINDOW.lock().clone();
    let window = window?;
    let id = crate::engine::get().next_tab_id();

    let mut client = Some(TabClient::new(id));
    let cef_url = CefString::from(url);
    let settings = BrowserSettings::default();
    let browser_view = browser_view_create(
        client.as_mut(),
        Some(&cef_url),
        Some(&settings),
        None,
        None,
        None, // popup delegate: added in a later increment
    );
    let browser_view = browser_view?;

    let entry = TabEntry {
        id,
        browser: None,
        browser_view: browser_view.clone(),
        title: "New Tab".to_string(),
        url: url.to_string(),
        loading: true,
    };

    TABS.lock().insert(id, entry);
    TAB_ORDER.lock().push(id);
    *ACTIVE.lock() = Some(id);

    // Add the view to the window and lay everything out.
    let mut view = View::from(&browser_view);
    window.add_child_view(Some(&mut view));
    relayout();
    Some(id)
}

/// Close a tab and remove its view from the window.
pub fn close_tab(id: u64) {
    let entry = TABS.lock().remove(&id);
    TAB_ORDER.lock().retain(|x| *x != id);
    if let Some(window) = MAIN_WINDOW.lock().clone() {
        if let Some(entry) = &entry {
            let mut view = View::from(&entry.browser_view);
            // Detach by removing from the window's child list.
            window.remove_child_view(Some(&mut view));
        }
    }
    if *ACTIVE.lock() == Some(id) {
        let next = TAB_ORDER.lock().last().copied();
        *ACTIVE.lock() = next;
        if next.is_none() {
            // Last tab closed: quit the browser.
            quit_message_loop();
        } else {
            activate_tab(next.unwrap());
        }
    }
    relayout();
}

/// Make `id` the visible tab.
pub fn activate_tab(id: u64) {
    *ACTIVE.lock() = Some(id);
    relayout();
}

/// Navigate a tab to `url` (bypasses the address-bar resolution, but the
/// navigation still passes the HTTPS-only guard in `on_before_browse`).
pub fn navigate(id: u64, url: &str) {
    let browser = TABS
        .lock()
        .get(&id)
        .and_then(|t| t.browser.clone().or_else(|| t.browser_view.browser()));
    let maybe_frame = browser.and_then(|b| b.main_frame());
    if let Some(frame) = maybe_frame {
        let cef_url = CefString::from(url);
        frame.load_url(Some(&cef_url));
    }
}

/// Record the tab's `Browser` once CEF has created it (UI thread only).
pub fn set_browser(id: u64, browser: Browser) {
    if let Some(tab) = TABS.lock().get_mut(&id) {
        tab.browser = Some(browser);
    }
}

/// Run `f` with the tab's `Browser` handle (UI thread only).
pub fn with_browser<R>(id: u64, f: impl FnOnce(&Browser) -> R) -> Option<R> {
    let guard = TABS.lock();
    let entry = guard.get(&id)?;
    let browser = entry.browser.clone().or_else(|| entry.browser_view.browser())?;
    Some(f(&browser))
}

/// Called from the tab's display/load handlers to keep registry state fresh.
pub fn update_state(id: u64, title: Option<String>, url: Option<String>, loading: Option<bool>) {
    if let Some(tab) = TABS.lock().get_mut(&id) {
        if let Some(t) = title {
            tab.title = t;
        }
        if let Some(u) = url {
            tab.url = u;
        }
        if let Some(l) = loading {
            tab.loading = l;
        }
    }
}

/// Reposition the chrome view (top) and the active tab view (below it) to
/// fill the window. Inactive tabs are hidden.
pub fn relayout() {
    let Some(window) = MAIN_WINDOW.lock().clone() else {
        return;
    };
    let bounds = window.bounds();
    let w = bounds.width;
    let h = bounds.height;
    let chrome_h = CHROME_HEIGHT.min(h);

    if let Some(chrome_view) = CHROME_VIEW.lock().clone() {
        let view = View::from(&chrome_view);
        view.set_bounds(Some(&Rect {
            x: 0,
            y: 0,
            width: w,
            height: chrome_h,
        }));
        view.set_visible(1);
    }

    let active = *ACTIVE.lock();
    let tabs = TABS.lock();
    for (id, entry) in tabs.iter() {
        let view = View::from(&entry.browser_view);
        if Some(*id) == active {
            view.set_bounds(Some(&Rect {
                x: 0,
                y: chrome_h,
                width: w,
                height: (h - chrome_h).max(0),
            }));
            view.set_visible(1);
        } else {
            view.set_visible(0);
        }
    }
}
