//! The main top-level window: hosts the chrome toolbar view (top) and the
//! content tab views (below), and keeps their bounds in sync on resize.

use cef::*;

use crate::{chrome, tabs};

/// First tab's starting page. `http://` on purpose: it demonstrates the
/// HTTPS-only guard upgrading the navigation on startup.
const INITIAL_URL: &str = "http://example.com/";

wrap_window_delegate! {
    struct MainWindowDelegate {
        runtime_style: RuntimeStyle,
    }

    impl ViewDelegate {
        fn preferred_size(&self, _view: Option<&mut View>) -> Size {
            Size { width: 1280, height: 840 }
        }
    }

    impl PanelDelegate {}

    impl WindowDelegate {
        fn initial_bounds(&self, _window: Option<&mut Window>) -> Rect {
            Rect { x: 0, y: 0, width: 1280, height: 840 }
        }

        fn initial_show_state(&self, _window: Option<&mut Window>) -> ShowState {
            ShowState::NORMAL
        }

        fn on_window_created(&self, window: Option<&mut Window>) {
            let Some(window) = window else { return };
            // Make the window available to the tab layer before creating views.
            tabs::register_window(window.clone());

            // Chrome toolbar (top).
            if let Some(chrome_view) = chrome::build_chrome_view() {
                let mut view = View::from(&chrome_view);
                window.add_child_view(Some(&mut view));
            }

            // Show the window first.
            tabs::relayout();
            window.show();

            // Create the initial content tab via a deferred UI-thread task.
            // CEF only realizes a BrowserView's Browser once the view is
            // attached to a fully-up window; the first view added here already
            // works, but a second view added in the same callback does not get
            // its browser created. Deferring fixes the initial tab (and mirrors
            // how user-opened tabs are created on command later).
            let mut task = CreateInitialTab::new();
            post_delayed_task(ThreadId::UI, Some(&mut task), 250);
        }

        fn on_window_destroyed(&self, _window: Option<&mut Window>) {}

        fn can_close(&self, _window: Option<&mut Window>) -> i32 {
            1
        }

        fn on_window_bounds_changed(
            &self,
            _window: Option<&mut Window>,
            _new_bounds: Option<&Rect>,
        ) {
            tabs::relayout();
        }
    }
}

/// Create the main window. Returns `None` if window creation failed.
pub fn create() -> Option<Window> {
    let mut delegate = MainWindowDelegate::new(RuntimeStyle::DEFAULT);
    window_create_top_level(Some(&mut delegate))
}

/// Deferred task: creates the first content tab once the window is up.
wrap_task! {
    struct CreateInitialTab;

    impl Task {
        fn execute(&self) {
            let r = tabs::create_tab(INITIAL_URL);
            tabs::relayout();
            chrome::push_state();
        }
    }
}
