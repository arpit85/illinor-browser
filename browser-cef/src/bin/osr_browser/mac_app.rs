//! macOS application object for the OSR browser.
//!
//! Chromium requires the shared `NSApplication` to implement the
//! `CefAppProtocol` family (`isHandlingSendEvent` / `setHandlingSendEvent:`).
//! With a plain `NSApplication` (what winit creates by default) Chromium
//! eventually sends one of those selectors — context menus, popups, nested
//! run loops — and the process dies with `doesNotRecognizeSelector:`.
//!
//! winit 0.30 no longer needs its own `NSApplication` subclass (it swizzles
//! `sendEvent:` on whatever class the shared app has), so we install ours
//! first, before both CEF and winit touch `NSApp`.

use cef::application_mac::{CefAppProtocol, CrAppControlProtocol, CrAppProtocol};
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObjectProtocol},
};
use objc2_app_kit::{NSApp, NSApplication, NSEvent};
use std::cell::Cell;
use std::sync::atomic::{AtomicBool, Ordering};

/// Set by `-terminate:` (Cmd+Q, Dock → Quit); the main loop polls it so CEF
/// can shut down cleanly instead of the process calling `exit()` under it.
static QUIT_REQUESTED: AtomicBool = AtomicBool::new(false);

pub fn quit_requested() -> bool {
    QUIT_REQUESTED.load(Ordering::SeqCst)
}

#[derive(Default)]
pub struct IllinorApplicationIvars {
    handling_send_event: Cell<Bool>,
}

define_class!(
    #[unsafe(super(NSApplication))]
    #[ivars = IllinorApplicationIvars]
    pub struct IllinorApplication;

    impl IllinorApplication {
        #[unsafe(method(sendEvent:))]
        unsafe fn send_event(&self, event: &NSEvent) {
            let was_sending_event = self.is_handling_send_event();
            if !was_sending_event {
                self.set_handling_send_event(true);
            }

            let _: () = msg_send![super(self), sendEvent: event];

            if !was_sending_event {
                self.set_handling_send_event(false);
            }
        }

        #[unsafe(method(terminate:))]
        unsafe fn terminate(&self, _sender: Option<&AnyObject>) {
            QUIT_REQUESTED.store(true, Ordering::SeqCst);
        }
    }

    unsafe impl NSObjectProtocol for IllinorApplication {}

    unsafe impl CrAppControlProtocol for IllinorApplication {
        #[unsafe(method(setHandlingSendEvent:))]
        unsafe fn _set_handling_send_event(&self, handling_send_event: Bool) {
            self.ivars().handling_send_event.set(handling_send_event);
        }
    }

    unsafe impl CrAppProtocol for IllinorApplication {
        #[unsafe(method(isHandlingSendEvent))]
        unsafe fn _is_handling_send_event(&self) -> Bool {
            self.ivars().handling_send_event.get()
        }
    }

    unsafe impl CefAppProtocol for IllinorApplication {}
);

impl IllinorApplication {
    objc2::extern_methods! {
        #[unsafe(method(sharedApplication))]
        fn shared_application() -> Retained<Self>;

        #[unsafe(method(setHandlingSendEvent:))]
        fn set_handling_send_event(&self, handling_send_event: bool);

        #[unsafe(method(isHandlingSendEvent))]
        fn is_handling_send_event(&self) -> bool;
    }
}

/// Create the shared application as an `IllinorApplication`. Must run before
/// anything else touches `NSApp` (CEF initialize, winit `EventLoop::new`).
pub fn setup_application() {
    let _ = IllinorApplication::shared_application();
    let mtm = MainThreadMarker::new().expect("not on the main thread");
    assert!(
        NSApp(mtm).isKindOfClass(IllinorApplication::class()),
        "NSApp was created before IllinorApplication could be installed"
    );
}
