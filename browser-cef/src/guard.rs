//! HTTPS-only navigation policy (ported from the Tauri app, unchanged).
//!
//!  - `https:` allowed.
//!  - `http:` upgraded to `https:`, except the local app origin, `.onion`
//!    while Tor is active, and (debug builds) localhost.
//!  - Tauri-internal / app schemes allowed.
//!  - Everything else (`file:`, `ftp:`, …) blocked.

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
        "https" | "tauri" | "about" | "data" | "blob" | "ipc" | "illinor" => GuardAction::Allow,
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

/// True for the browser's own local app-serving origins (chrome UI pages).
pub fn is_app_url(url: &Url) -> bool {
    if url.scheme() == "tauri" || url.scheme() == "illinor" {
        return true;
    }
    let host = url.host_str().unwrap_or_default();
    is_app_origin(host) || (cfg!(debug_assertions) && is_localhost(host))
}

fn is_app_origin(host: &str) -> bool {
    host == "tauri.localhost" || host == "ipc.localhost" || host == "illinor.local"
}

fn is_localhost(host: &str) -> bool {
    host == "localhost" || host == "127.0.0.1" || host == "::1" || host.ends_with(".localhost")
}
