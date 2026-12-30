//! Native modal dialogs for things an off-screen browser has no window to
//! show by itself: JavaScript `alert` / `confirm` / `prompt`, the "leave
//! page?" question and permission requests.
//!
//! These block until answered, so they must be called from the main loop
//! (via `tabs_osr::defer`), never from inside a CEF callback.

/// Development hook for automated tests, which cannot click a modal
/// dialog: with remote debugging enabled (ILLINOR_DEVTOOLS_PORT) *and*
/// ILLINOR_DIALOG_AUTO=accept|dismiss, dialogs answer themselves. Never
/// active in a normal launch.
fn auto_answer() -> Option<bool> {
    std::env::var_os("ILLINOR_DEVTOOLS_PORT")?;
    match std::env::var("ILLINOR_DIALOG_AUTO").ok()?.as_str() {
        "accept" => Some(true),
        "dismiss" => Some(false),
        _ => None,
    }
}

fn run(title: &str, message: &str, buttons: &[&str], text: Option<&str>) -> (bool, Option<String>) {
    if let Some(answer) = auto_answer() {
        eprintln!("[illinor-dialog] auto-{}: {title} | {message}", if answer { "accept" } else { "dismiss" });
        return (answer, text.map(str::to_string));
    }
    imp::run(title, message, buttons, text)
}

/// Informational dialog with a single OK button.
pub fn alert(title: &str, message: &str) {
    run(title, message, &["OK"], None);
}

/// Question with an affirmative and a cancelling button. True = affirmed.
pub fn confirm(title: &str, message: &str, yes: &str, no: &str) -> bool {
    run(title, message, &[yes, no], None).0
}

/// Text question. `None` when cancelled.
pub fn prompt(title: &str, message: &str, default_text: &str) -> Option<String> {
    let (ok, text) = run(title, message, &["OK", "Cancel"], Some(default_text));
    ok.then_some(text.unwrap_or_default())
}

/// Keep page-supplied text to a size a dialog can show.
pub fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max_chars).collect();
        s.push('…');
        s
    }
}

#[cfg(target_os = "macos")]
mod imp {
    use objc2::{MainThreadMarker, MainThreadOnly};
    use objc2_app_kit::{NSAlert, NSAlertFirstButtonReturn, NSTextField};
    use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};

    /// Returns (first button chosen, text field contents if one was shown).
    pub fn run(
        title: &str,
        message: &str,
        buttons: &[&str],
        text_field: Option<&str>,
    ) -> (bool, Option<String>) {
        let Some(mtm) = MainThreadMarker::new() else {
            return (false, None);
        };
        let alert = NSAlert::new(mtm);
        alert.setMessageText(&NSString::from_str(title));
        alert.setInformativeText(&NSString::from_str(message));
        for b in buttons {
            alert.addButtonWithTitle(&NSString::from_str(b));
        }
        let field = text_field.map(|default| {
            let frame = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(300.0, 24.0));
            let field = NSTextField::initWithFrame(NSTextField::alloc(mtm), frame);
            field.setStringValue(&NSString::from_str(default));
            alert.setAccessoryView(Some(&field));
            field
        });
        let first = alert.runModal() == NSAlertFirstButtonReturn;
        (first, field.map(|f| f.stringValue().to_string()))
    }
}

#[cfg(not(target_os = "macos"))]
mod imp {
    /// No native dialog on this platform yet: acknowledge alerts, decline
    /// questions (the safe answer for permission and leave-page prompts).
    pub fn run(
        title: &str,
        message: &str,
        buttons: &[&str],
        _text_field: Option<&str>,
    ) -> (bool, Option<String>) {
        eprintln!("[illinor-dialog] {title}: {message}");
        (buttons.len() == 1, None)
    }
}
