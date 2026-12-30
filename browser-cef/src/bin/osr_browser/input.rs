//! Stage 3: input routing.
//!
//! winit delivers all raw input to the single window; we split it by vertical
//! position: events in the top strip go to the chrome (toolbar) OSR browser,
//! everything below goes to the active content tab.
//!
//! Coordinate spaces: winit reports cursor positions in *physical* pixels,
//! CEF's OSR input API expects *view* coordinates (logical / DIP). Every
//! position is divided by the scale factor before it reaches CEF — without
//! that, clicks land at 2× their real position on Retina displays.
//!
//! winit 0.30 carries modifier state in `WindowEvent::ModifiersChanged`, not
//! on key events, so the current modifier set is tracked here.

use cef::sys::{cef_key_event_type_t, cef_mouse_button_type_t};
use cef::*;
use std::cell::{Cell, RefCell};
use std::time::{Duration, Instant};
use winit::event::{ElementState, Modifiers, MouseButton};
use winit::keyboard::{Key, KeyCode, NamedKey, PhysicalKey};

pub const SLOT_CONTENT: u8 = 0;
pub const SLOT_CHROME: u8 = 1;

// cef_event_flags_t
const EVENTFLAG_SHIFT_DOWN: u32 = 1 << 1;
const EVENTFLAG_CONTROL_DOWN: u32 = 1 << 2;
const EVENTFLAG_ALT_DOWN: u32 = 1 << 3;
const EVENTFLAG_LEFT_MOUSE_BUTTON: u32 = 1 << 4;
const EVENTFLAG_MIDDLE_MOUSE_BUTTON: u32 = 1 << 5;
const EVENTFLAG_RIGHT_MOUSE_BUTTON: u32 = 1 << 6;
const EVENTFLAG_COMMAND_DOWN: u32 = 1 << 7;
const EVENTFLAG_IS_REPEAT: u32 = 1 << 13;
const EVENTFLAG_PRECISION_SCROLLING_DELTA: u32 = 1 << 14;

struct ClickState {
    at: Instant,
    x: f64,
    y: f64,
    button: MouseButton,
    count: i32,
}

thread_local! {
    /// Physical height of the chrome strip (0 = not set yet).
    static CHROME_H: Cell<u32> = const { Cell::new(0) };
    /// Physical pixels per logical pixel.
    static SCALE: Cell<f64> = const { Cell::new(1.0) };
    /// Browser that owns keyboard focus.
    static FOCUSED: Cell<u8> = const { Cell::new(SLOT_CONTENT) };
    /// Whether our window is the key window.
    static WINDOW_FOCUSED: Cell<bool> = const { Cell::new(true) };
    /// Browser the cursor was last over (for mouse-leave notifications).
    static HOVER: Cell<Option<u8>> = const { Cell::new(None) };
    /// While a button is held, all mouse input stays with the browser the
    /// press started in (drag selection, scrollbar drags, …).
    static CAPTURE: Cell<Option<u8>> = const { Cell::new(None) };
    /// EVENTFLAG_*_MOUSE_BUTTON bits for the buttons currently held.
    static BUTTONS: Cell<u32> = const { Cell::new(0) };
    /// Latest modifier state reported by winit.
    static MODS: RefCell<Option<Modifiers>> = const { RefCell::new(None) };
    static LAST_CLICK: RefCell<Option<ClickState>> = const { RefCell::new(None) };
}

/// Called on window creation / resize so routing knows the split point.
pub fn set_layout(chrome_h_phys: u32, scale: f64) {
    CHROME_H.set(chrome_h_phys);
    SCALE.set(if scale > 0.0 { scale } else { 1.0 });
}

pub fn set_modifiers(m: Modifiers) {
    MODS.with(|s| *s.borrow_mut() = Some(m));
}

fn host_for(slot: u8) -> Option<BrowserHost> {
    let browser = if slot == SLOT_CONTENT {
        crate::tabs_osr::active_browser()
    } else {
        crate::chrome_osr::chrome_browser()
    };
    browser.and_then(|b| b.host())
}

// ---------------------------------------------------------------------------
// Focus
// ---------------------------------------------------------------------------

