//! Stage 4: the tab registry.
//!
//! Every tab is an independent off-screen (OSR) Chromium browser. Only the
//! active tab renders; background tabs are told they are hidden (so they stop
//! painting) but keep their last frame cached, so switching is instant.
//!
//! All CEF callbacks and commands run on the main thread (the winit loop
//! pumps CEF there), so thread-locals with RefCell are enough.
//!
//! Re-entrancy rule: never call into CEF while a `TABS` borrow is held, and
//! never create/close browsers from inside a CEF callback — use [`defer`].

use cef::*;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use winit::dpi::LogicalSize;

use crate::webrender::{OsrRenderHandler, RenderHandlerBuilder};

/// The Illinor home page shown for new tabs (distinctive, offline-safe).
pub const HOME_URL: &str = "data:text/html,<html><head><title>New%20Tab</title></head><body%20style='margin:0;height:100vh;background:linear-gradient(135deg,%230ea5e9,%237c3aed);display:flex;align-items:center;justify-content:center;font-family:sans-serif'><div%20style='text-align:center;color:white'><h1%20style='font-size:72px;margin:0'>ILLINOR%20OSR</h1><p%20style='font-size:30px'>off-screen%20rendering%20milestone</p></div></body></html>";

pub struct TabEntry {
    pub id: u64,
    pub browser: Browser,
    pub title: String,
    pub url: String,
    pub loading: bool,
    pub size: Rc<RefCell<LogicalSize<f32>>>,
}

thread_local! {
    static TABS: RefCell<Vec<TabEntry>> = const { RefCell::new(Vec::new()) };
    static ACTIVE: Cell<u64> = const { Cell::new(0) };
    static NEXT_ID: Cell<u64> = const { Cell::new(1) };
    static DEVICE: RefCell<Option<wgpu::Device>> = const { RefCell::new(None) };
    static QUEUE: RefCell<Option<wgpu::Queue>> = const { RefCell::new(None) };
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
    static ACCEL: Cell<bool> = const { Cell::new(false) };
    static CONTENT_SIZE: Cell<LogicalSize<f32>> = const {
        Cell::new(LogicalSize::new(800.0, 504.0))
    };
    /// Work queued from inside CEF callbacks, run from the main loop.
    static DEFERRED: RefCell<Vec<Box<dyn FnOnce()>>> = const { RefCell::new(Vec::new()) };
}

/// Queue `f` to run on the main loop, outside any CEF callback.
pub fn defer(f: impl FnOnce() + 'static) {
    DEFERRED.with(|d| d.borrow_mut().push(Box::new(f)));
}

/// Run everything queued with [`defer`]. Called once per main-loop turn.
pub fn run_deferred() {
    loop {
        let batch = DEFERRED.with(|d| std::mem::take(&mut *d.borrow_mut()));
        if batch.is_empty() {
            break;
        }
        for f in batch {
            f();
        }
    }
}

/// Called once from window setup so tabs can create browsers.
pub fn init(device: wgpu::Device, queue: wgpu::Queue, scale: f32, accel: bool) {
    DEVICE.with(|d| *d.borrow_mut() = Some(device));
    QUEUE.with(|q| *q.borrow_mut() = Some(queue));
    SCALE.set(scale);
    ACCEL.set(accel);
}

pub fn set_content_size(size: LogicalSize<f32>) {
    CONTENT_SIZE.set(size);
}

fn window_info() -> WindowInfo {
    let accel = ACCEL.get();
    WindowInfo {
        windowless_rendering_enabled: true as _,
        shared_texture_enabled: accel as _,
        external_begin_frame_enabled: accel as _,
        ..Default::default()
    }
}

fn browser_of(id: u64) -> Option<Browser> {
    TABS.with(|t| {
        t.borrow()
            .iter()
            .find(|e| e.id == id)
            .map(|e| e.browser.clone())
    })
}

fn all_browsers() -> Vec<Browser> {
    TABS.with(|t| t.borrow().iter().map(|e| e.browser.clone()).collect())
}

pub fn exists(id: u64) -> bool {
    TABS.with(|t| t.borrow().iter().any(|e| e.id == id))
}

