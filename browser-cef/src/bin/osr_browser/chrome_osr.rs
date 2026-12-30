//! Illinor OSR chrome UI: the toolbar is itself an off-screen (OSR) browser,
//! composited into the top strip of the window (Stage 2).
//!
//! Communication:
//!  - **chrome → Rust:** the toolbar navigates to `illinor-cmd://<action>?...`,
//!    which `ChromeOsrRequestHandler::on_before_browse` intercepts and cancels.
//!  - **Rust → chrome:** `push_state()` / `toast()` run JS in the toolbar page
//!    via `execute_java_script`.
//!
//! All CEF callbacks run on the main thread (the winit loop pumps CEF there),
//! so thread-local state is sufficient — no locks needed.

use cef::*;
use std::cell::RefCell;

thread_local! {
    /// The chrome (toolbar) browser, for pushing state updates into it.
    pub static CHROME_BROWSER: RefCell<Option<Browser>> = const { RefCell::new(None) };
}

pub fn set_chrome_browser(browser: Browser) {
    CHROME_BROWSER.with(|c| *c.borrow_mut() = Some(browser));
}

pub fn clear_chrome_browser() {
    CHROME_BROWSER.with(|c| c.borrow_mut().take());
}

pub fn chrome_browser() -> Option<Browser> {
    CHROME_BROWSER.with(|c| c.borrow().clone())
}

/// Show a transient message (toast) in the toolbar.
pub fn toast(kind: &str, from: &str, to: &str) {
    eprintln!("[illinor-chrome] toast {kind}: {from} → {to}");
    let payload = format!(
        r#"{{"kind":{},"from":{},"to":{}}}"#,
        js_string(kind),
        js_string(from),
        js_string(to)
    );
    push_js(&format!("window.illinorToast && illinorToast({})", payload));
}

/// Run a JS snippet in the toolbar page (best-effort; no-op before it loads).
pub fn push_js(script: &str) {
    let maybe_frame = CHROME_BROWSER.with(|c| c.borrow().as_ref().and_then(|b| b.main_frame()));
    if let Some(frame) = maybe_frame {
        let code = CefString::from(script);
        let url = CefString::from("illinor://chrome");
        frame.execute_java_script(Some(&code), Some(&url), 0);
    }
}

pub fn js_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ---------------------------------------------------------------------------
// Chrome browser client: render (OSR) + command interception + load hook
// ---------------------------------------------------------------------------

wrap_client! {
    pub struct ChromeOsrClient {
        render_handler: RenderHandler,
    }

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(self.render_handler.clone())
        }
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(ChromeOsrRequestHandler::new())
        }
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(ChromeOsrLoadHandler::new())
        }
        fn context_menu_handler(&self) -> Option<ContextMenuHandler> {
            Some(ChromeOsrContextMenuHandler::new())
        }
        fn display_handler(&self) -> Option<DisplayHandler> {
            Some(ChromeOsrDisplayHandler::new())
        }
    }
}

wrap_display_handler! {
    struct ChromeOsrDisplayHandler;

    impl DisplayHandler {
        fn on_cursor_change(
            &self,
            _browser: Option<&mut Browser>,
            _cursor: *mut u8,
            type_: CursorType,
            _custom_cursor_info: Option<&CursorInfo>,
        ) -> ::std::os::raw::c_int {
            crate::ui::set_cursor(type_);
            1
        }
    }
}

wrap_context_menu_handler! {
    struct ChromeOsrContextMenuHandler;

    impl ContextMenuHandler {
        /// The toolbar is UI, not a web page: no Back / Reload / View Source
        /// menu on right-click. An empty model suppresses the menu.
        fn on_before_context_menu(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _params: Option<&mut ContextMenuParams>,
            model: Option<&mut MenuModel>,
        ) {
            if let Some(model) = model {
                model.clear();
            }
        }
    }
}