/// Give keyboard focus to `slot` (and take it from the other browser).
pub fn focus_slot(slot: u8) {
    FOCUSED.set(slot);
    apply_focus();
}

/// Re-apply focus to CEF. Call after the active tab changes.
pub fn apply_focus() {
    let focused = FOCUSED.get();
    let window = WINDOW_FOCUSED.get();
    for slot in [SLOT_CONTENT, SLOT_CHROME] {
        if let Some(host) = host_for(slot) {
            host.set_focus((window && slot == focused) as _);
        }
    }
}

/// The window gained / lost key status.
pub fn window_focused(focused: bool) {
    WINDOW_FOCUSED.set(focused);
    if !focused {
        // Buttons released outside the window never reach us.
        BUTTONS.set(0);
        CAPTURE.set(None);
    }
    apply_focus();
}

// ---------------------------------------------------------------------------
// Mouse
// ---------------------------------------------------------------------------

fn modifier_flags() -> u32 {
    MODS.with(|s| match s.borrow().as_ref() {
        Some(m) => {
            let st = m.state();
            let mut f = 0u32;
            if st.shift_key() {
                f |= EVENTFLAG_SHIFT_DOWN;
            }
            if st.control_key() {
                f |= EVENTFLAG_CONTROL_DOWN;
            }
            if st.alt_key() {
                f |= EVENTFLAG_ALT_DOWN;
            }
            if st.super_key() {
                f |= EVENTFLAG_COMMAND_DOWN;
            }
            f
        }
        None => 0,
    })
}

fn button_flag(button: MouseButton) -> u32 {
    match button {
        MouseButton::Left => EVENTFLAG_LEFT_MOUSE_BUTTON,
        MouseButton::Middle => EVENTFLAG_MIDDLE_MOUSE_BUTTON,
        MouseButton::Right => EVENTFLAG_RIGHT_MOUSE_BUTTON,
        _ => 0,
    }
}

/// Which browser a window-space physical point belongs to.
fn slot_at(y: f64) -> u8 {
    if y < CHROME_H.get() as f64 {
        SLOT_CHROME
    } else {
        SLOT_CONTENT
    }
}

/// Build a CEF mouse event in `slot`'s view space from a window-space
/// physical position.
fn mouse_event(slot: u8, x: f64, y: f64) -> MouseEvent {
    let scale = SCALE.get();
    let y = if slot == SLOT_CONTENT {
        y - CHROME_H.get() as f64
    } else {
        y
    };
    MouseEvent {
        x: (x / scale).floor() as i32,
        y: (y / scale).floor() as i32,
        modifiers: modifier_flags() | BUTTONS.get(),
    }
}

pub fn cursor_moved(x: f64, y: f64) {
    let slot = CAPTURE.get().unwrap_or_else(|| slot_at(y));
    let previous = HOVER.replace(Some(slot));
    if let Some(prev) = previous.filter(|p| *p != slot) {
        if let Some(host) = host_for(prev) {
            host.send_mouse_move_event(Some(&mouse_event(prev, x, y)), 1);
        }
    }
    if let Some(host) = host_for(slot) {
        host.send_mouse_move_event(Some(&mouse_event(slot, x, y)), 0);
    }
}

/// The cursor left the window.
pub fn cursor_left() {
    if CAPTURE.get().is_some() {
        return;
    }
    if let Some(slot) = HOVER.take() {
        if let Some(host) = host_for(slot) {
            let ev = MouseEvent {
                x: -1,
                y: -1,
                modifiers: modifier_flags(),
            };
            host.send_mouse_move_event(Some(&ev), 1);
        }
    }
}

fn button_type(button: MouseButton) -> Option<MouseButtonType> {
    Some(
        match button {
            MouseButton::Left => cef_mouse_button_type_t::CEF_MOUSE_BUTTON_LEFT,
            MouseButton::Right => cef_mouse_button_type_t::CEF_MOUSE_BUTTON_RIGHT,
            MouseButton::Middle => cef_mouse_button_type_t::CEF_MOUSE_BUTTON_MIDDLE,
            _ => return None,
        }
        .into(),
    )
}

