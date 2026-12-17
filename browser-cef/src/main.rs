//! Illinor Browser — OSR Stage 1 probe.
//!
//! Validates that an off-screen (windowless) Chromium browser produces paint
//! frames in this environment, before building the full wgpu/winit display.
//! Creates one OSR browser, counts `on_paint` callbacks for a few seconds,
//! then quits and reports the frame count.

mod mac;

use cef::*;
use std::sync::atomic::{AtomicU32, Ordering};

static FRAME_COUNT: AtomicU32 = AtomicU32::new(0);

wrap_render_handler! {
    struct ProbeRenderHandler;

    impl RenderHandler {
        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            _type: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: i32,
            height: i32,
        ) {
            let n = FRAME_COUNT.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                let sample = if width > 0 && height > 0 && !buffer.is_null() {
                    let b = unsafe { std::slice::from_raw_parts(buffer, 4) };
                    format!("{:02x?} (BGRA)", b)
                } else {
                    "null/empty".to_string()
                };
                eprintln!("[osr-probe] FIRST FRAME {}x{} sample={}", width, height, sample);
            }
            if n % 30 == 0 {
                eprintln!("[osr-probe] {} frames painted", n);
            }
        }
    }
}

wrap_client! {
    struct ProbeClient;

    impl Client {
        fn render_handler(&self) -> Option<RenderHandler> {
            Some(ProbeRenderHandler::new())
        }
    }
}

wrap_app! {
    struct ProbeApp;

    impl App {
        fn browser_process_handler(&self) -> Option<BrowserProcessHandler> {
            Some(ProbeBrowserProcessHandler::new())
        }
    }
}

wrap_browser_process_handler! {
    struct ProbeBrowserProcessHandler;

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            eprintln!("[osr-probe] CEF context initialized");
            // OSR browser is created via a delayed task once the message loop
            // is running; creating it synchronously during init crashed CEF/V8.
        }
    }
}

wrap_task! {
    struct CreateOsrBrowser;

    impl Task {
        fn execute(&self) {
            let window_info = WindowInfo {
                windowless_rendering_enabled: 1,
                ..Default::default()
            };
            let bsettings = BrowserSettings {
                windowless_frame_rate: 30,
                ..Default::default()
            };
            let mut client = Some(ProbeClient::new());
            let url = CefString::from("about:blank");
            let browser = browser_host_create_browser_sync(
                Some(&window_info),
                client.as_mut(),
                Some(&url),
                Some(&bsettings),
                None,
                None,
            );
            match browser {
                Some(_) => eprintln!("[osr-probe] OSR browser created"),
                None => eprintln!("[osr-probe] OSR browser creation FAILED"),
            }
        }
    }
}

wrap_task! {
    struct QuitProbe;

    impl Task {
        fn execute(&self) {
            eprintln!(
                "[osr-probe] DONE — {} frames painted total",
                FRAME_COUNT.load(Ordering::SeqCst)
            );
            quit_message_loop();
        }
    }
}

#[cfg(target_os = "macos")]
type Library = library_loader::LibraryLoader;
#[cfg(not(target_os = "macos"))]
struct Library;

fn load_cef() -> Library {
    #[cfg(target_os = "macos")]
    let library = {
        let loader = library_loader::LibraryLoader::new(&std::env::current_exe().unwrap(), false);
        assert!(loader.load());
        loader
    };
    #[cfg(not(target_os = "macos"))]
    let library = Library;

    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);

    #[cfg(target_os = "macos")]
    crate::mac::setup_application();

    library
}

fn main() -> anyhow::Result<()> {
    let _library = load_cef();
    let args = cef::args::Args::new();
    let Some(cmd_line) = args.as_cmd_line() else {
        anyhow::bail!("failed to parse command line");
    };
    run_main(args.as_main_args(), &cmd_line);
    Ok(())
}

fn run_main(main_args: &MainArgs, cmd_line: &CommandLine) {
    let switch = CefString::from("type");
    let is_browser_process = cmd_line.has_switch(Some(&switch)) != 1;
    let ret = execute_process(Some(main_args), None, std::ptr::null_mut());
    if is_browser_process {
        assert_eq!(ret, -1, "cannot execute browser process");
    } else {
        assert!(ret >= 0, "cannot execute non-browser process");
        return;
    }

    let mut app = ProbeApp::new();
    let root_cache_path = CefString::from("/tmp/illinor-osr-probe-cache");
    let cef_settings = Settings {
        windowless_rendering_enabled: 1,
        external_message_pump: 1,
        no_sandbox: 1,
        root_cache_path,
        ..Default::default()
    };
    assert_eq!(
        initialize(
            Some(main_args),
            Some(&cef_settings),
            Some(&mut app),
            std::ptr::null_mut(),
        ),
        1,
        "CEF initialization failed",
    );

    #[cfg(target_os = "macos")]
    let _delegate = crate::mac::setup_app_delegate();

    // Create the OSR browser once the loop is up.
    let mut create = CreateOsrBrowser::new();
    post_delayed_task(ThreadId::UI, Some(&mut create), 100);

    // Pump CEF manually (external_message_pump = true), mirroring the OSR example.
    let start = std::time::Instant::now();
    loop {
        do_message_loop_work();
        if start.elapsed().as_secs() >= 5 {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }

    eprintln!(
        "[osr-probe] DONE — {} frames painted total",
        FRAME_COUNT.load(Ordering::SeqCst)
    );
    shutdown();
}