wrap_request_handler! {
    struct ChromeOsrRequestHandler;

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
            if !url_str.starts_with("illinor-cmd://") {
                // The toolbar may only ever show its own page. Anything else
                // (a dropped link, a stray script navigation) is refused so
                // web content can never load inside the browser's own UI.
                return (url_str != toolbar_url()) as i32;
            }
            // Run the command from the main loop, not from inside this
            // navigation callback: commands create and destroy browsers.
            crate::tabs_osr::defer(move || handle_command(&url_str));
            1 // cancel the navigation; the toolbar stays put
        }
    }
}

wrap_load_handler! {
    struct ChromeOsrLoadHandler;

    impl LoadHandler {
        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _status: i32,
        ) {
            // Push initial state once the toolbar has loaded.
            crate::tabs_osr::push_state();
        }
    }
}

// ---------------------------------------------------------------------------
// Command channel: illinor-cmd://<action>?url=...
// ---------------------------------------------------------------------------

fn handle_command(cmd: &str) {
    let rest = &cmd["illinor-cmd://".len()..];
    let (action, query) = match rest.split_once('?') {
        Some((a, q)) => (a, q),
        None => (rest, ""),
    };
    let mut arg_url: Option<String> = None;
    let mut arg_id: Option<u64> = None;
    let mut arg_fwd = true;
    let mut arg_next = false;
    for pair in query.split('&').filter(|s| !s.is_empty()) {
        if let Some((k, v)) = pair.split_once('=') {
            match k {
                "url" => arg_url = Some(percent_decode(v)),
                "id" => arg_id = v.parse().ok(),
                "fwd" => arg_fwd = v != "0",
                "next" => arg_next = v == "1",
                _ => {}
            }
        }
    }

    eprintln!("[illinor-chrome] command: {action} {:?} {:?}", arg_url, arg_id);

    match action {
        "navigate" => {
            if let Some(input) = arg_url {
                crate::tabs_osr::navigate_active(&input);
            }
        }
        "reload" => crate::tabs_osr::reload_active(),
        "back" => crate::tabs_osr::go_back_active(),
        "forward" => crate::tabs_osr::go_forward_active(),
        "newtab" => {
            crate::tabs_osr::create_home_tab();
            crate::input::focus_address_bar();
        }
        "closetab" => match arg_id {
            Some(id) => crate::tabs_osr::close_tab(id),
            None => crate::tabs_osr::close_active(),
        },
        "activate" => {
            if let Some(id) = arg_id {
                crate::tabs_osr::activate(id);
            }
        }
        "find" => crate::tabs_osr::find_active(
            arg_url.as_deref().unwrap_or(""),
            arg_fwd,
            arg_next,
        ),
        "zoomin" => crate::tabs_osr::zoom_active(Some(1.0)),
        "zoomout" => crate::tabs_osr::zoom_active(Some(-1.0)),
        "zoomreset" => crate::tabs_osr::zoom_active(None),
        "findstop" => crate::tabs_osr::stop_find_active(),
        "focuscontent" => crate::input::focus_slot(crate::input::SLOT_CONTENT),
        "clearcookies" => crate::tabs_osr::clear_cookies_active(),
        "toggle_tor" => toast("info", "tor", "wired in the Tor increment"),
        other => eprintln!("[illinor-chrome] unknown command: {other}"),
    }
}