/// Single / double / triple click detection.
fn click_count(x: f64, y: f64, button: MouseButton) -> i32 {
    let now = Instant::now();
    let slop = 4.0 * SCALE.get();
    LAST_CLICK.with(|c| {
        let mut c = c.borrow_mut();
        let count = match c.as_ref() {
            Some(last)
                if last.button == button
                    && now.duration_since(last.at) < Duration::from_millis(500)
                    && (last.x - x).abs() <= slop
                    && (last.y - y).abs() <= slop =>
            {
                last.count % 3 + 1
            }
            _ => 1,
        };
        *c = Some(ClickState {
            at: now,
            x,
            y,
            button,
            count,
        });
        count
    })
}

pub fn mouse_pressed(x: f64, y: f64, button: MouseButton) {
    let Some(kind) = button_type(button) else {
        return;
    };
    let slot = CAPTURE.get().unwrap_or_else(|| slot_at(y));
    if CAPTURE.get().is_none() {
        CAPTURE.set(Some(slot));
    }
    focus_slot(slot);
    let count = click_count(x, y, button);
    BUTTONS.set(BUTTONS.get() | button_flag(button));
    if let Some(host) = host_for(slot) {
        host.send_mouse_click_event(Some(&mouse_event(slot, x, y)), kind, 0, count);
    }
}

pub fn mouse_released(x: f64, y: f64, button: MouseButton) {
    let Some(kind) = button_type(button) else {
        return;
    };
    let slot = CAPTURE.get().unwrap_or_else(|| slot_at(y));
    let count = LAST_CLICK.with(|c| c.borrow().as_ref().map(|c| c.count).unwrap_or(1));
    // The released button is still flagged on the event itself (as on a
    // native mouse-up), then cleared.
    let event = mouse_event(slot, x, y);
    BUTTONS.set(BUTTONS.get() & !button_flag(button));
    if BUTTONS.get() == 0 {
        CAPTURE.set(None);
    }
    if let Some(host) = host_for(slot) {
        host.send_mouse_click_event(Some(&event), kind, 1, count);
    }
}

/// `precise` = trackpad / pixel deltas (physical px); otherwise `dx`/`dy`
/// are wheel lines. Both follow winit's convention, which is also CEF's:
/// positive Y scrolls the view up.
pub fn mouse_wheel(x: f64, y: f64, dx: f64, dy: f64, precise: bool) {
    let slot = slot_at(y);
    let (dx, dy) = if precise {
        let scale = SCALE.get();
        (dx / scale, dy / scale)
    } else {
        (dx * 40.0, dy * 40.0)
    };
    if let Some(host) = host_for(slot) {
        let mut event = mouse_event(slot, x, y);
        if precise {
            event.modifiers |= EVENTFLAG_PRECISION_SCROLLING_DELTA;
        }
        host.send_mouse_wheel_event(Some(&event), dx.round() as i32, dy.round() as i32);
    }
}

// ---------------------------------------------------------------------------
// Keyboard
// ---------------------------------------------------------------------------

