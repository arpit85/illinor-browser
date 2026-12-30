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
    /// URL a block page is standing in for (shown in the address bar).
    pub blocked: Option<String>,
    pub size: Rc<RefCell<LogicalSize<f32>>>,
}

/// Marker that opens every block page's HTML (and therefore its data: URL).
const BLOCK_PAGE_MARKER: &str = "<!--illinor-blocked-->";

fn is_block_page(url: &str) -> bool {
    url.starts_with("data:text/html;charset=utf-8,%3C%21--illinor-blocked--%3E")
}

/// Replace tab `id`'s content with a block page explaining why `url` was
/// refused. `heading` and `detail` are plain text.
fn show_block_page(id: u64, url: &str, heading: &str, detail: &str) {
    use crate::chrome_osr::html_escape as esc;
    let html = format!(
        "{BLOCK_PAGE_MARKER}<!doctype html><html><head><meta charset=\"utf-8\"><title>Blocked</title>\
<style>body{{margin:0;height:100vh;display:flex;align-items:center;justify-content:center;\
background:#1e1e2e;color:#eee;font-family:-apple-system,system-ui,sans-serif}}\
main{{max-width:640px;padding:32px}}h1{{color:#f38ba8;font-size:28px;margin:0 0 12px}}\
p{{line-height:1.5;color:#cdd6f4}}code{{display:block;margin-top:16px;padding:12px;border-radius:8px;\
background:#11111b;color:#a6adc8;word-break:break-all;font-size:13px}}</style></head>\
<body><main><h1>{}</h1><p>{}</p><code>{}</code></main></body></html>",
        esc(heading),
        esc(detail),
        esc(url),
    );
    let page = crate::chrome_osr::html_data_url(&html);
    let Some(frame) = browser_of(id).and_then(|b| b.main_frame()) else {
        return;
    };
    TABS.with(|t| {
        if let Some(entry) = t.borrow_mut().iter_mut().find(|e| e.id == id) {
            entry.blocked = Some(url.to_string());
        }
    });
    frame.load_url(Some(&CefString::from(page.as_str())));
}

thread_local! {
    /// Recent http→https upgrades per tab: (target, when, how many in a row).
    /// A site that keeps redirecting back to http would otherwise loop.
    static UPGRADES: RefCell<HashMap<u64, (String, std::time::Instant, u32)>> =
        RefCell::new(HashMap::new());
}

/// Record an upgrade to `target`; false when it is looping.
fn upgrade_allowed(id: u64, target: &str) -> bool {
    UPGRADES.with(|u| {
        let mut u = u.borrow_mut();
        let now = std::time::Instant::now();
        let count = match u.get(&id) {
            Some((last, at, n))
                if last == target && now.duration_since(*at).as_secs() < 10 =>
            {
                n + 1
            }
            _ => 1,
        };
        u.insert(id, (target.to_string(), now, count));
        count <= 3
    })
}

