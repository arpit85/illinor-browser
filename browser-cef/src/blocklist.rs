//! Offline phishing/malware domain protection (core ported from the Tauri
//! app; the Tauri `check`/`refresh` commands are replaced by engine code).
//!
//! Checking is purely local — no browsing data ever leaves the machine.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::SystemTime;

/// Community phishing-domain blocklist (hostfile format).
pub const FEED_URL: &str =
    "https://malware-filter.gitlab.io/malware-filter/phishing-filter-hosts.txt";

/// Built-in seed entries. The two `*.test` domains let users verify the
/// protection works without visiting anything dangerous.
const SEED: &[&str] = &["malware.test", "phishing.test"];

#[derive(Default)]
pub struct Blocklist {
    downloaded: RwLock<HashSet<String>>,
    custom: RwLock<HashSet<String>>,
    updated_unix: RwLock<Option<u64>>,
}

impl Blocklist {
    pub fn load(config_dir: &Path) -> Self {
        let bl = Self::default();
        let cache = cache_path(config_dir);
        *bl.downloaded.write().expect("blocklist poisoned") = read_hosts_file(&cache);
        *bl.custom.write().expect("blocklist poisoned") = read_hosts_file(&custom_path(config_dir));
        *bl.updated_unix.write().expect("blocklist poisoned") = std::fs::metadata(&cache)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        bl
    }

    /// Match the host and each parent domain (evil.example.com -> example.com).
    pub fn is_blocked(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_lowercase();
        if host.is_empty() {
            return false;
        }
        let mut candidate = host.as_str();
        loop {
            if SEED.contains(&candidate)
                || self.downloaded.read().expect("blocklist poisoned").contains(candidate)
                || self.custom.read().expect("blocklist poisoned").contains(candidate)
            {
                return true;
            }
            match candidate.split_once('.') {
                Some((_, rest)) => candidate = rest,
                None => return false,
            }
        }
    }

    pub fn entry_count(&self) -> usize {
        SEED.len()
            + self.downloaded.read().expect("blocklist poisoned").len()
            + self.custom.read().expect("blocklist poisoned").len()
    }

    /// Swap in a freshly downloaded feed. Failures keep the previous list.
    pub fn apply_feed(&self, body: &str) -> Result<usize, String> {
        let count = parse_hosts(body).len();
        if count < 100 {
            return Err(format!("feed looks truncated ({count} entries)"));
        }
        *self.downloaded.write().expect("blocklist poisoned") = parse_hosts(body);
        *self.updated_unix.write().expect("blocklist poisoned") = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs());
        Ok(count)
    }
}

fn cache_path(config_dir: &Path) -> PathBuf {
    config_dir.join("blocklist-feed.txt")
}

fn custom_path(config_dir: &Path) -> PathBuf {
    config_dir.join("blocklist-custom.txt")
}

pub fn parse_hosts(raw: &str) -> HashSet<String> {
    let mut out = HashSet::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        // Support hostfile format ("127.0.0.1 host") and plain "host" lines.
        let host = line.split_whitespace().last().unwrap_or("");
        let host = host.trim_end_matches('.').to_lowercase();
        if host.contains('.') && host != "localhost" && !host.ends_with(".local") {
            out.insert(host);
        }
    }
    out
}

fn read_hosts_file(path: &Path) -> HashSet<String> {
    std::fs::read_to_string(path)
        .map(|raw| parse_hosts(&raw))
        .unwrap_or_default()
}