/// Windows virtual-key code for a physical key (what DOM `keyCode` reports).
fn vk_from_code(code: KeyCode) -> i32 {
    use KeyCode::*;
    match code {
        KeyA => 0x41,
        KeyB => 0x42,
        KeyC => 0x43,
        KeyD => 0x44,
        KeyE => 0x45,
        KeyF => 0x46,
        KeyG => 0x47,
        KeyH => 0x48,
        KeyI => 0x49,
        KeyJ => 0x4A,
        KeyK => 0x4B,
        KeyL => 0x4C,
        KeyM => 0x4D,
        KeyN => 0x4E,
        KeyO => 0x4F,
        KeyP => 0x50,
        KeyQ => 0x51,
        KeyR => 0x52,
        KeyS => 0x53,
        KeyT => 0x54,
        KeyU => 0x55,
        KeyV => 0x56,
        KeyW => 0x57,
        KeyX => 0x58,
        KeyY => 0x59,
        KeyZ => 0x5A,
        Digit0 => 0x30,
        Digit1 => 0x31,
        Digit2 => 0x32,
        Digit3 => 0x33,
        Digit4 => 0x34,
        Digit5 => 0x35,
        Digit6 => 0x36,
        Digit7 => 0x37,
        Digit8 => 0x38,
        Digit9 => 0x39,
        Enter | NumpadEnter => 0x0D,
        Backspace => 0x08,
        Tab => 0x09,
        Escape => 0x1B,
        Space => 0x20,
        PageUp => 0x21,
        PageDown => 0x22,
        End => 0x23,
        Home => 0x24,
        ArrowLeft => 0x25,
        ArrowUp => 0x26,
        ArrowRight => 0x27,
        ArrowDown => 0x28,
        Insert => 0x2D,
        Delete => 0x2E,
        ShiftLeft | ShiftRight => 0x10,
        ControlLeft | ControlRight => 0x11,
        AltLeft | AltRight => 0x12,
        CapsLock => 0x14,
        SuperLeft => 0x5B,
        SuperRight => 0x5C,
        Numpad0 => 0x60,
        Numpad1 => 0x61,
        Numpad2 => 0x62,
        Numpad3 => 0x63,
        Numpad4 => 0x64,
        Numpad5 => 0x65,
        Numpad6 => 0x66,
        Numpad7 => 0x67,
        Numpad8 => 0x68,
        Numpad9 => 0x69,
        NumpadMultiply => 0x6A,
        NumpadAdd => 0x6B,
        NumpadSubtract => 0x6D,
        NumpadDecimal => 0x6E,
        NumpadDivide => 0x6F,
        F1 => 0x70,
        F2 => 0x71,
        F3 => 0x72,
        F4 => 0x73,
        F5 => 0x74,
        F6 => 0x75,
        F7 => 0x76,
        F8 => 0x77,
        F9 => 0x78,
        F10 => 0x79,
        F11 => 0x7A,
        F12 => 0x7B,
        Semicolon => 0xBA,
        Equal => 0xBB,
        Comma => 0xBC,
        Minus => 0xBD,
        Period => 0xBE,
        Slash => 0xBF,
        Backquote => 0xC0,
        BracketLeft => 0xDB,
        Backslash => 0xDC,
        BracketRight => 0xDD,
        Quote => 0xDE,
        _ => 0,
    }
}

/// Fallback when no physical key is known (synthetic input).
fn vk_from_logical(key: &Key) -> i32 {
    match key {
        Key::Named(NamedKey::Enter) => 0x0D,
        Key::Named(NamedKey::Backspace) => 0x08,
        Key::Named(NamedKey::Tab) => 0x09,
        Key::Named(NamedKey::Escape) => 0x1B,
        Key::Named(NamedKey::Space) => 0x20,
        Key::Named(NamedKey::ArrowLeft) => 0x25,
        Key::Named(NamedKey::ArrowUp) => 0x26,
        Key::Named(NamedKey::ArrowRight) => 0x27,
        Key::Named(NamedKey::ArrowDown) => 0x28,
        Key::Named(NamedKey::Delete) => 0x2E,
        Key::Character(c) => match c.chars().next() {
            Some(ch) if ch.is_ascii_alphanumeric() => ch.to_ascii_uppercase() as i32,
            _ => 0,
        },
        _ => 0,
    }
}

/// macOS virtual key code (`NSEvent.keyCode`) for the physical key.
#[cfg(target_os = "macos")]
fn native_code(physical: PhysicalKey) -> Option<i32> {
    use winit::platform::scancode::PhysicalKeyExtScancode;
    physical.to_scancode().map(|c| c as i32)
}

#[cfg(not(target_os = "macos"))]
fn native_code(_physical: PhysicalKey) -> Option<i32> {
    None
}

/// Mac native codes for the keys synthetic input uses.
fn native_from_logical(key: &Key) -> i32 {
    match key {
        Key::Named(NamedKey::Enter) => 0x24,
        Key::Named(NamedKey::Backspace) => 0x33,
        Key::Named(NamedKey::Tab) => 0x30,
        Key::Named(NamedKey::Escape) => 0x35,
        Key::Named(NamedKey::Space) => 0x31,
        Key::Named(NamedKey::ArrowLeft) => 0x7B,
        Key::Named(NamedKey::ArrowRight) => 0x7C,
        Key::Named(NamedKey::ArrowDown) => 0x7D,
        Key::Named(NamedKey::ArrowUp) => 0x7E,
        _ => 0,
    }
}