/// Apply the security policy to a navigation in tab `id`. Returns true when
/// the navigation must be cancelled. Runs inside a CEF callback, so any
/// follow-up load is deferred to the main loop.
fn police_navigation(id: u64, url: &str, main_frame: bool) -> bool {
    use crate::shield::Verdict;
    if is_block_page(url) || url == HOME_URL {
        return false;
    }
    match crate::shield::check_navigation(url) {
        Verdict::Allow => false,
        // Sub-frames are simply refused; only the tab itself gets a page.
        _ if !main_frame => {
            eprintln!("[illinor-shield] refused sub-frame navigation: {url}");
            true
        }
        Verdict::Upgrade(target) => {
            let from = url.to_string();
            if upgrade_allowed(id, &target) {
                eprintln!("[illinor-shield] upgrading to HTTPS: {from}");
                defer(move || {
                    if let Some(frame) = browser_of(id).and_then(|b| b.main_frame()) {
                        frame.load_url(Some(&CefString::from(target.as_str())));
                    }
                });
            } else {
                eprintln!("[illinor-shield] HTTPS upgrade loop, blocking: {from}");
                defer(move || {
                    show_block_page(
                        id,
                        &from,
                        "This site is not available over HTTPS",
                        "Illinor only makes encrypted connections. This site keeps \
                         sending the browser back to an unencrypted http:// address, \
                         so it was not loaded.",
                    )
                });
            }
            true
        }
        Verdict::Phishing(host) => {
            eprintln!("[illinor-shield] blocked phishing/malware host: {host}");
            let from = url.to_string();
            defer(move || {
                show_block_page(
                    id,
                    &from,
                    "Dangerous site blocked",
                    &format!(
                        "{host} is on the phishing and malware blocklist. Sites on this \
                         list try to steal passwords or install harmful software, so \
                         Illinor did not load it."
                    ),
                )
            });
            true
        }
        Verdict::Scheme(scheme) => {
            eprintln!("[illinor-shield] blocked scheme {scheme}: {url}");
            let from = url.to_string();
            defer(move || {
                show_block_page(
                    id,
                    &from,
                    "This kind of address is blocked",
                    &format!(
                        "Illinor does not open {scheme}: addresses in a tab. Only \
                         encrypted https:// pages are loaded."
                    ),
                )
            });
            true
        }
    }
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
        // A fullscreen video does not follow the user to another tab.
        if crate::ui::is_page_fullscreen() {
            if let Some(host) = browser_of(previous).and_then(|b| b.host()) {
                host.exit_fullscreen(1);
            }
            crate::ui::set_page_fullscreen(false);
        }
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
            // Off-screen browsers are transparent by default, which would
            // show the window's black clear colour behind every page that
            // does not set its own background. Opaque white, as sites expect.
            background_color: 0xFFFF_FFFF,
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
            blocked: None,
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
    crate::webrender::clear_popup_for_tab(entry.id);
    if was_active && crate::ui::is_page_fullscreen() {
        crate::ui::set_page_fullscreen(false);
    }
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

/// Delete the current site's cookies (after asking) and reload the tab.
pub fn clear_cookies_active() {
    let id = active_id();
    let url = TABS.with(|t| {
        t.borrow().iter().find(|e| e.id == id).map(|e| e.url.clone())
    });
    let host = url
        .and_then(|u| url::Url::parse(&u).ok())
        .and_then(|u| u.host_str().map(str::to_string));
    let Some(host) = host.filter(|h| !h.is_empty()) else {
        crate::chrome_osr::toast("info", "No website open", "there are no cookies to clear");
        return;
    };
    let sure = crate::dialogs::confirm(
        &format!("Clear cookies for {host}?"),
        "You will be signed out of this site, and of related sites that share its cookies.",
        "Clear",
        "Cancel",
    );
    if !sure {
        return;
    }
    let label = host.clone();
    let started = crate::profile::clear_site_cookies(&host, move || {
        crate::chrome_osr::toast("info", "Cookies cleared", &label);
        if let Some(browser) = browser_of(id) {
            browser.reload();
        }
    });
    if !started {
        crate::chrome_osr::toast("error", "Could not clear cookies", &host);
    }
}

/// Leave element fullscreen (video) in the active tab.
pub fn exit_fullscreen_active() {
    if let Some(host) = active_browser().and_then(|b| b.host()) {
        host.exit_fullscreen(1);
    }
}

/// Zoom the active tab one step in (`Some(1.0)`), out (`Some(-1.0)`) or back
/// to 100% (`None`). Chromium zoom levels are exponents of 1.2.
pub fn zoom_active(step: Option<f64>) {
    let Some(host) = active_browser().and_then(|b| b.host()) else {
        return;
    };
    let level = match step {
        Some(s) => (host.zoom_level() + s * 0.5).clamp(-3.0, 4.5),
        None => 0.0,
    };
    host.set_zoom_level(level);
    let percent = (1.2f64.powf(level) * 100.0).round();
    crate::chrome_osr::toast("info", "Zoom", &format!("{percent}%"));
}

/// Search the active tab for `text`. `next` continues the current search.
pub fn find_active(text: &str, forward: bool, next: bool) {
    let Some(host) = active_browser().and_then(|b| b.host()) else {
        return;
    };
    if text.is_empty() {
        host.stop_finding(1);
        crate::chrome_osr::push_js("window.illinorFindResult && illinorFindResult(0,0)");
        return;
    }
    host.find(Some(&CefString::from(text)), forward as _, 0, next as _);
}

pub fn stop_find_active() {
    if let Some(host) = active_browser().and_then(|b| b.host()) {
        host.stop_finding(1);
    }
    crate::input::focus_slot(crate::input::SLOT_CONTENT);
}

/// Host part of a URL, for dialog titles ("example.com says").
fn origin_label(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_string))
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "This page".to_string())
}