/// Make `id` the visible tab: hide the previous one, show + repaint the new
/// one and hand it keyboard focus if the content area owns focus.
fn set_active(id: u64) {
    let previous = ACTIVE.replace(id);
    if previous != id {
        if let Some(host) = browser_of(previous).and_then(|b| b.host()) {
            host.set_focus(0);
            host.was_hidden(1);
        }
    }
    if let Some(host) = browser_of(id).and_then(|b| b.host()) {
        host.was_hidden(0);
        host.invalidate(PaintElementType::default());
    }
    crate::input::apply_focus();
    crate::webrender::mark_dirty();
}

/// Create a tab browser for `url` and make it active. Returns the tab id,
/// or `None` when the browser could not be created.
pub fn create_tab(url: &str) -> Option<u64> {
    let (device, queue, scale) = (
        DEVICE.with(|d| d.borrow().clone()),
        QUEUE.with(|q| q.borrow().clone()),
        SCALE.get(),
    );
    let (Some(device), Some(queue)) = (device, queue) else {
        eprintln!("[illinor-tabs] create_tab before init");
        return None;
    };
    let id = NEXT_ID.get();
    NEXT_ID.set(id + 1);
    let size = CONTENT_SIZE.get();
    let (rh, tab_size) = OsrRenderHandler::new(device, queue, scale, size, 0, id);
    let mut client = TabClient::new(RenderHandlerBuilder::build(rh), id);
    let cef_url = CefString::from(url);
    let browser = browser_host_create_browser_sync(
        Some(&window_info()),
        Some(&mut client),
        Some(&cef_url),
        Some(&BrowserSettings {
            windowless_frame_rate: 60,
            ..Default::default()
        }),
        None,
        None,
    );
    let Some(browser) = browser else {
        eprintln!("[illinor-tabs] tab browser creation failed for {url}");
        return None;
    };
    eprintln!("[illinor-tabs] created tab {id}: {url}");
    TABS.with(|t| {
        t.borrow_mut().push(TabEntry {
            id,
            browser,
            title: String::new(),
            url: url.to_string(),
            loading: true,
            size: tab_size,
        })
    });
    set_active(id);
    push_state();
    Some(id)
}

pub fn create_home_tab() -> Option<u64> {
    // ILLINOR_HOME_URL overrides the home page (used for repro/testing).
    let url = std::env::var("ILLINOR_HOME_URL").unwrap_or_else(|_| HOME_URL.to_string());
    create_tab(&url)
}

pub fn active_id() -> u64 {
    ACTIVE.get()
}

pub fn active_browser() -> Option<Browser> {
    browser_of(active_id())
}

pub fn with_all_hosts<F: FnMut(&mut BrowserHost)>(mut f: F) {
    for browser in all_browsers() {
        if let Some(mut host) = browser.host() {
            f(&mut host);
        }
    }
}

pub fn activate(id: u64) {
    if exists(id) && id != active_id() {
        set_active(id);
        push_state();
    }
}

/// Close the tab with `id`. If the closed tab was active, activation moves
/// to its neighbour; closing the last tab opens a fresh home tab.
pub fn close_tab(id: u64) {
    let was_active = active_id() == id;
    let removed = TABS.with(|t| {
        let mut tabs = t.borrow_mut();
        let pos = tabs.iter().position(|e| e.id == id)?;
        let entry = tabs.remove(pos);
        // Neighbour that inherits activation: the tab now at the same index,
        // else the new last tab.
        let next = tabs.get(pos).or_else(|| tabs.last()).map(|e| e.id);
        Some((entry, next))
    });
    let Some((entry, next)) = removed else {
        return;
    };
    // Drop the closed tab's paint texture (avoids stale bind groups).
    CONTENT_TEXTURES.with(|m| {
        m.borrow_mut().remove(&entry.id);
    });
    // Force-close: the tab is already gone from the strip, so a page's
    // `beforeunload` prompt must not keep a zombie browser alive.
    if let Some(host) = entry.browser.host() {
        host.close_browser(1);
    }
    drop(entry);

    match next {
        Some(nid) => {
            if was_active {
                set_active(nid);
            }
            push_state();
        }
        None => {
            if create_home_tab().is_none() {
                push_state();
            }
        }
    }
}

pub fn close_active() {
    close_tab(active_id());
}

/// Close every tab browser (application shutdown).
pub fn close_all() {
    let entries = TABS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    CONTENT_TEXTURES.with(|m| m.borrow_mut().clear());
    for entry in entries {
        if let Some(host) = entry.browser.host() {
            host.close_browser(1);
        }
    }
}

