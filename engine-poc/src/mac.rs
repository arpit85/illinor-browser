//! macOS application scaffolding required by CEF.
//!
//! Chromium's framework needs an `NSApplication` subclass that implements the
//! `CefAppProtocol` family so it can participate correctly in the Cocoa event
//! loop. This is a simplified port of the cef-rs `cefsimple` example.

use cef::application_mac::{CefAppProtocol, CrAppControlProtocol, CrAppProtocol};
use cef::quit_message_loop;
use objc2::{
    ClassType, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send,
    rc::Retained,
    runtime::{AnyObject, Bool, NSObject, NSObjectProtocol, ProtocolObject},
};
use objc2_app_kit::{
    NSApp, NSApplication, NSApplicationDelegate, NSApplicationTerminateReply, NSEvent,
};
use std::cell::Cell;

/// Instance variables of `PocApplication`.
#[derive(Default)]
pub struct PocApplicationIvars {
    handling_send_event: Cell<Bool>,
}

define_class!(
    /// An `NSApplication` subclass implementing the CEF app protocols.
    #[unsafe(super(NSApplication))]
    #[ivars = PocApplicationIvars]
    pub struct PocApplication;

    impl PocApplication {
        #[unsafe(method(sendEvent:))]
        unsafe fn send_event(&self, event: &NSEvent) {
            let was_sending_event = self.is_handling_send_event();
            if !was_sending_event {
                self.set_handling_send_event(true);
            }

            let _: () = msg_send![super(self), sendEvent:event];

            if !was_sending_event {
                self.set_handling_send_event(false);
            }
        }

        /// |-terminate:| must not call exit() directly — Chromium needs to
        /// leave the main run loop to shut down cleanly.
        #[unsafe(method(terminate:))]
        unsafe fn terminate(&self, _sender: &AnyObject) {
            quit_message_loop();
        }
    }

    unsafe impl NSObjectProtocol for PocApplication {}

    unsafe impl CrAppControlProtocol for PocApplication {
        #[unsafe(method(setHandlingSendEvent:))]
        unsafe fn _set_handling_send_event(&self, handling_send_event: Bool) {
            self.ivars().handling_send_event.set(handling_send_event);
        }
    }

    unsafe impl CrAppProtocol for PocApplication {
        #[unsafe(method(isHandlingSendEvent))]
        unsafe fn _is_handling_send_event(&self) -> Bool {
            self.ivars().handling_send_event.get()
        }
    }

    unsafe impl CefAppProtocol for PocApplication {}
);

impl PocApplication {
    objc2::extern_methods! {
        #[unsafe(method(sharedApplication))]
        fn shared_application() -> Retained<Self>;

        #[unsafe(method(setHandlingSendEvent:))]
        fn set_handling_send_event(&self, handling_send_event: bool);

        #[unsafe(method(isHandlingSendEvent))]
        fn is_handling_send_event(&self) -> bool;
    }
}

define_class! {
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    pub struct PocAppDelegate;

    unsafe impl NSObjectProtocol for PocAppDelegate {}

    unsafe impl NSApplicationDelegate for PocAppDelegate {
        #[unsafe(method(applicationShouldTerminate:))]
        unsafe fn application_should_terminate(
            &self,
            _sender: &NSApplication,
        ) -> NSApplicationTerminateReply {
            NSApplicationTerminateReply::TerminateNow
        }

        /// Required on macOS 12+ to avoid a state-restoration warning.
        #[unsafe(method(applicationSupportsSecureRestorableState:))]
        unsafe fn application_supports_secure_restorable_state(
            &self,
            _sender: &NSApplication,
        ) -> Bool {
            Bool::YES
        }
    }
}

impl PocAppDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = PocAppDelegate::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}

/// Creates the shared `PocApplication` instance. Must run before any other
/// use of `NSApp`, otherwise `NSApp` will be a plain `NSApplication`.
pub fn setup_application() {
    let _ = PocApplication::shared_application();

    assert!(
        NSApp(MainThreadMarker::new().expect("not on the main thread"))
            .isKindOfClass(PocApplication::class())
    );
}

/// Installs the application delegate; the returned value must be kept alive
/// for the lifetime of the app.
pub fn setup_app_delegate() -> Retained<PocAppDelegate> {
    let mtm = MainThreadMarker::new().expect("not on the main thread");

    let delegate = PocAppDelegate::new(mtm);
    let delegate_proto = ProtocolObject::<dyn NSApplicationDelegate>::from_retained(delegate.clone());
    let app = NSApp(mtm);
    assert!(app.isKindOfClass(PocApplication::class()));
    app.setDelegate(Some(&delegate_proto));

    delegate
}
