//! HTTPS-only navigation policy.
//!
//! Every main-frame navigation in a content webview passes through
//! [`evaluate`]. The rules:
//!  - `https:` is allowed.
//!  - `http:` is *upgraded* to `https:` (the navigation is cancelled and the
//!    webview is re-navigated to the secure URL), with two deliberate
//!    exceptions: Tauri's own local app origin, and `.onion` services while
//!    the Tor tunnel is active (onion services are end-to-end encrypted by
//!    the Tor protocol itself). In debug builds plain-HTTP localhost is also
//!    allowed for web development.
//!  - Tauri-internal schemes (`tauri:`, `about:`, `data:`, `blob:`) are allowed.
//!  - Everything else (`file:`, `ftp:`, custom schemes, ...) is blocked.

use url::Url;

pub enum GuardAction {
    Allow,
    /// Cancel the current navigation and re-navigate to this HTTPS URL.
    Upgrade(String),
    /// Cancel the navigation; contains the blocked scheme.
    Block(String),
}

pub fn evaluate(url: &Url, tor_active: bool) -> GuardAction {
    match url.scheme() {
        "https" | "tauri" | "about" | "data" | "blob" | "ipc" => GuardAction::Allow,
        "http" => {
            let host = url.host_str().unwrap_or_default();
            if is_app_origin(host) {
                return GuardAction::Allow;
            }
            if tor_active && host.ends_with(".onion") {
                return GuardAction::Allow;
            }
            if cfg!(debug_assertions) && is_localhost(host) {
                return GuardAction::Allow;
            }
            let mut upgraded = url.clone();
            match upgraded.set_scheme("https") {
                Ok(()) => GuardAction::Upgrade(upgraded.to_string()),
                Err(()) => GuardAction::Block("http".to_string()),
            }
        }
        other => GuardAction::Block(other.to_string()),
    }
}

/// True for Tauri's local app-serving origins (production and dev).
pub fn is_app_url(url: &Url) -> bool {
    if url.scheme() == "tauri" {
        return true;
    }
    let host = url.host_str().unwrap_or_default();
    is_app_origin(host) || (cfg!(debug_assertions) && is_localhost(host))
}

fn is_app_origin(host: &str) -> bool {
    host == "tauri.localhost" || host == "ipc.localhost"
}

fn is_localhost(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "::1" || host.ends_with(".localhost")
}
