//! CEF application + browser creation for the Illinor engine PoC.

use cef::*;
use std::cell::RefCell;

use crate::client::PocClient;

wrap_app! {
    pub struct PocApp;

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(PocBrowserProcessHandler::new())
        }
    }
}

wrap_browser_process_handler! {
    struct PocBrowserProcessHandler;

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            let command_line = command_line_get_global().expect("failed to get command line");

            // `--url=` overrides the default page (also used by the EME probe).
            let url = CefString::from(&command_line.switch_value(Some(&CefString::from("url"))))
                .to_string();
            let url = if url.is_empty() {
                crate::default_url()
            } else {
                url.as_str()
            };
            let url = CefString::from(url);

            let mut client = Some(PocClient::boot());
            let settings = BrowserSettings::default();

            #[cfg(target_os = "macos")]
            {
                // Views-based window (the supported windowed mode on macOS).
                let mut delegate = PocBrowserViewDelegate::new(RuntimeStyle::DEFAULT);
                let browser_view = browser_view_create(
                    client.as_mut(),
                    Some(&url),
                    Some(&settings),
                    None,
                    None,
                    Some(&mut delegate),
                );

                let mut delegate = PocWindowDelegate::new(RefCell::new(browser_view));
                window_create_top_level(Some(&mut delegate));
            }

            #[cfg(not(target_os = "macos"))]
            {
                // Native top-level window on Windows/Linux.
                let window_info = WindowInfo {
                    bounds: Rect {
                        x: 0,
                        y: 0,
                        width: 1280,
                        height: 800,
                    },
                    ..Default::default()
                };
                browser_host_create_browser(
                    Some(&window_info),
                    client.as_mut(),
                    Some(&url),
                    Some(&settings),
                    None,
                    None,
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// macOS windowing (Views framework)
// ---------------------------------------------------------------------------

#[cfg(target_os = "macos")]
wrap_window_delegate! {
    struct PocWindowDelegate {
        browser_view: RefCell<Option<BrowserView>>,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size {
                width: 1280,
                height: 800,
            }
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        fn on_window_created(&self, window: Option<&mut Window>) {
            let browser_view = self.browser_view.borrow();
            let (Some(window), Some(browser_view)) = (window, browser_view.as_ref()) else {
                return;
            };
            let mut view = View::from(browser_view);
            window.add_child_view(Some(&mut view));
            window.show();
        }

        fn on_window_destroyed(&self, _window: Option<&mut Window>) {
            let mut browser_view = self.browser_view.borrow_mut();
            *browser_view = None;
        }

        fn can_close(&self, _window: Option<&mut Window>) -> i32 {
            let browser_view = self.browser_view.borrow();
            let Some(browser_view) = browser_view.as_ref() else {
                return 1;
            };
            if let Some(browser) = browser_view.browser() {
                let browser_host = browser.host().expect("BrowserHost is None");
                browser_host.try_close_browser()
            } else {
                1
            }
        }
    }
}

#[cfg(target_os = "macos")]
wrap_browser_view_delegate! {
    struct PocBrowserViewDelegate {
        runtime_style: RuntimeStyle,
    }

    impl ViewDelegate {}

    impl BrowserViewDelegate {
        fn browser_runtime_style(&self) -> RuntimeStyle {
            self.runtime_style
        }

        fn on_popup_browser_view_created(
            &self,
            _browser_view: Option<&mut BrowserView>,
            popup_browser_view: Option<&mut BrowserView>,
            _is_devtools: i32,
        ) -> i32 {
            // Popups get their own top-level window (e.g. DevTools, picture-in-picture).
            let mut window_delegate = PocWindowDelegate::new(RefCell::new(popup_browser_view.cloned()));
            window_create_top_level(Some(&mut window_delegate));
            1
        }
    }
}
