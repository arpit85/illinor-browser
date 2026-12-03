mod blocklist;
mod bookmarks;
mod guard;
mod history;
mod permissions;
mod plugins;
mod search;
mod session;
mod settings;
mod state;
mod tabs;
mod tor;
mod tracker;

use tauri::menu::{Menu, MenuItemBuilder, SubmenuBuilder};
use tauri::{Emitter, Manager};

use state::AppState;
use tabs::CHROME_HEIGHT;

/// Application menu: native, global shortcuts that work even while web
/// content has focus (unlike the chrome UI's JS key handlers).
fn build_menu(app: &tauri::App) -> tauri::Result<()> {
    let menu = Menu::default(&app.handle())?;
    let item = |id: &str, text: &str, accel: &str| {
        let builder = MenuItemBuilder::with_id(id, text);
        let builder = if accel.is_empty() {
            builder
        } else {
            builder.accelerator(accel)
        };
        builder.build(app)
    };
    let browser = SubmenuBuilder::new(app, "Browser")
        .item(&item("browser.new_tab", "New Tab", "CmdOrCtrl+T")?)
        .item(&item("browser.new_private_tab", "New Private Tab", "CmdOrCtrl+Shift+N")?)
        .item(&item("browser.close_tab", "Close Tab", "CmdOrCtrl+W")?)
        .item(&item("browser.reload", "Reload", "CmdOrCtrl+R")?)
        .item(&item("browser.focus_url", "Focus Address Bar", "CmdOrCtrl+L")?)
        .separator()
        .item(&item("browser.bookmark", "Bookmark This Page", "CmdOrCtrl+D")?)
        .item(&item("browser.bookmarks", "Bookmarks", "CmdOrCtrl+Shift+B")?)
        .item(&item("browser.history", "History", "CmdOrCtrl+Y")?)
        .item(&item("browser.downloads", "Downloads", "CmdOrCtrl+Shift+J")?)
        .item(&item("browser.settings", "Settings", "CmdOrCtrl+,")?)
        .item(&item("browser.check_updates", "Check for Updates…", "")?)
        .separator()
        .item(&item("browser.toggle_tor", "Toggle Tor", "CmdOrCtrl+Shift+T")?)
        .build()?;
    menu.append(&browser)?;
    app.set_menu(menu)?;
    Ok(())
}

fn handle_menu_event(app: &tauri::AppHandle, id: &str) {
    let state = app.state::<AppState>();
    match id {
        "browser.new_tab" => {
            let _ = tabs::create_tab_impl(app, tabs::Target::internal_newtab());
        }
        "browser.new_private_tab" => {
            let _ = tabs::create_tab_impl_opts(app, tabs::Target::internal_newtab(), true);
        }
        "browser.close_tab" => {
            if let Some(id) = state.lock_store().active {
                let _ = tabs::close_tab_impl(app, &state, id);
            }
        }
        "browser.reload" => {
            let label = {
                let store = state.lock_store();
                store
                    .active
                    .and_then(|id| store.map.get(&id).map(|t| t.label.clone()))
            };
            if let Some(wv) = label.and_then(|l| app.get_webview(&l)) {
                let _ = wv.reload();
            }
        }
        "browser.focus_url" => {
            let _ = app.emit("focus-url", ());
        }
        "browser.settings" => {
            let _ = tabs::open_internal_page(app, &state, tabs::Target::internal_settings());
        }
        "browser.downloads" => {
            let _ = tabs::open_internal_page(app, &state, tabs::Target::internal_downloads());
        }
        "browser.bookmarks" => {
            let _ = tabs::open_internal_page(app, &state, tabs::Target::internal_bookmarks());
        }
        "browser.history" => {
            let _ = tabs::open_internal_page(app, &state, tabs::Target::internal_history());
        }
        "browser.bookmark" => {
            let (url, title) = {
                let store = state.lock_store();
                store
                    .active
                    .and_then(|id| store.map.get(&id))
                    .map(|t| (t.display_url.clone(), t.title.clone()))
                    .unwrap_or_default()
            };
            if url.starts_with("https://") {
                bookmarks::add(app, &url, &title);
            }
        }
        "browser.toggle_tor" => {
            let current = state.tor.status();
            let enable = current.state == "off" || current.state == "error";
            let _ = tor::set_enabled(app, &state, enable);
        }
        "browser.check_updates" => {
            let app = app.clone();
            tauri::async_runtime::spawn(async move {
                check_for_updates(app).await;
            });
        }
        _ => {}
    }
}

