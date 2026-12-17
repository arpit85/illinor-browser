//! CEF application + browser-process handler. Creates the main window once
//! CEF has initialized its context.

use cef::*;

use crate::window;

wrap_app! {
    pub struct IllinorApp;

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(IllinorBrowserProcessHandler::new())
        }
    }
}

wrap_browser_process_handler! {
    struct IllinorBrowserProcessHandler;

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            // Build the main window; its delegate creates the chrome toolbar
            // and the first content tab.
            if window::create().is_none() {
                tracing::error!("failed to create the main window");
            }
        }
    }
}