fn percent_decode(s: &str) -> String {
    fn hex(b: u8) -> Option<u8> {
        (b as char).to_digit(16).map(|d| d as u8)
    }
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(hi), Some(lo)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ---------------------------------------------------------------------------
// The toolbar page (ported from the windowed chrome UI)
// ---------------------------------------------------------------------------

pub const CHROME_HTML: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>Illinor toolbar</title><style>
  html,body{overflow:hidden;}
  body{margin:0;font-family:-apple-system,system-ui,sans-serif;background:#1e1e2e;color:#eee;user-select:none;cursor:default;}
  #bar{display:flex;gap:8px;align-items:center;padding:10px 12px;}
  #url{flex:1;min-width:0;padding:8px 12px;border-radius:8px;border:1px solid #444;background:#11111b;color:#eee;font-size:14px;outline:none;user-select:text;}
  #url:focus{border-color:#89b4fa;}
  button{padding:8px 14px;border-radius:8px;border:1px solid #444;background:#313244;color:#eee;cursor:pointer;font-size:13px;white-space:nowrap;}
  button:hover{background:#45475a;}
  button:active{background:#585b70;}
  #tabs{display:flex;gap:4px;padding:0 12px 8px;overflow:hidden;}
  .tab{display:flex;align-items:center;gap:8px;padding:6px 12px;border-radius:8px 8px 0 0;background:#313244;font-size:12px;min-width:60px;max-width:200px;flex:0 1 200px;cursor:pointer;}
  .tab .t{flex:1;overflow:hidden;text-overflow:ellipsis;white-space:nowrap;}
  .tab.loading .t{font-style:italic;opacity:.8;}
  .tab .x{opacity:.55;font-weight:bold;padding:0 4px;border-radius:4px;cursor:pointer;}
  .tab .x:hover{opacity:1;color:#f38ba8;background:#1e1e2e;}
  .tab.active{background:#585b70;}
  #find{position:fixed;right:12px;bottom:5px;display:none;align-items:center;gap:6px;background:#11111b;border:1px solid #89b4fa;border-radius:8px;padding:3px 6px;z-index:5;}
  #find.on{display:flex;}
  #q{width:200px;border:0;outline:0;background:transparent;color:#eee;font-size:13px;user-select:text;}
  #fc{font-size:12px;color:#a6adc8;min-width:44px;text-align:right;}
  #find button{padding:2px 8px;font-size:13px;}
  #toast{position:fixed;top:8px;right:12px;pointer-events:none;background:#f9e2af;color:#111;padding:8px 14px;border-radius:8px;font-size:13px;display:none;max-width:70%;z-index:10;}
</style></head><body>
<div id="bar">
  <button onclick="cmd('back')" title="Back">&#8592;</button>
  <button onclick="cmd('forward')" title="Forward">&#8594;</button>
  <button onclick="cmd('reload')" title="Reload">&#8635;</button>
  <input id="url" placeholder="Enter address or search…" spellcheck="false" autocomplete="off" />
  <button onclick="go()">Go</button>
  <button onclick="cmd('newtab')">+ New Tab</button>
  <button onclick="cmd('closetab')">&#10005; Close</button>
  <button onclick="cmd('clearcookies')" title="Delete this site's cookies and reload">Clear Cookies</button>
  <button onclick="cmd('toggle_tor')">Tor</button>
</div>
<div id="tabs"></div>
<div id="find"><input id="q" placeholder="Find in page" spellcheck="false" autocomplete="off" /><span id="fc"></span><button id="fp" title="Previous">&#8249;</button><button id="fn" title="Next">&#8250;</button><button id="fx" title="Close">&#215;</button></div>
<div id="toast"></div>
<script>
var S={tabs:[],activeId:0,activeUrl:''};
var editing=false;            // the user has typed something not yet submitted
var els={};                   // tab id -> element (kept across updates)
var u=document.getElementById('url');
var strip=document.getElementById('tabs');

function cmd(a){ location.href='illinor-cmd://'+a; }
function go(){
  var v=u.value.trim(); if(!v) return;
  editing=false; u.blur();
  cmd('navigate?url='+encodeURIComponent(v));
}

u.addEventListener('input',function(){ editing=true; });
u.addEventListener('keydown',function(e){
  if(e.key==='Enter'){ e.preventDefault(); go(); }
  else if(e.key==='Escape'){ editing=false; u.value=S.activeUrl||''; u.blur(); cmd('focuscontent'); }
});
// First click selects the whole address, like every browser.
u.addEventListener('mousedown',function(e){
  if(document.activeElement!==u){ e.preventDefault(); u.focus(); u.select(); }
});
u.addEventListener('blur',function(){ if(!editing) u.value=S.activeUrl||''; });
window.illinorFocusUrl=function(){ u.focus(); u.select(); };

// Tab strip: one delegated listener, elements reused across updates, so a
// state push arriving between mouse-down and mouse-up never eats the click.
function tabOf(n){ while(n&&n!==strip){ if(n.classList&&n.classList.contains('tab')) return n; n=n.parentNode; } return null; }
strip.addEventListener('mousedown',function(e){
  var d=tabOf(e.target); if(!d) return;
  if(e.button===1){ e.preventDefault(); cmd('closetab?id='+d.dataset.id); return; }
  if(e.button!==0||e.target.classList.contains('x')) return;
  if(+d.dataset.id!==S.activeId) cmd('activate?id='+d.dataset.id);
});
strip.addEventListener('click',function(e){
  var d=tabOf(e.target);
  if(d&&e.target.classList.contains('x')) cmd('closetab?id='+d.dataset.id);
});

function renderTabs(tabs){
  var seen={};
  tabs.forEach(function(tab,i){
    var d=els[tab.id];
    if(!d){
      d=document.createElement('div'); d.dataset.id=tab.id;
      var label=document.createElement('span'); label.className='t';
      var x=document.createElement('span'); x.className='x'; x.textContent='\u00d7'; x.title='Close tab';
      d.appendChild(label); d.appendChild(x); els[tab.id]=d;
    }
    var cls='tab'+(tab.active?' active':'')+(tab.loading?' loading':'');
    if(d.className!==cls) d.className=cls;
    var title=tab.title||'Tab';
    if(d.firstChild.textContent!==title) d.firstChild.textContent=title;
    if(d.title!==(tab.url||title)) d.title=tab.url||title;
    if(strip.children[i]!==d) strip.insertBefore(d,strip.children[i]||null);
    seen[tab.id]=true;
  });
  Object.keys(els).forEach(function(id){ if(!seen[id]){ els[id].remove(); delete els[id]; } });
}

window.illinorRenderState=function(state){
  var tabChanged=state.activeId!==S.activeId;
  S=state;
  if(tabChanged) editing=false;
  // Never overwrite what the user is in the middle of typing.
  if(!(editing&&document.activeElement===u)){
    var v=state.activeUrl||'';
    if(u.value!==v){ u.value=v; if(document.activeElement===u) u.select(); }
  }
  renderTabs(state.tabs||[]);
};
// Find in page.
var findBox=document.getElementById('find'), q=document.getElementById('q'), fc=document.getElementById('fc');
function findCmd(fwd,next){ cmd('find?url='+encodeURIComponent(q.value)+'&fwd='+(fwd?1:0)+'&next='+(next?1:0)); }
function findClose(){ findBox.className=''; fc.textContent=''; cmd('findstop'); }
window.illinorShowFind=function(){ findBox.className='on'; q.focus(); q.select(); if(q.value) findCmd(true,false); };
window.illinorFindResult=function(n,total){ fc.textContent=q.value?(total?(n?(n+' / '+total):(total+' found')):'0 / 0'):''; };
q.addEventListener('input',function(){ findCmd(true,false); });
q.addEventListener('keydown',function(e){
  if(e.key==='Enter'){ e.preventDefault(); findCmd(!e.shiftKey,true); }
  else if(e.key==='Escape'){ e.preventDefault(); findClose(); }
});
document.getElementById('fp').onclick=function(){ findCmd(false,true); };
document.getElementById('fn').onclick=function(){ findCmd(true,true); };
document.getElementById('fx').onclick=findClose;

window.illinorToast=function(p){
  var el=document.getElementById('toast');
  if(typeof p==='string'){ try{ p=JSON.parse(p); }catch(e){ p={from:p}; } }
  p=p||{};
  el.textContent=(p.from||'')+(p.to?(' \u2192 '+p.to):'');
  el.style.display='block'; clearTimeout(window.__tt);
  window.__tt=setTimeout(function(){el.style.display='none';},4000);
};
</script>
</body></html>"#;

/// The toolbar page's URL (computed once).
fn toolbar_url() -> &'static str {
    static URL: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    URL.get_or_init(|| html_data_url(CHROME_HTML))
}

pub fn chrome_html_data_url() -> String {
    toolbar_url().to_string()
}

/// Escape text for inclusion in HTML.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c => out.push(c),
        }
    }
    out
}

/// Percent-encode `html` into a `data:text/html` URL (safe for all bytes).
pub fn html_data_url(html: &str) -> String {
    let mut out = String::from("data:text/html;charset=utf-8,");
    for b in html.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}
