use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::Mutex;

use crate::blocklist::{BlockInfo, Blocklist};
use crate::settings::Settings;
use crate::tabs::{DownloadEntry, TabStore};
use crate::tor::TorManager;

pub struct AppState {
    pub window: tauri::Window,
    pub store: Mutex<TabStore>,
    pub next_id: AtomicU64,
    pub settings: Mutex<Settings>,
    pub config_dir: PathBuf,
    pub tor: TorManager,
    /// Mirrors "Tor tunnel is ready and should be used for new/ rebuilt tabs".
    /// Read by the HTTPS guard (`.onion` exception) and the tab builder (proxy).
    pub tor_active: AtomicBool,
    /// Extra native frame height (points) needed so the webview's DOM viewport
    /// matches CHROME_HEIGHT. Some platform webviews report a viewport that is
    /// shorter than the native frame (observed: 32pt on macOS child webviews);
    /// the chrome UI reports its real `window.innerHeight` and we compensate.
    /// Zero on platforms without the quirk.
    pub chrome_comp: Mutex<f64>,
    /// Offline phishing/malware domain blocklist.
    pub blocklist: Blocklist,
    /// Hosts the user chose to bypass for this session ("continue anyway").
    pub session_allow_hosts: Mutex<HashSet<String>>,
    /// Most recent block per tab id, shown by the internal block page.
    pub last_block: Mutex<HashMap<u64, BlockInfo>>,
    /// Last serialized session, so `maybe_save` only writes on change.
    pub last_session: Mutex<String>,
    /// Download records, newest first.
    pub downloads: Mutex<Vec<DownloadEntry>>,
    pub next_download_id: AtomicU64,
    /// Serializes open-internal-page check-and-create so a double click
    /// can't open the same page twice.
    pub internal_page_lock: Mutex<()>,
    /// Pending web-permission requests (camera/mic/…) awaiting user review.
    pub permissions: crate::permissions::PermissionState,
}

impl AppState {
    pub fn new(window: tauri::Window, config_dir: PathBuf, settings: Settings) -> Self {
        let tor_port = settings.tor.socks_port;
        let blocklist = Blocklist::load(&config_dir);
        Self {
            window,
            store: Mutex::new(TabStore::default()),
            next_id: AtomicU64::new(1),
            settings: Mutex::new(settings),
            config_dir: config_dir.clone(),
            tor: TorManager::new(tor_port),
            tor_active: AtomicBool::new(false),
            chrome_comp: Mutex::new(0.0),
            blocklist,
            session_allow_hosts: Mutex::new(HashSet::new()),
            last_block: Mutex::new(HashMap::new()),
            last_session: Mutex::new(String::new()),
            downloads: Mutex::new(Vec::new()),
            next_download_id: AtomicU64::new(1),
            internal_page_lock: Mutex::new(()),
            permissions: crate::permissions::PermissionState::default(),
        }
    }

    pub fn lock_store(&self) -> std::sync::MutexGuard<'_, TabStore> {
        self.store.lock().expect("tab store poisoned")
    }

    pub fn lock_settings(&self) -> std::sync::MutexGuard<'_, Settings> {
        self.settings.lock().expect("settings poisoned")
    }
}
