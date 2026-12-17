//! Shared engine state, accessible from CEF callbacks (UI thread) and
//! background tasks (blocklist refresh, Tor). All fields are internally
//! synchronized, so `Engine` is `Send + Sync`.
//!
//! CEF object handles (Browser/BrowserView/Window) are *not* stored here —
//! they live in the UI-thread-only registry in `tabs.rs`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};

use crate::blocklist::Blocklist;
use crate::settings::Settings;

pub struct Engine {
    pub config_dir: PathBuf,
    settings: Mutex<Settings>,
    pub blocklist: Blocklist,
    tracker_hosts: RwLock<HashSet<String>>,
    pub tor_active: AtomicBool,
    next_tab_id: AtomicU64,
}

impl Engine {
    pub fn new(config_dir: PathBuf) -> Self {
        let settings = crate::settings::load(&config_dir);
        let tracker_hosts = crate::tracker::load_hosts(&config_dir);
        let blocklist = Blocklist::load(&config_dir);
        let tor_enabled = settings.tor.enabled;
        Self {
            config_dir,
            settings: Mutex::new(settings),
            blocklist,
            tracker_hosts: RwLock::new(tracker_hosts),
            tor_active: AtomicBool::new(tor_enabled),
            next_tab_id: AtomicU64::new(1),
        }
    }

    pub fn settings(&self) -> Settings {
        self.settings.lock().expect("settings poisoned").clone()
    }

    pub fn with_settings<F: FnOnce(&mut Settings)>(&self, f: F) {
        f(&mut self.settings.lock().expect("settings poisoned"));
    }

    pub fn tracker_blocking(&self) -> bool {
        self.settings.lock().expect("settings poisoned").security.tracker_blocking
    }

    pub fn phishing_protection(&self) -> bool {
        self.settings.lock().expect("settings poisoned").security.phishing_protection
    }

    pub fn is_tracker(&self, host: &str) -> bool {
        if !self.tracker_blocking() {
            return false;
        }
        let hosts = self.tracker_hosts.read().expect("tracker hosts poisoned");
        crate::tracker::is_blocked(&hosts, host)
    }

    pub fn is_blocklisted(&self, host: &str) -> bool {
        if !self.phishing_protection() {
            return false;
        }
        self.blocklist.is_blocked(host)
    }

    pub fn next_tab_id(&self) -> u64 {
        self.next_tab_id.fetch_add(1, Ordering::SeqCst)
    }

    pub fn set_tor_active(&self, active: bool) {
        self.tor_active.store(active, Ordering::SeqCst);
    }
}

static ENGINE: OnceLock<Engine> = OnceLock::new();

pub fn init(config_dir: PathBuf) {
    let _ = ENGINE.set(Engine::new(config_dir));
}

pub fn get() -> &'static Engine {
    ENGINE.get().expect("engine not initialized")
}