/// A safe file name for a download: no directories, no hidden files.
fn sanitize_file_name(name: &str) -> String {
    let base = name.rsplit(['/', '\\']).next().unwrap_or("");
    let cleaned: String = base
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, ':' | '\0'))
        .collect();
    let cleaned = cleaned.trim().trim_start_matches('.').trim();
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned.chars().take(200).collect()
    }
}

/// `~/Downloads/<name>`, with " (2)", " (3)", … added if the name is taken.
fn download_path(name: &str) -> Option<std::path::PathBuf> {
    let dir = std::path::PathBuf::from(std::env::var_os("HOME")?).join("Downloads");
    std::fs::create_dir_all(&dir).ok()?;
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    (1..1000)
        .map(|n| {
            if n == 1 {
                dir.join(name)
            } else {
                dir.join(format!("{stem} ({n}){ext}"))
            }
        })
        .find(|p| !p.exists())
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

/// What the address bar shows for a tab: blank for the built-in home page,
/// the refused address for a block page, otherwise the page's URL.
fn display_url(entry: &TabEntry) -> &str {
    if entry.url == HOME_URL {
        ""
    } else if is_block_page(&entry.url) {
        entry.blocked.as_deref().unwrap_or("")
    } else {
        &entry.url
    }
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
                crate::chrome_osr::js_string(display_url(e)),
                e.id == active,
                e.loading,
            ));
            if e.id == active {
                active_url = display_url(e).to_string();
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
        fn download_handler(&self) -> Option<DownloadHandler> {
            Some(TabDownloadHandler::new())
        }
        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(TabJsdialogHandler::new())
        }
        fn permission_handler(&self) -> Option<PermissionHandler> {
            Some(TabPermissionHandler::new())
        }
        fn find_handler(&self) -> Option<FindHandler> {
            Some(TabFindHandler::new(self.tab_id))
        }
    }
}

// ---------------------------------------------------------------------------
// Downloads: ask first, then save into ~/Downloads
// ---------------------------------------------------------------------------

thread_local! {
    /// Download ids already reported as finished (updates repeat).
    static DOWNLOADS_REPORTED: RefCell<std::collections::HashSet<u32>> =
        RefCell::new(std::collections::HashSet::new());
}

wrap_download_handler! {
    pub struct TabDownloadHandler;

    impl DownloadHandler {
        /// Downloads are allowed to start; `on_before_download` then asks
        /// the user. (The binding's default answer here is "no".)
        fn can_download(
            &self,
            _browser: Option<&mut Browser>,
            _url: Option<&CefString>,
            _request_method: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            1
        }

        fn on_before_download(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            suggested_name: Option<&CefString>,
            callback: Option<&mut BeforeDownloadCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback.map(|c| c.clone()) else {
                return 0;
            };
            let name = sanitize_file_name(
                &suggested_name.map(CefString::to_string).unwrap_or_default(),
            );
            let source = download_item
                .map(|d| CefString::from(&d.url()).to_string())
                .unwrap_or_default();
            // Never save a file the user did not agree to (drive-by
            // downloads). Not answering `callback` cancels the download.
            defer(move || {
                let from = origin_label(&source);
                let wanted = crate::dialogs::confirm(
                    &format!("Download “{}”?", crate::dialogs::clip(&name, 80)),
                    &format!("From {from}. It will be saved to your Downloads folder."),
                    "Download",
                    "Cancel",
                );
                if !wanted {
                    return;
                }
                match download_path(&name) {
                    Some(path) => {
                        let path = path.to_string_lossy().into_owned();
                        callback.cont(Some(&CefString::from(path.as_str())), 0);
                        crate::chrome_osr::toast("info", "Downloading", &name);
                    }
                    None => crate::chrome_osr::toast(
                        "error",
                        "Download failed",
                        "the Downloads folder is not writable",
                    ),
                }
            });
            1
        }

        fn on_download_updated(
            &self,
            _browser: Option<&mut Browser>,
            download_item: Option<&mut DownloadItem>,
            _callback: Option<&mut DownloadItemCallback>,
        ) {
            let Some(item) = download_item else { return };
            let done = item.is_complete() != 0;
            let failed = item.is_interrupted() != 0 || item.is_canceled() != 0;
            if !done && !failed {
                return;
            }
            let first = DOWNLOADS_REPORTED.with(|d| d.borrow_mut().insert(item.id()));
            if !first {
                return;
            }
            let path = CefString::from(&item.full_path()).to_string();
            let name = path.rsplit('/').next().unwrap_or("file").to_string();
            if done {
                crate::chrome_osr::toast("info", "Downloaded", &name);
            } else if !path.is_empty() {
                crate::chrome_osr::toast("error", "Download stopped", &name);
            }
        }
    }
}

