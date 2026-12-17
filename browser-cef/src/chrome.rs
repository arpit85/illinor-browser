//! The browser chrome UI: a lightweight CEF-hosted page (tab strip + address
//! bar) pinned to the top of the window.
//!
//! Communication:
//!  - **chrome → Rust:** the page navigates to `illinor-cmd://<action>?...`,
//!    which `ChromeRequestHandler::on_before_browse` intercepts and cancels.
//!  - **Rust → chrome:** after any tab/state change, `push_state()` runs
//!    `illinorRenderState(...)` in the chrome page via `execute_java_script`.

use cef::*;

use crate::{engine, search, tabs};

/// The chrome page's browser, kept so Rust can push state updates to it.
static CHROME_BROWSER: tabs::UiOnly<Option<Browser>> = tabs::UiOnly::new(None);

pub fn set_chrome_browser(browser: Browser) {
    *CHROME_BROWSER.lock() = Some(browser);
}

/// Emit a security event (guard upgrade/block, phishing block) as a toast in
/// the chrome UI. Also logs.
pub fn emit_guard_event(kind: &str, from: &str, detail: &str) {
    tracing::info!("[guard-event] {kind}: {from} ({detail})");
    let payload = serde_json::json!({ "kind": kind, "from": from, "to": detail });
    push_js(&format!(
        "window.illinorToast && illinorToast({})",
        js_string(&payload.to_string())
    ));
}

/// Push the current tab list + active URL to the chrome UI.
pub fn push_state() {
    let ids = tabs::tab_ids();
    let active = tabs::active_id();
    let tabs_json: Vec<_> = ids
        .iter()
        .filter_map(|id| {
            let title = tabs::tab_title(*id)?;
            let url = tabs::tab_url(*id).unwrap_or_default();
            Some(serde_json::json!({
                "id": id,
                "title": title,
                "url": url,
                "active": active == Some(*id),
            }))
        })
        .collect();
    let active_url = active.and_then(tabs::tab_url).unwrap_or_default();
    let payload = serde_json::json!({ "tabs": tabs_json, "activeUrl": active_url });
    push_js(&format!(
        "window.illinorRenderState && illinorRenderState({})",
        js_string(&payload.to_string())
    ));
}

/// Run a JS snippet in the chrome page (best-effort; no-op before it loads).
fn push_js(script: &str) {
    let maybe_frame = CHROME_BROWSER.lock().clone().and_then(|b| b.main_frame());
    if let Some(frame) = maybe_frame {
        let code = CefString::from(script);
        let url = CefString::from("illinor://chrome");
        frame.execute_java_script(Some(&code), Some(&url), 0);
    }
}

/// JSON-encode a Rust string as a JS string literal.
fn js_string(s: &str) -> String {
    serde_json::Value::String(s.to_string()).to_string()
}

// ---------------------------------------------------------------------------
// Command channel: illinor-cmd://<action>
// ---------------------------------------------------------------------------

wrap_client! {
    pub struct ChromeClient;

    impl Client {
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(ChromeRequestHandler::new())
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(ChromeLoadHandler::new())
        }
    }
}

wrap_request_handler! {
    struct ChromeRequestHandler;

    impl RequestHandler {
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: i32,
            _is_redirect: i32,
        ) -> i32 {
            let Some(request) = request else {
                return 0;
            };
            let url_str: String = CefString::from(&request.url()).to_string();
            // Only intercept our command scheme; let the chrome page load normally.
            if !url_str.starts_with("illinor-cmd://") {
                return 0;
            }
            handle_command(&url_str);
            1 // cancel the navigation; the page stays put
        }
    }
}

fn handle_command(cmd: &str) {
    let Ok(url) = url::Url::parse(cmd) else {
        return;
    };
    let action = url.host_str().unwrap_or("");
    let params: std::collections::HashMap<_, _> = url.query_pairs().collect();
    let arg = params.get("url").map(|s| s.to_string());
    let id = params.get("id").and_then(|s| s.parse::<u64>().ok());

    tracing::debug!("[chrome] command: {action} {arg:?} {id:?}");

    match action {
        "navigate" => {
            if let Some(input) = arg {
                navigate_active(&input);
            }
        }
        "newtab" => {
            tabs::create_tab("about:blank");
            push_state();
        }
        "closetab" => {
            if let Some(id) = id.or(tabs::active_id()) {
                tabs::close_tab(id);
                push_state();
            }
        }
        "activate" => {
            if let Some(id) = id {
                tabs::activate_tab(id);
                push_state();
            }
        }
        "reload" => {
            if let Some(id) = id.or(tabs::active_id()) {
                if let Some(u) = tabs::tab_url(id) {
                    tabs::navigate(id, &u);
                }
            }
        }
        "back" | "forward" => {
            let script = if action == "back" {
                "history.back()"
            } else {
                "history.forward()"
            };
            if let Some(id) = tabs::active_id() {
                if let Some(frame) = active_frame(id) {
                    let frame = frame;
                    let code = CefString::from(script);
                    let u = CefString::from("illinor://chrome");
                    frame.execute_java_script(Some(&code), Some(&u), 0);
                }
            }
        }
        "toggle_tor" => {
            // Wired up in the Tor increment.
            tracing::info!("[chrome] toggle_tor: not yet wired (Tor increment pending)");
        }
        _ => tracing::warn!("[chrome] unknown command: {action}"),
    }
}

