//! Illinor Browser — embedded Chromium engine proof-of-concept (Phase 1).
//!
//! Loads a web page in an embedded Chromium window (via CEF) and, once the
//! page has loaded, runs an EME/DRM capability probe that reports whether
//! Widevine / FairPlay / PlayReady key systems are available.
//!
//! Usage:
//!   illinor-engine-poc [--url=https://example.com]
//!
//! On macOS the app must be run from its .app bundle (see README.md) because
//! Chromium needs the helper app for subprocesses.

mod app;
mod client;
mod probe;

#[cfg(target_os = "macos")]
mod mac;

use cef::*;

/// Page loaded when no `--url` is given. Shaka Player's demo page is a
/// well-known EME test bed.
const DEFAULT_URL: &str = "https://shaka-player-demo.appspot.com/";

#[cfg(target_os = "macos")]
type Library = library_loader::LibraryLoader;

#[cfg(not(target_os = "macos"))]
struct Library;

/// Loads the Chromium framework and initializes the CEF API version.
fn load_cef() -> Library {
    #[cfg(target_os = "macos")]
    let library = {
        let loader = library_loader::LibraryLoader::new(&std::env::current_exe().unwrap(), false);
        assert!(loader.load());
        loader
    };
    #[cfg(not(target_os = "macos"))]
    let library = Library;

    // Initialize the CEF API version.
    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);

    #[cfg(target_os = "macos")]
    crate::mac::setup_application();

    library
}

fn main() -> anyhow::Result<()> {
    let _library = load_cef();

    let args = cef::args::Args::new();
    let Some(cmd_line) = args.as_cmd_line() else {
        anyhow::bail!("failed to parse command line arguments");
    };

    run_main(args.as_main_args(), &cmd_line);
    Ok(())
}

/// CEF process dispatch: the browser process initializes CEF and runs the
/// message loop; renderer/gpu/utility processes just execute and exit.
fn run_main(main_args: &MainArgs, cmd_line: &CommandLine) {
    let switch = CefString::from("type");
    let is_browser_process = cmd_line.has_switch(Some(&switch)) != 1;

    let ret = execute_process(Some(main_args), None, std::ptr::null_mut());

    if is_browser_process {
        assert_eq!(ret, -1, "cannot execute browser process");
    } else {
        let process_type = CefString::from(&cmd_line.switch_value(Some(&switch)));
        println!("launch process {process_type}");
        assert!(ret >= 0, "cannot execute non-browser process");
        return;
    }

    let mut poc_app = app::PocApp::new();

    let settings = Settings {
        no_sandbox: 1,
        ..Default::default()
    };
    assert_eq!(
        initialize(
            Some(main_args),
            Some(&settings),
            Some(&mut poc_app),
            std::ptr::null_mut(),
        ),
        1,
        "CEF initialization failed",
    );

    // Keep the application delegate alive for the whole run.
    #[cfg(target_os = "macos")]
    let _delegate = crate::mac::setup_app_delegate();

    run_message_loop();

    shutdown();
}

pub fn default_url() -> &'static str {
    DEFAULT_URL
}
