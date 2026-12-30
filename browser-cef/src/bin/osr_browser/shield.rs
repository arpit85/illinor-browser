//! Security policy for content tabs: the HTTPS-only guard, the offline
//! phishing/malware blocklist and tracker blocking.
//!
//! The policy code itself is shared with the windowed browser
//! (`src/guard.rs`, `src/blocklist.rs`, `src/tracker.rs`); this module owns
//! the state and the decisions for the off-screen browser.
//!
//! Threading: navigation checks run on the CEF UI thread, resource checks on
//! the CEF IO thread, so everything here is `Sync` and free of thread-locals.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use crate::blocklist::Blocklist;
use crate::guard::{self, GuardAction};

struct Shield {
    blocklist: Blocklist,
    tracker_hosts: HashSet<String>,
    trackers_blocked: AtomicU64,
}

static SHIELD: OnceLock<Shield> = OnceLock::new();

/// Same per-user directory the Tauri app uses, so custom block lists
/// (`blocklist-custom.txt`, `trackerblock-custom.txt`) are shared.
pub fn config_dir() -> PathBuf {
    let home = || PathBuf::from(std::env::var_os("HOME").unwrap_or_default());
    if cfg!(target_os = "macos") {
        home().join("Library/Application Support/com.illinor.browser")
    } else if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(home)
            .join("com.illinor.browser")
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join(".config"))
            .join("com.illinor.browser")
    }
}

/// Load the lists. Call once at startup, before any tab exists.
pub fn init() {
    let dir = config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let shield = Shield {
        blocklist: Blocklist::load(&dir),
        tracker_hosts: crate::tracker::load_hosts(&dir),
        trackers_blocked: AtomicU64::new(0),
    };
    eprintln!(
        "[illinor-shield] {} blocklist entries, {} tracker hosts",
        shield.blocklist.entry_count(),
        shield.tracker_hosts.len()
    );
    let _ = SHIELD.set(shield);
    refresh_feed_in_background(dir);
}

/// What to do with a navigation.
pub enum Verdict {
    Allow,
    /// Cancel and load this HTTPS URL instead.
    Upgrade(String),
    /// Cancel: the host is on the phishing/malware blocklist.
    Phishing(String),
    /// Cancel: the URL scheme is not allowed in a tab.
    Scheme(String),
}

/// Judge a navigation to `url_str`.
pub fn check_navigation(url_str: &str) -> Verdict {
    let Ok(url) = url::Url::parse(url_str) else {
        return Verdict::Allow; // Chromium rejects unparseable URLs itself
    };
    if let (Some(shield), Some(host)) = (SHIELD.get(), url.host_str()) {
        if shield.blocklist.is_blocked(host) {
            return Verdict::Phishing(host.to_string());
        }
    }
    // Tor is not wired into this build yet, so `.onion` over http stays
    // blocked-by-upgrade like any other plain-http host.
    match guard::evaluate(&url, false) {
        GuardAction::Allow => Verdict::Allow,
        GuardAction::Upgrade(target) => Verdict::Upgrade(target),
        GuardAction::Block(scheme) => Verdict::Scheme(scheme),
    }
}

/// True when a subresource request to `url_str` must be cancelled.
/// Called on the CEF IO thread.
pub fn blocks_resource(url_str: &str) -> bool {
    let Some(shield) = SHIELD.get() else {
        return false;
    };
    let Some(host) = crate::tracker::host_of(url_str) else {
        return false;
    };
    if crate::tracker::is_blocked(&shield.tracker_hosts, &host) {
        shield.trackers_blocked.fetch_add(1, Ordering::Relaxed);
        return true;
    }
    shield.blocklist.is_blocked(&host)
}

/// Number of tracker requests cancelled since startup.
pub fn trackers_blocked() -> u64 {
    SHIELD
        .get()
        .map(|s| s.trackers_blocked.load(Ordering::Relaxed))
        .unwrap_or(0)
}

/// Keep the phishing feed fresh: if the cached copy is missing or older
/// than a day, fetch it on a background thread. The request carries no
/// browsing data — it is a plain download of a public list — and a failure
/// leaves the previous list in place.
///
/// NOTE: this goes out directly, not through Tor. When the Tor increment
/// lands, route it through the Tor proxy while Tor is active.
fn refresh_feed_in_background(dir: PathBuf) {
    if std::env::var_os("ILLINOR_NO_FEED_REFRESH").is_some() {
        return;
    }
    let cache = dir.join("blocklist-feed.txt");
    let fresh = std::fs::metadata(&cache)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| SystemTime::now().duration_since(t).ok())
        .map(|age| age < Duration::from_secs(24 * 60 * 60))
        .unwrap_or(false);
    if fresh {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("illinor-feed".into())
        .spawn(move || {
            let output = std::process::Command::new("curl")
                .args([
                    "--fail",
                    "--silent",
                    "--location",
                    "--proto",
                    "=https",
                    "--proto-redir",
                    "=https",
                    "--max-time",
                    "60",
                    "--max-filesize",
                    "33554432",
                    crate::blocklist::FEED_URL,
                ])
                .output();
            let body = match output {
                Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout).into_owned(),
                Ok(out) => {
                    eprintln!("[illinor-shield] feed download failed ({})", out.status);
                    return;
                }
                Err(e) => {
                    eprintln!("[illinor-shield] feed download unavailable: {e}");
                    return;
                }
            };
            let Some(shield) = SHIELD.get() else { return };
            match shield.blocklist.apply_feed(&body) {
                Ok(count) => {
                    // Write-then-rename so a crash never leaves half a list.
                    let tmp = cache.with_extension("txt.tmp");
                    if std::fs::write(&tmp, &body).is_ok() {
                        let _ = std::fs::rename(&tmp, &cache);
                    }
                    eprintln!("[illinor-shield] phishing feed updated: {count} entries");
                }
                Err(e) => eprintln!("[illinor-shield] feed rejected: {e}"),
            }
        });
    if let Err(e) = spawned {
        eprintln!("[illinor-shield] could not start feed refresh: {e}");
    }
}
