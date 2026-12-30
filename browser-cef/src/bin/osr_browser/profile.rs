//! Where browsing data (cookies, logins, site storage, cache) lives.
//!
//!  - Normal launch: a persistent profile in the per-user app directory, so
//!    sites recognise the browser again after a restart.
//!  - `ILLINOR_PRIVATE=1`: nothing persists. Browsers run in memory and the
//!    scratch directory is deleted on exit.
//!  - `ILLINOR_PROFILE_DIR=/abs/path`: use another profile (testing).
//!
//! The profile directory is readable by the current user only. NOTE: until
//! the app is properly signed, Chromium runs with `use-mock-keychain`, so the
//! cookie file is not protected by the macOS keychain, only by those file
//! permissions.

use cef::*;
use std::path::{Path, PathBuf};

pub struct Profile {
    /// Chromium's root directory (`Settings::root_cache_path`).
    root: PathBuf,
    /// Delete `root` on exit and keep no browsing data.
    private: bool,
}

impl Profile {
    /// Pick and create the profile for this launch.
    pub fn open() -> Self {
        if std::env::var_os("ILLINOR_PRIVATE").is_some() {
            return Self::private();
        }
        let root = std::env::var_os("ILLINOR_PROFILE_DIR")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .unwrap_or_else(|| crate::shield::config_dir().join("cef-profile"));
        match create_user_only_dir(&root) {
            Ok(()) => Self { root, private: false },
            Err(e) => {
                eprintln!(
                    "[illinor-profile] cannot use {}: {e}; nothing will be saved this session",
                    root.display()
                );
                Self::private()
            }
        }
    }

    fn private() -> Self {
        let root =
            std::env::temp_dir().join(format!("illinor-private-{}", std::process::id()));
        if let Err(e) = create_user_only_dir(&root) {
            eprintln!("[illinor-profile] cannot create {}: {e}", root.display());
        }
        Self { root, private: true }
    }

    pub fn root_cache_path(&self) -> CefString {
        CefString::from(self.root.to_string_lossy().as_ref())
    }

    /// Empty means "in memory only" to Chromium.
    pub fn cache_path(&self) -> CefString {
        if self.private {
            CefString::default()
        } else {
            CefString::from(self.root.join("Default").to_string_lossy().as_ref())
        }
    }

    /// Remove the scratch directory of a private session. A persistent
    /// profile is never touched.
    pub fn close(self) {
        if self.private {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }
}

fn create_user_only_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Clear cookies for one site
// ---------------------------------------------------------------------------

/// True when a cookie for `domain` is sent to `host`.
fn cookie_applies(domain: &str, host: &str) -> bool {
    let domain = domain.trim_start_matches('.').to_lowercase();
    !domain.is_empty() && (host == domain || host.ends_with(&format!(".{domain}")))
}

/// Runs its action when the last reference goes away. CEF releases a cookie
/// visitor after the final cookie, and also when there were none at all.
struct OnDone(Option<Box<dyn FnOnce()>>);

impl Drop for OnDone {
    fn drop(&mut self) {
        if let Some(f) = self.0.take() {
            crate::tabs_osr::defer(f);
        }
    }
}

wrap_cookie_visitor! {
    struct ClearSiteCookies {
        host: String,
        _done: std::rc::Rc<OnDone>,
    }

    impl CookieVisitor {
        fn visit(
            &self,
            cookie: Option<&Cookie>,
            _count: ::std::os::raw::c_int,
            _total: ::std::os::raw::c_int,
            delete_cookie: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            if let (Some(cookie), Some(delete)) = (cookie, delete_cookie) {
                if cookie_applies(&cookie.domain.to_string(), &self.host) {
                    *delete = 1;
                }
            }
            1 // keep going
        }
    }
}

wrap_completion_callback! {
    struct CookiesFlushed {
        _done: std::rc::Rc<OnDone>,
    }

    impl CompletionCallback {
        fn on_complete(&self) {}
    }
}

/// Delete every cookie that `host` can see, then run `done` once the
/// deletions have been written.
pub fn clear_site_cookies(host: &str, done: impl FnOnce() + 'static) -> bool {
    let Some(manager) = cookie_manager_get_global_manager(None) else {
        return false;
    };
    let after_visit = {
        let manager = manager.clone();
        move || {
            let flushed = std::rc::Rc::new(OnDone(Some(Box::new(done))));
            manager.flush_store(Some(&mut CookiesFlushed::new(flushed)));
        }
    };
    let guard = std::rc::Rc::new(OnDone(Some(Box::new(after_visit))));
    let mut visitor = ClearSiteCookies::new(host.to_lowercase(), guard);
    manager.visit_all_cookies(Some(&mut visitor)) != 0
}

#[cfg(test)]
mod tests {
    use super::cookie_applies;

    #[test]
    fn matches_host_and_parent_domains_only() {
        assert!(cookie_applies(".example.com", "www.example.com"));
        assert!(cookie_applies("www.example.com", "www.example.com"));
        assert!(!cookie_applies("other.example.com", "www.example.com"));
        assert!(!cookie_applies("ample.com", "example.com"));
        assert!(!cookie_applies("", "example.com"));
    }
}