/// Turn address-bar input into a URL: explicit URLs pass through, bare
/// hostnames get `https://`, everything else becomes a search.
pub fn resolve_input(input: &str) -> Option<String> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }
    let has_scheme = input.contains("://")
        || ["about:", "data:", "chrome:", "view-source:", "file:", "blob:"]
            .iter()
            .any(|p| input.starts_with(p));
    Some(if has_scheme {
        input.to_string()
    } else if !input.contains(char::is_whitespace)
        && (input.contains('.') || input.starts_with("localhost") || input.starts_with('['))
    {
        format!("https://{input}")
    } else {
        format!("https://duckduckgo.com/?q={}", percent_encode(input))
    })
}

/// Resolve address-bar input (URL vs search) and navigate the active tab.
pub fn navigate_active(input: &str) {
    let Some(target) = resolve_input(input) else {
        return;
    };
    let id = active_id();
    match browser_of(id).and_then(|b| b.main_frame()) {
        Some(frame) => {
            let url = CefString::from(target.as_str());
            frame.load_url(Some(&url));
        }
        None => {
            eprintln!("[illinor-tabs] navigate failed for {target}");
            return;
        }
    }
    TABS.with(|t| {
        if let Some(entry) = t.borrow_mut().iter_mut().find(|e| e.id == id) {
            entry.url = target;
            entry.loading = true;
        }
    });
    // The page, not the toolbar, should now receive keyboard input.
    crate::input::focus_slot(crate::input::SLOT_CONTENT);
    push_state();
}

pub fn reload_active() {
    if let Some(browser) = active_browser() {
        browser.reload();
    }
}

pub fn go_back_active() {
    if let Some(browser) = active_browser() {
        if browser.can_go_back() != 0 {
            browser.go_back();
        }
    }
}

pub fn go_forward_active() {
    if let Some(browser) = active_browser() {
        if browser.can_go_forward() != 0 {
            browser.go_forward();
        }
    }
}

/// Called from a tab's handlers (title / address / loading changes).
pub fn update_state(id: u64, title: Option<String>, url: Option<String>, loading: Option<bool>) {
    let changed = TABS.with(|t| {
        let mut tabs = t.borrow_mut();
        let Some(entry) = tabs.iter_mut().find(|e| e.id == id) else {
            return false;
        };
        let mut changed = false;
        if let Some(u) = url.filter(|u| !u.is_empty() && *u != entry.url) {
            // A new document: its title arrives separately.
            entry.url = u;
            entry.title.clear();
            changed = true;
        }
        if let Some(t) = title.filter(|t| !t.is_empty() && *t != entry.title) {
            entry.title = t;
            changed = true;
        }
        if let Some(l) = loading.filter(|l| *l != entry.loading) {
            entry.loading = l;
            changed = true;
        }
        changed
    });
    if changed {
        push_state();
    }
}

/// Resize every tab to the current content region.
pub fn resize_all(size: LogicalSize<f32>) {
    set_content_size(size);
    let browsers: Vec<Browser> = TABS.with(|t| {
        t.borrow()
            .iter()
            .map(|entry| {
                *entry.size.borrow_mut() = size;
                entry.browser.clone()
            })
            .collect()
    });
    for browser in browsers {
        if let Some(host) = browser.host() {
            host.was_resized();
        }
    }
}

/// What the address bar shows for `url` (the built-in home page is blank).
fn display_url(url: &str) -> &str {
    if url == HOME_URL { "" } else { url }
}

/// Short label for a tab that has no title yet.
fn fallback_title(url: &str) -> String {
    if url == HOME_URL || url.is_empty() {
        return "New Tab".to_string();
    }
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    let label: String = host.chars().take(40).collect();
    if label.is_empty() {
        "Tab".to_string()
    } else {
        label
    }
}

/// Push the tab strip + active URL into the chrome toolbar.
pub fn push_state() {
    let active = active_id();
    let (tabs_json, active_url) = TABS.with(|t| {
        let mut items = Vec::new();
        let mut active_url = String::new();
        for e in t.borrow().iter() {
            let title = if e.title.is_empty() {
                fallback_title(&e.url)
            } else {
                e.title.clone()
            };
            items.push(format!(
                r#"{{"id":{},"title":{},"url":{},"active":{},"loading":{}}}"#,
                e.id,
                crate::chrome_osr::js_string(&title),
                crate::chrome_osr::js_string(display_url(&e.url)),
                e.id == active,
                e.loading,
            ));
            if e.id == active {
                active_url = display_url(&e.url).to_string();
            }
        }
        (items.join(","), active_url)
    });
    let payload = format!(
        r#"{{"tabs":[{}],"activeId":{},"activeUrl":{}}}"#,
        tabs_json,
        active,
        crate::chrome_osr::js_string(&active_url)
    );
    crate::chrome_osr::push_js(&format!(
        "window.illinorRenderState && illinorRenderState({})",
        payload
    ));
}

