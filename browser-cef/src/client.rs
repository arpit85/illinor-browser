//! Per-tab CEF client: the home of the three security ports.
//!
//!  - **HTTPS-only guard** → `RequestHandler::on_before_browse` (main-frame
//!    navigations), ported from `guard.rs`.
//!  - **Phishing/malware blocklist** → also in `on_before_browse`.
//!  - **Tracker blocking** → `ResourceRequestHandler::on_before_resource_load`
//!    (every subresource), replacing the three platform-specific webview
//!    implementations from the Tauri app with one cross-platform check.

use cef::*;

use crate::{engine, guard, tabs, tracker};

wrap_client! {
    pub struct TabClient {
        tab_id: u64,
    }

    impl Client {
        fn request_handler(&self) -> Option<RequestHandler> {
            Some(TabRequestHandler::new(self.tab_id))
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
    }
}

// ---------------------------------------------------------------------------
// Guard + blocklist (main-frame navigations)
// ---------------------------------------------------------------------------

wrap_request_handler! {
    struct TabRequestHandler {
        tab_id: u64,
    }

    impl RequestHandler {
        fn on_before_browse(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            request: Option<&mut Request>,
            _user_gesture: i32,
            _is_redirect: i32,
        ) -> i32 {
            // Only enforce on main-frame (top-level) navigations, matching the
            // Tauri app's behavior; subresource mixed-content is handled by
            // Chromium's built-in mixed-content blocking.
            let is_main = frame.as_ref().map(|f| f.is_main() != 0).unwrap_or(false);
            if !is_main {
                return 0;
            }

            let Some(request) = request else {
                return 0;
            };
            let url_str: String = CefString::from(&request.url()).to_string();
            let Ok(url) = url::Url::parse(&url_str) else {
                return 0;
            };

            // Internal/app pages are trusted.
            if guard::is_app_url(&url) {
                return 0;
            }

            let eng = engine::get();

            // ---- Phishing/malware blocklist ----
            if let Some(host) = url.host_str() {
                if eng.is_blocklisted(host) {
                    tracing::warn!("[guard] blocked blocklisted host: {host} ({url_str})");
                    crate::chrome::emit_guard_event("phish", &url_str, &format!("{host} appears on the phishing/malware blocklist"));
                    // Cancel; a dedicated block page is shown in a later increment.
                    return 1;
                }
            }

            // ---- HTTPS-only guard ----
            let tor_active = eng.tor_active.load(std::sync::atomic::Ordering::SeqCst);
            match guard::evaluate(&url, tor_active) {
                guard::GuardAction::Allow => 0,
                guard::GuardAction::Upgrade(target) => {
                    tracing::info!("[guard] upgrading http→https: {url_str} -> {target}");
                    crate::chrome::emit_guard_event("upgraded", &url_str, &target);
                    // Cancel the insecure navigation and re-navigate to HTTPS.
                    if let Some(frame) = frame {
                        let cef_target = CefString::from(target.as_str());
                        frame.load_url(Some(&cef_target));
                    }
                    1
                }
                guard::GuardAction::Block(scheme) => {
                    tracing::warn!("[guard] blocked scheme: {scheme} ({url_str})");
                    crate::chrome::emit_guard_event("blocked", &url_str, &scheme);
                    1
                }
            }
        }

        fn resource_request_handler(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _request: Option<&mut Request>,
            _is_navigation: i32,
            _is_download: i32,
            _request_initiator: Option<&CefString>,
            _disable_default_handling: Option<&mut i32>,
        ) -> Option<ResourceRequestHandler> {
            Some(TabResourceRequestHandler::new(self.tab_id))
        }
    }
}

// ---------------------------------------------------------------------------
// Tracker blocking (every subresource)
// ---------------------------------------------------------------------------

wrap_resource_request_handler! {
    struct TabResourceRequestHandler {
        _tab_id: u64,
    }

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
            let url_str: String = CefString::from(&request.url()).to_string();
            if let Some(host) = tracker::host_of(&url_str) {
                if engine::get().is_tracker(&host) {
                    tracing::debug!("[tracker] blocked: {host}");
                    return ReturnValue::CANCEL;
                }
            }
            ReturnValue::CONTINUE
        }
    }
}

// ---------------------------------------------------------------------------
// Tab metadata (title / address / loading state)
// ---------------------------------------------------------------------------

wrap_display_handler! {
    struct TabDisplayHandler {
        tab_id: u64,
    }

    impl DisplayHandler {
        fn on_title_change(&self, _browser: Option<&mut Browser>, title: Option<&CefString>) {
            let title = title.map(CefString::to_string).unwrap_or_default();
            if title.is_empty() {
                return;
            }
            tabs::update_state(self.tab_id, Some(title.clone()), None, None);
            tracing::debug!("[tab {}] title: {title}", self.tab_id);
        }

        fn on_address_change(&self, _browser: Option<&mut Browser>, _frame: Option<&mut Frame>, url: Option<&CefString>) {
            let url = url.map(CefString::to_string).unwrap_or_default();
            if url.is_empty() {
                return;
            }
            tabs::update_state(self.tab_id, None, Some(url.clone()), None);
        }
    }
}

wrap_load_handler! {
    struct TabLoadHandler {
        tab_id: u64,
    }

    impl LoadHandler {
        fn on_loading_state_change(
            &self,
            _browser: Option<&mut Browser>,
            is_loading: i32,
            _can_go_back: i32,
            _can_go_forward: i32,
        ) {
            tabs::update_state(self.tab_id, None, None, Some(is_loading != 0));
        }
    }
}

wrap_life_span_handler! {
    struct TabLifeSpanHandler {
        tab_id: u64,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            // CEF creates the Browser asynchronously; capture it here so the
            // tab registry can drive navigation later.
            if let Some(browser) = browser.cloned() {
                tabs::set_browser(self.tab_id, browser);
                tracing::debug!("[tab {}] browser created", self.tab_id);
            }
        }

        fn on_before_close(&self, _browser: Option<&mut Browser>) {
            // Tab teardown is driven by tabs::close_tab; nothing extra needed
            // for this increment.
        }
    }
}