/// Browser shortcuts (Cmd on macOS, Ctrl elsewhere). Returns true when the
/// key press was consumed.
///
/// Editing commands have to be issued explicitly: an off-screen browser has
/// no native view in the responder chain, so Cmd+C/V/X/A/Z never reach it
/// through the usual menu-command route.
fn handle_shortcut(mods: u32, logical: &Key) -> bool {
    let primary = if cfg!(target_os = "macos") {
        EVENTFLAG_COMMAND_DOWN
    } else {
        EVENTFLAG_CONTROL_DOWN
    };
    if mods & primary == 0 || mods & EVENTFLAG_ALT_DOWN != 0 {
        return false;
    }
    let Key::Character(c) = logical else {
        return false;
    };
    let shift = mods & EVENTFLAG_SHIFT_DOWN != 0;
    let key = c.to_lowercase();

    let focused_frame = || {
        let browser = if FOCUSED.get() == SLOT_CONTENT {
            crate::tabs_osr::active_browser()
        } else {
            crate::chrome_osr::chrome_browser()
        };
        browser.and_then(|b| b.focused_frame().or_else(|| b.main_frame()))
    };

    match key.as_str() {
        "a" | "c" | "v" | "x" | "z" | "y" => {
            if let Some(frame) = focused_frame() {
                match (key.as_str(), shift) {
                    ("a", _) => frame.select_all(),
                    ("c", _) => frame.copy(),
                    ("v", true) => frame.paste_and_match_style(),
                    ("v", false) => frame.paste(),
                    ("x", _) => frame.cut(),
                    ("z", false) => frame.undo(),
                    ("z", true) | ("y", _) => frame.redo(),
                    _ => {}
                }
            }
            true
        }
        "t" => {
            crate::tabs_osr::create_home_tab();
            focus_address_bar();
            true
        }
        "w" => {
            crate::tabs_osr::close_active();
            true
        }
        "l" => {
            focus_address_bar();
            true
        }
        "r" => {
            crate::tabs_osr::reload_active();
            true
        }
        "=" | "+" => {
            crate::tabs_osr::zoom_active(Some(1.0));
            true
        }
        "-" | "_" => {
            crate::tabs_osr::zoom_active(Some(-1.0));
            true
        }
        "0" => {
            crate::tabs_osr::zoom_active(None);
            true
        }
        "f" => {
            focus_slot(SLOT_CHROME);
            crate::chrome_osr::push_js("window.illinorShowFind && illinorShowFind()");
            true
        }
        "[" => {
            crate::tabs_osr::go_back_active();
            true
        }
        "]" => {
            crate::tabs_osr::go_forward_active();
            true
        }
        _ => false,
    }
}

/// Window-space physical point for a toolbar position given in logical
/// pixels (used by the opt-in input self-test).
pub fn selftest_point(x: f64, y: f64) -> (f64, f64) {
    let scale = SCALE.get();
    (x * scale, y * scale)
}

/// Move keyboard focus to the toolbar's address field and select its text.
pub fn focus_address_bar() {
    focus_slot(SLOT_CHROME);
    crate::chrome_osr::push_js("window.illinorFocusUrl && illinorFocusUrl()");
}

/// Input-method events: text being composed (shown underlined in the page)
/// and the final committed text. This is how Hindi, Chinese, Japanese,
/// Korean and dead-key / press-and-hold accents are typed.
pub fn ime(event: winit::event::Ime) {
    use winit::event::Ime;
    let Some(host) = host_for(FOCUSED.get()) else {
        return;
    };
    // CEF's "no range" marker.
    let none = Range {
        from: u32::MAX,
        to: u32::MAX,
    };
    match event {
        Ime::Preedit(text, cursor) => {
            if text.is_empty() {
                host.ime_cancel_composition();
                return;
            }
            // winit reports the caret in UTF-8 bytes; CEF wants UTF-16 units.
            let utf16 = |byte: usize| {
                let mut b = byte.min(text.len());
                while !text.is_char_boundary(b) {
                    b -= 1;
                }
                text[..b].encode_utf16().count() as u32
            };
            let len = text.encode_utf16().count() as u32;
            let selection = match cursor {
                Some((a, b)) => Range {
                    from: utf16(a),
                    to: utf16(b),
                },
                None => Range { from: len, to: len },
            };
            let underline = CompositionUnderline {
                range: Range { from: 0, to: len },
                color: 0xFF00_0000,
                ..Default::default()
            };
            host.ime_set_composition(
                Some(&CefString::from(text.as_str())),
                Some(&[underline]),
                Some(&none),
                Some(&selection),
            );
        }
        Ime::Commit(text) => {
            host.ime_commit_text(Some(&CefString::from(text.as_str())), Some(&none), 0);
        }
        Ime::Disabled => host.ime_finish_composing_text(0),
        Ime::Enabled => {}
    }
}