pub fn content_texture(id: u64) -> Option<wgpu::BindGroup> {
    CONTENT_TEXTURES.with(|m| m.borrow().get(&id).cloned())
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Per-tab CEF client: OSR render + title/URL tracking + popup handling
// ---------------------------------------------------------------------------

wrap_client! {
    pub struct TabClient {
        render_handler: RenderHandler,
        tab_id: u64,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render_handler.clone())
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(TabDisplayHandler::new(self.tab_id))
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(TabLoadHandler::new(self.tab_id))
        }
        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(TabLifeSpanHandler::new(self.tab_id))
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(TabRequestHandler::new(self.tab_id))
        }
    }
}

wrap_display_handler! {
    pub struct TabDisplayHandler {
        tab_id: u64,
    }

    impl DisplayHandler {
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let title = title.map(CefString::to_string).unwrap_or_default();
            if !title.is_empty() {
                crate::tabs_osr::update_state(self.tab_id, Some(title), None, None);
            }
        }
        fn on_address_change(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            url: Option<&CefString>,
        ) {
            // Only the top-level document belongs in the address bar.
            if frame.map(|f| f.is_main() == 0).unwrap_or(false) {
                return;
            }
            let url = url.map(CefString::to_string).unwrap_or_default();
            if !url.is_empty() {
                crate::tabs_osr::update_state(self.tab_id, None, Some(url), None);
            }
        }
    }
}

wrap_load_handler! {
    pub struct TabLoadHandler {
        tab_id: u64,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: ::std::os::raw::c_int,
            _can_go_back: ::std::os::raw::c_int,
            _can_go_forward: ::std::os::raw::c_int,
        ) {
            crate::tabs_osr::update_state(self.tab_id, None, None, Some(is_loading != 0));
        }
    }
}

wrap_life_span_handler! {
    pub struct TabLifeSpanHandler {
        tab_id: u64,
    }

    impl LifeSpanHandler {
        /// `target=_blank` links and `window.open` would otherwise create a
        /// popup browser that shares this tab's client — and therefore paints
        /// over this tab's texture. Open them as real tabs instead.
        fn on_before_popup(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _popup_id: ::std::os::raw::c_int,
            target_url: Option<&CefString>,
            _target_frame_name: Option<&CefString>,
            _target_disposition: WindowOpenDisposition,
            _user_gesture: ::std::os::raw::c_int,
            _popup_features: Option<&PopupFeatures>,
            _window_info: Option<&mut WindowInfo>,
            _client: Option<&mut Option<Client>>,
            _settings: Option<&mut BrowserSettings>,
            _extra_info: Option<&mut Option<DictionaryValue>>,
            _no_javascript_access: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let url = target_url.map(CefString::to_string).unwrap_or_default();
            if !url.is_empty() {
                eprintln!("[illinor-tabs] popup from tab {} → new tab: {url}", self.tab_id);
                crate::tabs_osr::defer(move || {
                    crate::tabs_osr::create_tab(&url);
                });
            }
            1 // cancel the popup browser
        }
    }
}

wrap_request_handler! {
    pub struct TabRequestHandler {
        tab_id: u64,
    }

    impl RequestHandler {
        fn on_render_process_terminated(
            &self,
            _browser: Option<&mut Browser>,
            _status: TerminationStatus,
            error_code: ::std::os::raw::c_int,
            _error_string: Option<&CefString>,
        ) {
            eprintln!(
                "[illinor-tabs] renderer for tab {} terminated (code {error_code})",
                self.tab_id
            );
            crate::tabs_osr::update_state(self.tab_id, None, None, Some(false));
            crate::chrome_osr::toast("error", "page crashed", "press Reload to try again");
        }
    }
}

/// Per-tab paint output, keyed by tab id (written from paint callbacks).
thread_local! {
    pub static CONTENT_TEXTURES: RefCell<HashMap<u64, wgpu::BindGroup>> =
        RefCell::new(HashMap::new());
}