/// Menu-triggered update check: reports via toast events, and installs
/// automatically when an update is found.
async fn check_for_updates(app: tauri::AppHandle) {
    use tauri_plugin_updater::UpdaterExt;
    let info = |msg: String| {
        let _ = app.emit(
            "guard-event",
            serde_json::json!({"kind": "info", "from": "updater", "to": msg}),
        );
    };
    let updater = match app.updater() {
        Ok(u) => u,
        Err(e) => {
            info(format!("Updater is not configured: {e}"));
            return;
        }
    };
    match updater.check().await {
        Ok(Some(update)) => {
            let version = update.version.clone();
            info(format!("Update available: v{version} — downloading and installing…"));
            let app2 = app.clone();
            let version2 = version.clone();
            let result = update
                .download_and_install(
                    |_chunk, _total| {},
                    move || {
                        let _ = app2.emit(
                            "guard-event",
                            serde_json::json!({"kind": "info", "from": "updater",
                                "to": format!("v{version2} installed — restart Illinor to apply")}),
                        );
                    },
                )
                .await;
            if let Err(e) = result {
                info(format!("Update install failed: {e}"));
            }
        }
        Ok(None) => info("You're up to date.".to_string()),
        Err(e) => info(format!("Update check failed: {e}")),
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Arti's rustls support does not select a process-level crypto provider;
    // install ring explicitly before any TLS code runs.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "warn,arti=info".into()),
        )
        .try_init();

    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            // A plain Window hosts two kinds of child webviews:
            //  - "chrome": the browser UI (tabs strip + navigation bar)
            //  - "tab-N-M": one content webview per browser tab
            let window = tauri::window::WindowBuilder::new(app, "main")
                .title("Illinor Browser")
                .inner_size(1280.0, 840.0)
                .min_inner_size(760.0, 480.0)
                .build()?;

            let config_dir = app
                .path()
                .app_config_dir()
                .unwrap_or_else(|_| std::env::temp_dir().join("illinor-browser"));
            let _ = std::fs::create_dir_all(&config_dir);
            plugins::install_bundled_plugins(&config_dir);

            let settings = settings::load(&config_dir);
            let tor_autostart = settings.tor.enabled;
            let phishing_on = settings.security.phishing_protection;
            let restore_on = settings.security.restore_session;
            app.manage(AppState::new(window.clone(), config_dir, settings));

            let logical: tauri::LogicalSize<f64> =
                window.inner_size()?.to_logical(window.scale_factor()?);
            let mut chrome_builder = tauri::webview::WebviewBuilder::new(
                "chrome",
                tauri::WebviewUrl::App("index.html".into()),
            )
            // App assets must never be served stale from the webview's
            // heuristic disk cache.
            .on_web_resource_request(|_request, response| {
                response.headers_mut().insert(
                    tauri::http::header::CACHE_CONTROL,
                    tauri::http::HeaderValue::from_static("no-store"),
                );
            });
            #[cfg(debug_assertions)]
            {
                chrome_builder = chrome_builder.devtools(true);
            }
            window.add_child(
                chrome_builder,
                tauri::LogicalPosition::new(0.0, 0.0),
                tauri::LogicalSize::new(logical.width, CHROME_HEIGHT),
            )?;

            build_menu(app)?;

            // Restore the previous session, or open a fresh new-tab page.
            let restored = if restore_on {
                session::restore(&app.handle())
            } else {
                0
            };
            if restored == 0 {
                tabs::create_tab_impl(&app.handle(), tabs::Target::internal_newtab())
                    .map_err(|e| e.to_string())?;
            }

            if tor_autostart {
                app.state::<AppState>().tor.start(&app.handle());
            }

            // Compile the tracker-blocking rule list in the background.
            {
                let state = app.state::<AppState>();
                tracker::ensure_started(&app.handle(), &state);
            }

            // Refresh the blocklist now and once a day in the background.
            if phishing_on {
                blocklist::refresh(app.handle().clone());
            }
            let daily = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                let mut interval =
                    tokio::time::interval(std::time::Duration::from_secs(24 * 60 * 60));
                loop {
                    interval.tick().await;
                    let enabled = daily
                        .state::<AppState>()
                        .lock_settings()
                        .security
                        .phishing_protection;
                    if enabled {
                        blocklist::refresh(daily.clone());
                    }
                }
            });

            Ok(())
        })
        .on_menu_event(|app, event| handle_menu_event(app, event.id().0.as_str()))
        .on_window_event(|window, event| {
            match event {
                tauri::WindowEvent::Resized(size) => {
                    let app = window.app_handle();
                    if let Some(state) = app.try_state::<AppState>() {
                        tabs::relayout(&app, &state, *size);
                    }
                }
                // No window-reopen handling yet: exit when the window closes
                // instead of leaving a windowless process behind.
                tauri::WindowEvent::CloseRequested { .. } => {
                    window.app_handle().exit(0);
                }
                _ => {}
            }
        })
        .invoke_handler(tauri::generate_handler![
            tabs::create_tab,
            tabs::create_private_tab,
            tabs::calibrate_chrome,
            tabs::close_tab,
            tabs::activate_tab,
            tabs::navigate,
            tabs::navigate_here,
            tabs::tab_go_back,
            tabs::tab_go_forward,
            tabs::tab_reload,
            tabs::open_settings,
            tabs::open_downloads,
            tabs::open_bookmarks,
            tabs::open_history,
            tabs::list_downloads,
            tabs::clear_downloads,
            tabs::reveal_download,
            tabs::get_block_info,
            tabs::bypass_block,
            tabs::get_browser_state,
            tabs::clear_browsing_data,
            bookmarks::list_bookmarks,
            bookmarks::add_bookmark,
            bookmarks::remove_bookmark,
            bookmarks::is_bookmarked,
            history::list_history,
            history::clear_history,
            permissions::list_site_permissions,
            permissions::set_site_permission,
            permissions::clear_pending_permissions,
            blocklist::blocklist_status,
            blocklist::blocklist_update_now,
            settings::get_settings,
            settings::set_default_search_engine,
            settings::upsert_search_engine,
            settings::remove_search_engine,
            settings::update_security,
            tor::tor_status,
            tor::tor_set_enabled,
            plugins::list_plugins,
            plugins::set_plugin_enabled,
            plugins::plugin_source,
            plugins::plugin_call,
            get_app_info,
        ])
        .run(tauri::generate_context!())
        .expect("error while running Illinor Browser");
}

#[derive(serde::Serialize)]
struct AppInfo {
    version: String,
    config_dir: String,
    plugins_dir: String,
}

#[tauri::command]
fn get_app_info(state: tauri::State<'_, AppState>) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        config_dir: state.config_dir.to_string_lossy().to_string(),
        plugins_dir: plugins::plugins_dir(&state.config_dir)
            .to_string_lossy()
            .to_string(),
    }
}