/// Resolve address-bar input (URL vs search vs internal page) and navigate.
fn navigate_active(input: &str) {
    let eng = engine::get();
    let settings = eng.settings();
    let tor_on = eng.tor_active.load(std::sync::atomic::Ordering::SeqCst);
    let active = tabs::active_id();

    match search::resolve(&settings, tor_on, input) {
        Ok(search::Resolved::External(u)) => {
            let target = u.to_string();
            match active {
                Some(id) => {
                    tabs::update_state(id, None, Some(target.clone()), Some(true));
                    tabs::navigate(id, &target);
                }
                None => {
                    tabs::create_tab(&target);
                }
            }
        }
        Ok(search::Resolved::Internal(_file, page)) => {
            // Internal pages (settings/downloads/…) are rendered by the Tauri
            // app today; in the CEF rebuild they will be served from resources.
            // For this increment, open them in a tab if a handler exists.
            tracing::info!("[chrome] internal page requested: {}", page);
            match active {
                Some(id) => tabs::navigate(id, "about:blank"),
                None => {
                    tabs::create_tab("about:blank");
                }
            }
        }
        Err(e) => emit_guard_event("error", input, &e),
    }
    push_state();
}

fn active_frame(id: u64) -> Option<Frame> {
    // Look up the tab's browser main frame through the tabs registry.
    tabs::with_browser(id, |b| b.main_frame()).flatten()
}

// ---------------------------------------------------------------------------
// Chrome page loading + HTML
// ---------------------------------------------------------------------------

wrap_load_handler! {
    struct ChromeLoadHandler;

    impl LoadHandler {
        fn on_load_end(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, _status: i32) {
            // Push the initial state once the toolbar has loaded.
            push_state();
        }
    }
}

/// Build the chrome BrowserView (toolbar). The caller adds it to the window.
pub fn build_chrome_view() -> Option<BrowserView> {
    let mut client = Some(ChromeClient::new());
    let url = CefString::from(chrome_html_data_url().as_str());
    let settings = BrowserSettings::default();
    let browser_view = browser_view_create(
        client.as_mut(),
        Some(&url),
        Some(&settings),
        None,
        None,
        None,
    )?;
    if let Some(browser) = browser_view.browser() {
        set_chrome_browser(browser);
    }
    tabs::register_chrome_view(browser_view.clone());
    Some(browser_view)
}

/// The minimal toolbar UI (tab strip + address bar). Self-contained; talks to
/// Rust via the `illinor-cmd://` channel and receives state via
/// `illinorRenderState` / `illinorToast`.
const CHROME_HTML: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><style>
  body{margin:0;font-family:-apple-system,system-ui,sans-serif;background:#1e1e2e;color:#eee;user-select:none;}
  #bar{display:flex;gap:8px;align-items:center;padding:10px 12px;}
  #url{flex:1;padding:8px 12px;border-radius:8px;border:1px solid #444;background:#11111b;color:#eee;font-size:14px;}
  button{padding:8px 14px;border-radius:8px;border:1px solid #444;background:#313244;color:#eee;cursor:pointer;font-size:13px;}
  button:hover{background:#45475a;}
  #tabs{display:flex;gap:4px;padding:0 12px 8px;overflow-x:auto;}
  .tab{padding:6px 12px;border-radius:8px 8px 0 0;background:#313244;font-size:12px;max-width:180px;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;cursor:pointer;}
  .tab.active{background:#585b70;}
  #toast{position:fixed;bottom:12px;left:12px;background:#f9e2af;color:#111;padding:8px 14px;border-radius:8px;font-size:13px;display:none;max-width:70%;z-index:10;}
</style></head><body>
<div id="bar">
  <input id="url" placeholder="Enter address or search…" />
  <button onclick="go()">Go</button>
  <button onclick="cmd('newtab')">+ New Tab</button>
  <button onclick="cmd('closetab')">&#10005; Close</button>
  <button onclick="cmd('back')">&#8592;</button>
  <button onclick="cmd('forward')">&#8594;</button>
  <button onclick="cmd('toggle_tor')">Tor</button>
</div>
<div id="tabs"></div>
<div id="toast"></div>
<script>
function cmd(a){ location.href = 'illinor-cmd://' + a; }
function go(){ var v=document.getElementById('url').value; if(v) location.href='illinor-cmd://navigate?url='+encodeURIComponent(v); }
document.getElementById('url').addEventListener('keydown',function(e){ if(e.key==='Enter') go(); });
window.illinorRenderState = function(state){
  var u=document.getElementById('url');
  if(document.activeElement!==u) u.value = state.activeUrl || '';
  var t=document.getElementById('tabs'); t.innerHTML='';
  (state.tabs||[]).forEach(function(tab){
    var d=document.createElement('div');
    d.className='tab'+(tab.active?' active':'');
    d.textContent=tab.title||'Tab'; d.title=tab.url||'';
    d.onclick=function(){ location.href='illinor-cmd://activate?id='+tab.id; };
    t.appendChild(d);
  });
};
window.illinorToast = function(payload){
  var el=document.getElementById('toast');
  try{ var p=JSON.parse(payload); el.textContent=(p.kind||'')+': '+(p.from||'')+(p.to?(' \u2192 '+p.to):''); }
  catch(e){ el.textContent=String(payload); }
  el.style.display='block'; clearTimeout(window.__tt);
  window.__tt=setTimeout(function(){el.style.display='none';},4000);
};
</script>
</body></html>"#;

/// Percent-encode `html` into a `data:text/html` URL (safe for all bytes).
pub fn chrome_html_data_url() -> String {
    let mut out = String::from("data:text/html;charset=utf-8,");
    for b in CHROME_HTML.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
