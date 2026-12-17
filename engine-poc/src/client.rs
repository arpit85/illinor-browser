//! Browser client: tracks open browsers, triggers the EME/DRM probe once the
//! page has loaded, and captures the probe result via a suppressed alert().

use cef::*;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use crate::probe;

/// Shared state between the client handlers.
#[derive(Clone, Default)]
struct PocState {
    browsers: Arc<Mutex<Vec<Browser>>>,
    probe_ran: Arc<AtomicBool>,
}

impl PocClient {
    /// Convenience constructor with default state.
    pub fn boot() -> Client {
        PocClient::new(PocState::default())
    }
}

wrap_client! {
    pub struct PocClient {
        state: PocState,
    }

    impl Client {
        fn load_handler(&self) -> Option<LoadHandler> {
            Some(PocLoadHandler::new(self.state.clone()))
        }

        fn life_span_handler(&self) -> Option<LifeSpanHandler> {
            Some(PocLifeSpanHandler::new(self.state.clone()))
        }

        fn jsdialog_handler(&self) -> Option<JsdialogHandler> {
            Some(PocJsdialogHandler::new())
        }
    }
}

wrap_load_handler! {
    struct PocLoadHandler {
        state: PocState,
    }

    impl LoadHandler {
        fn on_load_end(
            &self,
            _browser: Option<&mut Browser>,
            frame: Option<&mut Frame>,
            _http_status_code: i32,
        ) {
            // Only probe on the main frame, and only once per run.
            let Some(frame) = frame else { return };
            if frame.is_main() == 0 {
                return;
            }
            if self.state.probe_ran.swap(true, Ordering::SeqCst) {
                return;
            }

            println!("[illinor-engine-poc] page loaded — running EME/DRM probe");
            let code = CefString::from(probe::PROBE_JS);
            let script_url = CefString::from("illinor://drm-probe");
            frame.execute_java_script(Some(&code), Some(&script_url), 0);
        }

        fn on_load_error(
            &self,
            _browser: Option<&mut Browser>,
            _frame: Option<&mut Frame>,
            _error_code: Errorcode,
            error_text: Option<&CefString>,
            failed_url: Option<&CefString>,
        ) {
            let text = error_text.map(CefString::to_string).unwrap_or_default();
            let url = failed_url.map(CefString::to_string).unwrap_or_default();
            eprintln!("[illinor-engine-poc] load error for {url}: {text}");
        }
    }
}

wrap_life_span_handler! {
    struct PocLifeSpanHandler {
        state: PocState,
    }

    impl LifeSpanHandler {
        fn on_after_created(&self, browser: Option<&mut Browser>) {
            if let Some(browser) = browser.cloned() {
                self.state.browsers.lock().unwrap().push(browser);
            }
        }

        fn on_before_close(&self, browser: Option<&mut Browser>) {
            let Some(browser) = browser.cloned() else { return };
            {
                let mut list = self.state.browsers.lock().unwrap();
                if let Some(pos) = list
                    .iter()
                    .position(|b| b.is_same(Some(&mut browser.clone())) != 0)
                {
                    list.remove(pos);
                }
            }
            if self.state.browsers.lock().unwrap().is_empty() {
                // Last window closed — exit the message loop.
                quit_message_loop();
            }
        }
    }
}

// Captures the probe result. The probe JS reports via `alert()`; we print it
// and suppress the visible dialog.
wrap_jsdialog_handler! {
    struct PocJsdialogHandler;

    impl JsdialogHandler {
        #[allow(clippy::too_many_arguments)]
        fn on_jsdialog(
            &self,
            _browser: Option<&mut Browser>,
            _origin_url: Option<&CefString>,
            _dialog_type: JsdialogType,
            message_text: Option<&CefString>,
            _default_prompt_text: Option<&CefString>,
            callback: Option<&mut JsdialogCallback>,
            suppress_message: Option<&mut i32>,
        ) -> i32 {
            let message = message_text.map(CefString::to_string).unwrap_or_default();
            if let Some(result) = message.strip_prefix(probe::PROBE_PREFIX) {
                println!("[illinor-engine-poc] DRM probe result:");
                for line in crate::probe::format_result(result) {
                    println!("  {line}");
                }
            } else if !message.is_empty() {
                println!("[illinor-engine-poc] page dialog: {message}");
            }

            // Per CEF docs: suppress the message and return false. Returning
            // true while also executing the callback double-handles the dialog
            // and crashes V8.
            if let Some(suppress) = suppress_message {
                *suppress = 1;
            }
            0
        }
    }
}