/// Entry point for real winit key events.
pub fn keyboard(event: &winit::event::KeyEvent) {
    key_input(
        event.state,
        Some(event.physical_key),
        &event.logical_key,
        event.text.as_deref(),
        event.repeat,
    );
}

/// Translate one key transition into CEF key events for the focused browser:
/// press → RAWKEYDOWN (+ CHAR for each produced character), release → KEYUP.
pub fn key_input(
    state: ElementState,
    physical: Option<PhysicalKey>,
    logical: &Key,
    text: Option<&str>,
    repeat: bool,
) {
    let mut mods = modifier_flags();

    if state == ElementState::Pressed && !repeat && handle_shortcut(mods, logical) {
        return;
    }

    // Escape leaves fullscreen video, as in every browser. (The key never
    // reaches the page: sites cannot trap the user in fullscreen.)
    if crate::ui::is_page_fullscreen() && matches!(logical, Key::Named(NamedKey::Escape)) {
        if state == ElementState::Pressed {
            crate::tabs_osr::exit_fullscreen_active();
        }
        return;
    }

    let Some(host) = host_for(FOCUSED.get()) else {
        return;
    };

    let windows_key_code = match physical {
        Some(PhysicalKey::Code(code)) => vk_from_code(code),
        _ => 0,
    };
    let windows_key_code = if windows_key_code != 0 {
        windows_key_code
    } else {
        vk_from_logical(logical)
    };
    let native_key_code = physical
        .and_then(native_code)
        .unwrap_or_else(|| native_from_logical(logical));
    if repeat {
        mods |= EVENTFLAG_IS_REPEAT;
    }

    // UTF-16 code unit the key produces, if any (for keydown/keyup events).
    let unit = text
        .and_then(|t| t.encode_utf16().next())
        .or_else(|| match logical {
            Key::Character(c) => c.encode_utf16().next(),
            _ => None,
        })
        .unwrap_or(0);

    let mut ev = KeyEvent::default();
    ev.modifiers = mods;
    ev.windows_key_code = windows_key_code;
    ev.native_key_code = native_key_code;
    ev.character = unit;
    ev.unmodified_character = unit;

    match state {
        ElementState::Pressed => {
            ev.type_ = cef_key_event_type_t::CEF_KEY_EVENT_RAWKEYDOWN.into();
            host.send_key_event(Some(&ev));

            // Text input. Skipped while Cmd/Ctrl is held (those are
            // shortcuts, not text) and for control characters other than
            // Enter (Backspace, Escape, … act through the key-down alone).
            let command = mods & (EVENTFLAG_COMMAND_DOWN | EVENTFLAG_CONTROL_DOWN) != 0;
            if let (Some(t), false) = (text, command) {
                for ch in t.chars() {
                    if (ch.is_control() && ch != '\r') || ('\u{F700}'..='\u{F8FF}').contains(&ch)
                    {
                        continue;
                    }
                    let mut buf = [0u16; 2];
                    for unit in ch.encode_utf16(&mut buf) {
                        let mut ce = ev.clone();
                        ce.type_ = cef_key_event_type_t::CEF_KEY_EVENT_CHAR.into();
                        ce.windows_key_code = *unit as i32;
                        ce.character = *unit;
                        ce.unmodified_character = *unit;
                        host.send_key_event(Some(&ce));
                    }
                }
            }
        }
        ElementState::Released => {
            ev.type_ = cef_key_event_type_t::CEF_KEY_EVENT_KEYUP.into();
            host.send_key_event(Some(&ev));
        }
    }
}
