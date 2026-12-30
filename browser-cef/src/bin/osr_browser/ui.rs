//! Window-level state shared by the CEF handlers: the winit window itself
//! (cursor shape, fullscreen, IME caret), the current display scale and the
//! height of the toolbar strip.
//!
//! Everything here is main-thread only (winit + CEF UI thread).

use cef::CursorType;
use std::cell::{Cell, RefCell};
use std::sync::Arc;
use winit::window::{CursorIcon, Fullscreen, Window};

/// Height (logical px) of the toolbar strip when it is shown.
pub const TOOLBAR_HEIGHT: f32 = 96.0;

thread_local! {
    static WINDOW: RefCell<Option<Arc<Window>>> = const { RefCell::new(None) };
    static SCALE: Cell<f32> = const { Cell::new(1.0) };
    /// A page is in element fullscreen (video): the toolbar is hidden.
    static PAGE_FULLSCREEN: Cell<bool> = const { Cell::new(false) };
    /// The window was already fullscreen before the page asked for it.
    static WAS_FULLSCREEN: Cell<bool> = const { Cell::new(false) };
    /// The toolbar height changed; `App` must recompute the layout.
    static LAYOUT_DIRTY: Cell<bool> = const { Cell::new(false) };
    static CURSOR_HIDDEN: Cell<bool> = const { Cell::new(false) };
}

pub fn set_window(window: Arc<Window>) {
    SCALE.set(window.scale_factor() as f32);
    WINDOW.with(|w| *w.borrow_mut() = Some(window));
}

pub fn clear_window() {
    WINDOW.with(|w| w.borrow_mut().take());
}

fn with_window<R>(f: impl FnOnce(&Window) -> R) -> Option<R> {
    WINDOW.with(|w| w.borrow().as_ref().map(|w| f(w)))
}

/// Bring the browser window to the front.
pub fn focus_window() {
    with_window(|w| {
        w.set_minimized(false);
        w.focus_window();
    });
}

/// Physical pixels per logical pixel on the window's current display.
pub fn scale() -> f32 {
    SCALE.get()
}

pub fn set_scale(scale: f32) {
    if scale > 0.0 {
        SCALE.set(scale);
    }
}

/// Current height (logical px) of the toolbar strip: zero while a page is
/// fullscreen.
pub fn chrome_height() -> f32 {
    if PAGE_FULLSCREEN.get() {
        0.0
    } else {
        TOOLBAR_HEIGHT
    }
}

pub fn is_page_fullscreen() -> bool {
    PAGE_FULLSCREEN.get()
}

/// A page entered or left element fullscreen (e.g. a video's fullscreen
/// button): hide the toolbar and take the window fullscreen with it.
pub fn set_page_fullscreen(on: bool) {
    if PAGE_FULLSCREEN.replace(on) == on {
        return;
    }
    with_window(|w| {
        if on {
            WAS_FULLSCREEN.set(w.fullscreen().is_some());
            w.set_fullscreen(Some(Fullscreen::Borderless(None)));
        } else if !WAS_FULLSCREEN.get() {
            w.set_fullscreen(None);
        }
    });
    LAYOUT_DIRTY.set(true);
}

pub fn take_layout_dirty() -> bool {
    LAYOUT_DIRTY.replace(false)
}

/// Apply the cursor shape Chromium asks for.
pub fn set_cursor(kind: CursorType) {
    let hide = kind == CursorType::NONE;
    let icon = match kind {
        k if k == CursorType::HAND => CursorIcon::Pointer,
        k if k == CursorType::IBEAM => CursorIcon::Text,
        k if k == CursorType::VERTICALTEXT => CursorIcon::VerticalText,
        k if k == CursorType::CROSS => CursorIcon::Crosshair,
        k if k == CursorType::WAIT => CursorIcon::Wait,
        k if k == CursorType::PROGRESS => CursorIcon::Progress,
        k if k == CursorType::HELP => CursorIcon::Help,
        k if k == CursorType::MOVE => CursorIcon::Move,
        k if k == CursorType::CELL => CursorIcon::Cell,
        k if k == CursorType::CONTEXTMENU => CursorIcon::ContextMenu,
        k if k == CursorType::ALIAS => CursorIcon::Alias,
        k if k == CursorType::COPY => CursorIcon::Copy,
        k if k == CursorType::NODROP => CursorIcon::NoDrop,
        k if k == CursorType::NOTALLOWED => CursorIcon::NotAllowed,
        k if k == CursorType::ZOOMIN => CursorIcon::ZoomIn,
        k if k == CursorType::ZOOMOUT => CursorIcon::ZoomOut,
        k if k == CursorType::GRAB => CursorIcon::Grab,
        k if k == CursorType::GRABBING => CursorIcon::Grabbing,
        k if k == CursorType::EASTRESIZE => CursorIcon::EResize,
        k if k == CursorType::WESTRESIZE => CursorIcon::WResize,
        k if k == CursorType::NORTHRESIZE => CursorIcon::NResize,
        k if k == CursorType::SOUTHRESIZE => CursorIcon::SResize,
        k if k == CursorType::NORTHEASTRESIZE => CursorIcon::NeResize,
        k if k == CursorType::NORTHWESTRESIZE => CursorIcon::NwResize,
        k if k == CursorType::SOUTHEASTRESIZE => CursorIcon::SeResize,
        k if k == CursorType::SOUTHWESTRESIZE => CursorIcon::SwResize,
        k if k == CursorType::EASTWESTRESIZE => CursorIcon::EwResize,
        k if k == CursorType::NORTHSOUTHRESIZE => CursorIcon::NsResize,
        k if k == CursorType::NORTHEASTSOUTHWESTRESIZE => CursorIcon::NeswResize,
        k if k == CursorType::NORTHWESTSOUTHEASTRESIZE => CursorIcon::NwseResize,
        k if k == CursorType::COLUMNRESIZE => CursorIcon::ColResize,
        k if k == CursorType::ROWRESIZE => CursorIcon::RowResize,
        _ => CursorIcon::Default,
    };
    with_window(|w| {
        if CURSOR_HIDDEN.replace(hide) != hide {
            w.set_cursor_visible(!hide);
        }
        if !hide {
            w.set_cursor(icon);
        }
    });
}

/// Tell the OS where the text caret is (window-space logical px) so the
/// input-method candidate window opens next to what is being typed.
pub fn set_ime_caret(x: f32, y: f32, width: f32, height: f32) {
    with_window(|w| {
        w.set_ime_cursor_area(
            winit::dpi::LogicalPosition::new(x, y),
            winit::dpi::LogicalSize::new(width.max(1.0), height.max(1.0)),
        );
    });
}
