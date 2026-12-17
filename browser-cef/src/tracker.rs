//! Tracker-domain list + host matching (ported from the Tauri app).
//!
//! The Tauri version implemented blocking three different ways (one per OS
//! webview). On CEF this collapses to a single cross-platform check applied
//! in `ResourceRequestHandler::OnBeforeResourceLoad` (see `netfilter.rs`).

use std::collections::HashSet;

/// Curated tracker domains; suffix matching covers subdomains too.
const TRACKER_HOSTS: &[&str] = &[
    "doubleclick.net",
    "googlesyndication.com",
    "google-analytics.com",
    "googletagmanager.com",
    "googletagservices.com",
    "googleadservices.com",
    "pagead2.googlesyndication.com",
    "adservice.google.com",
    "facebook.net",
    "connect.facebook.net",
    "ads.twitter.com",
    "analytics.twitter.com",
    "ads.linkedin.com",
    "ads.microsoft.com",
    "advertising.com",
    "adnxs.com",
    "adsrvr.org",
    "amazon-adsystem.com",
    "criteo.com",
    "criteo.net",
    "pubmatic.com",
    "rubiconproject.com",
    "openx.net",
    "casalemedia.com",
    "indexww.com",
    "sharethrough.com",
    "adform.net",
    "bidswitch.net",
    "smartadserver.com",
    "taboola.com",
    "outbrain.com",
    "scorecardresearch.com",
    "quantserve.com",
    "chartbeat.com",
    "moatads.com",
    "doubleverify.com",
    "adsafeprotected.com",
    "hotjar.com",
    "mouseflow.com",
    "fullstory.com",
    "clarity.ms",
    "mixpanel.com",
    "segment.com",
    "segment.io",
    "amplitude.com",
    "braze.com",
    "branch.io",
    "appsflyer.com",
    "adjust.com",
    "sentry.io",
    "nr-data.net",
    "newrelic.com",
];

/// Curated + user-custom (`trackerblock-custom.txt`) tracker hosts.
pub fn load_hosts(config_dir: &std::path::Path) -> HashSet<String> {
    let mut hosts: HashSet<String> =
        TRACKER_HOSTS.iter().map(|s| s.to_string()).collect();
    if let Ok(raw) = std::fs::read_to_string(config_dir.join("trackerblock-custom.txt")) {
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let host = line.split_whitespace().last().unwrap_or("");
            if host.contains('.') {
                hosts.insert(host.to_lowercase());
            }
        }
    }
    hosts
}

/// True if `host` is, or is a subdomain of, a blocked tracker host.
pub fn is_blocked(hosts: &HashSet<String>, host: &str) -> bool {
    let host = host.trim_end_matches('.').to_lowercase();
    let mut candidate = host.as_str();
    loop {
        if hosts.contains(candidate) {
            return true;
        }
        match candidate.split_once('.') {
            Some((_, rest)) => candidate = rest,
            None => return false,
        }
    }
}

/// Extract the lowercased host from an absolute URL string.
pub fn host_of(uri: &str) -> Option<String> {
    url::Url::parse(uri).ok().and_then(|u| u.host_str().map(|h| h.to_lowercase()))
}