// ---------------------------------------------------------------------------
// JavaScript dialogs: alert / confirm / prompt / "leave page?"
// ---------------------------------------------------------------------------

wrap_jsdialog_handler! {
    pub struct TabJsdialogHandler;

    impl JsdialogHandler {
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            origin_url: Option<&CefString>,
            dialog_type: JsdialogType,
            message_text: Option<&CefString>,
            default_prompt_text: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            _suppress_message: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback.map(|c| c.clone()) else {
                return 0;
            };
            let title = format!(
                "{} says",
                origin_label(&origin_url.map(CefString::to_string).unwrap_or_default())
            );
            let message =
                crate::dialogs::clip(&message_text.map(CefString::to_string).unwrap_or_default(), 2000);
            let default_text = default_prompt_text.map(CefString::to_string).unwrap_or_default();
            defer(move || {
                if dialog_type == JsdialogType::PROMPT {
                    match crate::dialogs::prompt(&title, &message, &default_text) {
                        Some(text) => callback.cont(1, Some(&CefString::from(text.as_str()))),
                        None => callback.cont(0, None),
                    }
                } else if dialog_type == JsdialogType::CONFIRM {
                    let ok = crate::dialogs::confirm(&title, &message, "OK", "Cancel");
                    callback.cont(ok as _, None);
                } else {
                    crate::dialogs::alert(&title, &message);
                    callback.cont(1, None);
                }
            });
            1
        }

        fn on_before_unload_dialog(
            &self,
            _browser: Option<&mut Browser>,
            _message_text: Option<&CefString>,
            is_reload: ::std::os::raw::c_int,
            callback: Option<&mut JsdialogCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback.map(|c| c.clone()) else {
                return 0;
            };
            defer(move || {
                let (title, yes) = if is_reload != 0 {
                    ("Reload this page?", "Reload")
                } else {
                    ("Leave this page?", "Leave")
                };
                let leave = crate::dialogs::confirm(
                    title,
                    "Changes you made may not be saved.",
                    yes,
                    "Stay",
                );
                callback.cont(leave as _, None);
            });
            1
        }
    }
}

// ---------------------------------------------------------------------------
// Permissions: camera, microphone, screen, location, notifications, …
// ---------------------------------------------------------------------------

wrap_permission_handler! {
    pub struct TabPermissionHandler;

    impl PermissionHandler {
        fn on_request_media_access_permission(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            requesting_origin: Option<&CefString>,
            requested_permissions: u32,
            callback: Option<&mut MediaAccessCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback.map(|c| c.clone()) else {
                return 0;
            };
            let origin = origin_label(&requesting_origin.map(CefString::to_string).unwrap_or_default());
            // cef_media_access_permission_types_t
            let mut wants = Vec::new();
            if requested_permissions & 2 != 0 {
                wants.push("camera");
            }
            if requested_permissions & 1 != 0 {
                wants.push("microphone");
            }
            if requested_permissions & (4 | 8) != 0 {
                wants.push("screen");
            }
            if wants.is_empty() {
                wants.push("camera or microphone");
            }
            let what = wants.join(" and ");
            defer(move || {
                let allow = crate::dialogs::confirm(
                    &format!("Allow {origin} to use your {what}?"),
                    "Only allow this for sites you trust. The permission lasts until the tab is closed or reloaded.",
                    "Allow",
                    "Don’t Allow",
                );
                if allow {
                    callback.cont(requested_permissions);
                } else {
                    callback.cancel();
                }
            });
            1
        }

        fn on_show_permission_prompt(
            &self,
            _browser: Option<&mut Browser>,
            _prompt_id: u64,
            requesting_origin: Option<&CefString>,
            _requested_permissions: u32,
            callback: Option<&mut PermissionPromptCallback>,
        ) -> ::std::os::raw::c_int {
            let Some(callback) = callback.map(|c| c.clone()) else {
                return 0;
            };
            let origin = origin_label(&requesting_origin.map(CefString::to_string).unwrap_or_default());
            defer(move || {
                let allow = crate::dialogs::confirm(
                    &format!("{origin} is asking for extra access"),
                    "This can include your location, notifications or the clipboard. Only allow this for sites you trust.",
                    "Allow",
                    "Don’t Allow",
                );
                callback.cont(if allow {
                    PermissionRequestResult::ACCEPT
                } else {
                    PermissionRequestResult::DENY
                });
            });
            1
        }
    }
}

