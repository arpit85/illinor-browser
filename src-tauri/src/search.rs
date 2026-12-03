//! Address-bar input resolution: URL vs. internal page vs. web search.

use url::Url;

use crate::settings::Settings;

pub enum Resolved {
    External(Url),
    /// (file inside frontendDist, display URL shown in the address bar)
    Internal(&'static str, &'static str),
}

pub fn resolve(settings: &Settings, tor_active: bool, input: &str) -> Result<Resolved, String> {
    let q = input.trim();
    if q.is_empty() {
        return Err("Enter a URL or a search term".into());
    }

    match q {
        "illinor://newtab" => return Ok(Resolved::Internal("newtab.html", "illinor://newtab")),
        "illinor://settings" => {
            return Ok(Resolved::Internal("settings.html", "illinor://settings"))
        }
        "illinor://downloads" => {
            return Ok(Resolved::Internal("downloads.html", "illinor://downloads"))
        }
        "illinor://bookmarks" => {
            return Ok(Resolved::Internal("bookmarks.html", "illinor://bookmarks"))
        }
        "illinor://history" => {
            return Ok(Resolved::Internal("history.html", "illinor://history"))
        }
        _ => {}
    }

    if let Ok(mut url) = Url::parse(q) {
        return match url.scheme() {
            "https" => Ok(Resolved::External(url)),
            "http" => {
                let host = url.host_str().unwrap_or_default();
                let localhost = host == "localhost"
                    || host == "127.0.0.1"
                    || host == "::1"
                    || host.ends_with(".localhost");
                if tor_active && host.ends_with(".onion") {
                    // Onion services authenticate and encrypt end-to-end via Tor.
                    Ok(Resolved::External(url))
                } else if cfg!(debug_assertions) && localhost {
                    Ok(Resolved::External(url))
                } else {
                    url.set_scheme("https")
                        .map_err(|_| "Could not upgrade URL to HTTPS".to_string())?;
                    Ok(Resolved::External(url))
                }
            }
            scheme => Err(format!(
                "Blocked scheme “{scheme}://” — Illinor only allows HTTPS connections"
            )),
        };
    }

    if looks_like_domain(q) {
        let url = Url::parse(&format!("https://{q}"))
            .map_err(|e| format!("Invalid address: {e}"))?;
        return Ok(Resolved::External(url));
    }

    let engine = settings
        .search_engines
        .iter()
        .find(|e| e.name == settings.default_search_engine)
        .or_else(|| settings.search_engines.first())
        .ok_or_else(|| "No search engine is configured".to_string())?;
    let encoded: String = url::form_urlencoded::byte_serialize(q.as_bytes()).collect();
    let url = Url::parse(&engine.template.replace("%s", &encoded))
        .map_err(|e| format!("Search engine template produced an invalid URL: {e}"))?;
    Ok(Resolved::External(url))
}

fn looks_like_domain(q: &str) -> bool {
    !q.chars().any(char::is_whitespace)
        && q.contains('.')
        && q.chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-_:~/?#[]@!$&'()*+,;=%".contains(c))
}