// ---------------------------------------------------------------------------
// Find in page: report match counts to the toolbar
// ---------------------------------------------------------------------------

wrap_find_handler! {
    pub struct TabFindHandler {
        tab_id: u64,
    }

    impl FindHandler {
        fn on_find_result(
            &self,
            _browser: Option<&mut Browser>,
            _identifier: ::std::os::raw::c_int,
            count: ::std::os::raw::c_int,
            _selection_rect: Option<&Rect>,
            active_match_ordinal: ::std::os::raw::c_int,
            final_update: ::std::os::raw::c_int,
        ) {
            let _ = final_update; // intermediate counts are worth showing too
            if self.tab_id == crate::tabs_osr::active_id() {
                crate::chrome_osr::push_js(&format!(
                    "window.illinorFindResult && illinorFindResult({active_match_ordinal},{count})"
                ));
            }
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
        /// Hand over links, I-beam over text, resize arrows, …
        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: *mut u8,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> ::std::os::raw::c_int {
            if self.tab_id == crate::tabs_osr::active_id() {
                crate::ui::set_cursor(type_);
            }
            1
        }
        /// A page element (usually a video) entered or left fullscreen.
        fn on_fullscreen_mode_change(
            &self,
            _browser: Option<&mut Browser>,
            fullscreen: ::std::os::raw::c_int,
        ) {
            if self.tab_id == crate::tabs_osr::active_id() {
                let on = fullscreen != 0;
                crate::tabs_osr::defer(move || crate::ui::set_page_fullscreen(on));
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
        /// HTTPS-only guard + phishing/malware blocklist, for every frame.
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: ::std::os::raw::c_int,
            _is_redirect: ::std::os::raw::c_int,
        ) -> ::std::os::raw::c_int {
            let Some(request) = request else {
                return 0;
            };
            let main_frame = frame.map(|f| f.is_main() != 0).unwrap_or(true);
            let url: String = CefString::from(&request.url()).to_string();
            police_navigation(self.tab_id, &url, main_frame) as _
        }

        /// Tracker blocking for subresources. Called on the IO thread.
        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            is_navigation: ::std::os::raw::c_int,
            _is_download: ::std::os::raw::c_int,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut ::std::os::raw::c_int>,
        ) -> Option<ResourceRequestHandler> {
            // The page the user asked for is judged by `on_before_browse`;
            // tracker rules apply to what that page pulls in.
            let top_level =
                is_navigation != 0 && frame.map(|f| f.is_main() != 0).unwrap_or(false);
            if top_level {
                None
            } else {
                Some(TabResourceRequestHandler::new())
            }
        }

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

wrap_resource_request_handler! {
    pub struct TabResourceRequestHandler;

    impl ResourceRequestHandler {
        fn on_before_resource_load(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _callback: Option<&mut Callback>,
        ) -> ReturnValue {
            let Some(request) = request else {
                return ReturnValue::CONTINUE;
            };
            let url: String = CefString::from(&request.url()).to_string();
            if crate::shield::blocks_resource(&url) {
                ReturnValue::CANCEL
            } else {
                ReturnValue::CONTINUE
            }
        }
    }
}

// Per-tab paint output, keyed by tab id (written from paint callbacks).
thread_local! {
    pub static CONTENT_TEXTURES: RefCell<HashMap<u64, wgpu::BindGroup>> =
        RefCell::new(HashMap::new());
}
