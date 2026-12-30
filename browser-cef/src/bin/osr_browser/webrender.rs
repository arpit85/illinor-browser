use cef::{
    self, BrowserProcessHandler, ImplBrowserProcessHandler, WrapBrowserProcessHandler, rc::Rc, *,
};
use cef::{ImplRequestContextHandler, RequestContextHandler, WrapRequestContextHandler};
use std::cell::RefCell;

#[derive(Clone)]
pub struct OsrApp {}

impl OsrApp {
    pub fn new() -> Self {
        Self {}
    }
}

wrap_app! {
    pub(crate) struct AppBuilder {
        app: OsrApp,
    }

    impl App {
        fn on_before_command_line_processing(
            &self,
            _process_type: Option<&cef::CefStringUtf16>,
            command_line: Option<&mut cef::CommandLine>,
        ) {
            let Some(command_line) = command_line else {
                return;
            };

            command_line.append_switch(Some(&"no-startup-window".into()));
            command_line.append_switch(Some(&"noerrdialogs".into()));
            command_line.append_switch(Some(&"hide-crash-restore-bubble".into()));
            command_line.append_switch(Some(&"use-mock-keychain".into()));
            command_line.append_switch(Some(&"enable-logging=stderr".into()));
            // Remote debugging lets any local process read and drive every
            // tab, so it is strictly opt-in for development:
            //   ILLINOR_DEVTOOLS_PORT=9229
            if let Some(port) = std::env::var("ILLINOR_DEVTOOLS_PORT")
                .ok()
                .and_then(|p| p.parse::<u16>().ok())
                .filter(|p| *p >= 1024)
            {
                eprintln!("[illinor-osr] DEVELOPMENT: remote debugging on 127.0.0.1:{port}");
                command_line.append_switch_with_value(
                    Some(&"remote-debugging-port".into()),
                    Some(&port.to_string().as_str().into()),
                );
            }
        }

        fn browser_process_handler(&self) -> Option<cef::BrowserProcessHandler> {
            Some(BrowserProcessHandlerBuilder::build(
                OsrBrowserProcessHandler::new(),
            ))
        }
    }
}

impl AppBuilder {
    pub(crate) fn build(app: OsrApp) -> cef::App {
        Self::new(app)
    }
}

#[derive(Clone)]
pub struct OsrBrowserProcessHandler {
    is_cef_ready: RefCell<bool>,
}

impl OsrBrowserProcessHandler {
    pub fn new() -> Self {
        Self {
            is_cef_ready: RefCell::new(false),
        }
    }
}

wrap_browser_process_handler! {
    pub(crate) struct BrowserProcessHandlerBuilder {
        handler: OsrBrowserProcessHandler,
    }

    impl BrowserProcessHandler {
        fn on_context_initialized(&self) {
            *self.handler.is_cef_ready.borrow_mut() = true;
        }

        /// Someone launched a second copy on this profile: bring this one
        /// forward instead of letting Chromium open its own window.
        fn on_already_running_app_relaunch(
            &self,
            _command_line: Option<&mut CommandLine>,
            _current_directory: Option<&CefString>,
        ) -> ::std::os::raw::c_int {
            eprintln!("[illinor-profile] second launch, focusing this window");
            crate::tabs_osr::defer(crate::ui::focus_window);
            1
        }

        fn on_before_child_process_launch(&self, command_line: Option<&mut CommandLine>) {
            let Some(command_line) = command_line else {
                return;
            };

            // NOTE: the example's disable-web-security / allow-running-insecure-content /
            // ignore-certificate-errors / ignore-ssl-errors switches are deliberately
            // NOT ported. Illinor enforces security in its own request handlers
            // (HTTPS-only guard, phishing blocklist, tracker blocking).
            command_line.append_switch(Some(&"disable-session-crashed-bubble".into()));
            command_line.append_switch(Some(&"enable-logging=stderr".into()));
        }
    }
}

impl BrowserProcessHandlerBuilder {
    pub(crate) fn build(handler: OsrBrowserProcessHandler) -> BrowserProcessHandler {
        Self::new(handler)
    }
}

#[derive(Clone)]
pub struct OsrRenderHandler {
    /// Scale at creation; the live value is `ui::scale()`.
    #[allow(dead_code)]
    device_scale_factor: f32,
    size: std::rc::Rc<RefCell<winit::dpi::LogicalSize<f32>>>,
    /// 0 = content browser, 1 = chrome (toolbar) browser.
    pub slot: u8,
    /// Tab id (content slots only); paint output is keyed by this.
    pub tab_id: u64,
    _device: wgpu::Device,
    _queue: wgpu::Queue,
}

impl OsrRenderHandler {
    pub fn new(
        _device: wgpu::Device,
        _queue: wgpu::Queue,
        device_scale_factor: f32,
        size: winit::dpi::LogicalSize<f32>,
        slot: u8,
        tab_id: u64,
    ) -> (Self, std::rc::Rc<RefCell<winit::dpi::LogicalSize<f32>>>) {
        let size = std::rc::Rc::new(RefCell::new(size));
        (
            Self {
                size: size.clone(),
                device_scale_factor,
                slot,
                tab_id,
                _device,
                _queue,
            },
            size,
        )
    }
}

wrap_render_handler! {
    pub struct RenderHandlerBuilder {
        handler: OsrRenderHandler,
    }

    impl RenderHandler {
        fn view_rect(&self, _browser: Option<&mut Browser>, rect: Option<&mut Rect>) {
            if let Some(rect) = rect {
                let size = self.handler.size.borrow();
                // size must be non-zero
                if size.width > 0.0 && size.height > 0.0 {
                    rect.width = size.width as _;
                    rect.height = size.height as _;
                }
            }
        }

        fn screen_info(
            &self,
            _browser: Option<&mut Browser>,
            screen_info: Option<&mut ScreenInfo>,
        ) -> ::std::os::raw::c_int {
            if let Some(screen_info) = screen_info {
                screen_info.device_scale_factor = crate::ui::scale();
                return true as _;
            }
            false as _
        }

        /// View → screen coordinates (DIP). Chromium needs this to place
        /// native context menus and `<select>` popups under the cursor.
        fn screen_point(
            &self,
            _browser: Option<&mut Browser>,
            view_x: ::std::os::raw::c_int,
            view_y: ::std::os::raw::c_int,
            screen_x: Option<&mut ::std::os::raw::c_int>,
            screen_y: Option<&mut ::std::os::raw::c_int>,
        ) -> ::std::os::raw::c_int {
            let (Some(screen_x), Some(screen_y)) = (screen_x, screen_y) else {
                return false as _;
            };
            let (ox, oy) = WINDOW_ORIGIN.get();
            // Content views sit below the toolbar strip.
            let top = if self.handler.slot == 0 { crate::ui::chrome_height() } else { 0.0 };
            *screen_x = (ox + view_x as f32).round() as _;
            *screen_y = (oy + top + view_y as f32).round() as _;
            true as _
        }

        /// A `<select>` list or similar popup widget opened or closed. It is
        /// painted separately (PET_POPUP) and composited over the page.
        fn on_popup_show(&self, _browser: Option<&mut Browser>, show: ::std::os::raw::c_int) {
            let owner = (self.handler.slot, self.handler.tab_id);
            if debug_dump_enabled() {
                eprintln!("[illinor-osr] popup show={show} owner={owner:?}");
            }
            POPUP.with_borrow_mut(|p| {
                if show != 0 {
                    *p = Some(PopupLayer { owner, rect: None, bind_group: None });
                } else if p.as_ref().map(|l| l.owner == owner).unwrap_or(false) {
                    *p = None;
                }
            });
            mark_dirty();
        }

        fn on_popup_size(&self, _browser: Option<&mut Browser>, rect: Option<&Rect>) {
            let Some(rect) = rect else { return };
            let owner = (self.handler.slot, self.handler.tab_id);
            POPUP.with_borrow_mut(|p| {
                let layer = p.get_or_insert(PopupLayer { owner, rect: None, bind_group: None });
                if layer.owner == owner {
                    layer.rect = Some((rect.x, rect.y, rect.width, rect.height));
                }
            });
            mark_dirty();
        }

        /// Where the text being composed sits, so the input-method candidate
        /// window can open beside it.
        fn on_ime_composition_range_changed(
            &self,
            _browser: Option<&mut Browser>,
            _selected_range: Option<&Range>,
            character_bounds: Option<&[Rect]>,
        ) {
            let Some(r) = character_bounds.and_then(|b| b.last()) else {
                return;
            };
            let top = if self.handler.slot == 0 { crate::ui::chrome_height() } else { 0.0 };
            crate::ui::set_ime_caret(r.x as f32, top + r.y as f32, r.width as f32, r.height as f32);
        }

        #[cfg(all(
            any(target_os = "macos", target_os = "windows", target_os = "linux"),
            feature = "accelerated_osr"
        ))]
        fn on_accelerated_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            info: Option<&AcceleratedPaintInfo>,
        ) {
            let Some(info) = info else { return };
            if self.handler.slot == 0 && !crate::tabs_osr::exists(self.handler.tab_id) {
                return; // late frame from a tab that was just closed
            }

            let slot = self.handler.slot as usize;
            if !ACCEL_LOGGED[slot].swap(true, std::sync::atomic::Ordering::SeqCst) {
                eprintln!("[illinor-osr] accelerated paint path active (slot {slot})");
            }

            let src_texture = {
                use cef::osr_texture_import::shared_texture_handle::SharedTextureHandle;

                if type_ != PaintElementType::default() {
                    return;
                }

                let shared_handle = SharedTextureHandle::new(info);
                if let SharedTextureHandle::Unsupported = shared_handle {
                    eprintln!("Platform does not support accelerated painting");
                    return;
                }

                // SAFETY: CEF keeps this frame valid for the callback. This example
                // assumes CEF and wgpu use the same GPU/driver.
                match unsafe {
                    shared_handle.import_texture(&self.handler._device, &self.handler._queue)
                } {
                    Ok(texture) => texture,
                    Err(e) => {
                        eprintln!("Failed to import shared texture: {:?}", e);
                        return;
                    }
                }
            };

            let sampler = self
                .handler
                ._device
                .create_sampler(&wgpu::SamplerDescriptor {
                    address_mode_u: wgpu::AddressMode::ClampToEdge,
                    address_mode_v: wgpu::AddressMode::ClampToEdge,
                    address_mode_w: wgpu::AddressMode::ClampToEdge,
                    mag_filter: wgpu::FilterMode::Linear,
                    min_filter: wgpu::FilterMode::Linear,
                    mipmap_filter: wgpu::MipmapFilterMode::Linear,
                    ..Default::default()
                });

            let texture_bind_group_layout =
                self.handler
                    ._device
                    .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some("Cef Texture Bind Group Layout"),
                        entries: &[
                            wgpu::BindGroupLayoutEntry {
                                binding: 0,
                                visibility: wgpu::ShaderStages::FRAGMENT,
                                ty: wgpu::BindingType::Texture {
                                    multisampled: false,
                                    view_dimension: wgpu::TextureViewDimension::D2,
                                    sample_type: wgpu::TextureSampleType::Float {
                                        filterable: true,
                                    },
                                },
                                count: None,
                            },
                            wgpu::BindGroupLayoutEntry {
                                binding: 1,
                                visibility: wgpu::ShaderStages::FRAGMENT,
                                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                                count: None,
                            },
                        ],
                    });

            let bind_group = self
                .handler
                ._device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("Cef Texture Bind Group"),
                    layout: &texture_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&src_texture.create_view(
                                &wgpu::TextureViewDescriptor {
                                    label: Some("Cef Texture View"),
                                    ..Default::default()
                                },
                            )),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                    ],
                });

            if self.handler.slot == 0 {
                crate::tabs_osr::CONTENT_TEXTURES.with(|m| {
                    m.borrow_mut().insert(self.handler.tab_id, bind_group);
                });
            } else {
                TEXTURE_CHROME.with_borrow_mut(|texture| {
                    texture.replace(bind_group);
                });
            }
            mark_dirty();
        }

        #[cfg(all(
            any(target_os = "macos", target_os = "windows", target_os = "linux"),
            feature = "accelerated_osr"
        ))]
        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            _dirty_rects: Option<&[Rect]>,
            buffer: *const u8,
            width: ::std::os::raw::c_int,
            height: ::std::os::raw::c_int,
        ) {
            use wgpu::{Extent3d, TextureDescriptor, TextureDimension, TextureUsages};

            if buffer.is_null() || width <= 0 || height <= 0 {
                return;
            }
            // A texture larger than the device limit is a wgpu validation
            // error, which aborts the process.
            let max_dim = self.handler._device.limits().max_texture_dimension_2d;
            if width as u32 > max_dim || height as u32 > max_dim {
                return;
            }
            if self.handler.slot == 0 && !crate::tabs_osr::exists(self.handler.tab_id) {
                return; // late frame from a tab that was just closed
            }

            let buffer_size = width as usize * height as usize * 4; // BGRA format
            let buffer_slice = unsafe { std::slice::from_raw_parts(buffer, buffer_size) };

            if debug_dump_enabled() {
                // Milestone instrumentation (per paint slot)
                let slot = self.handler.slot as usize;
                let n = PAINT_FRAMES[slot].fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                if n == 1 || n % 60 == 0 {
                    eprintln!(
                        "[illinor-osr] CPU paint frame slot={slot} #{n} ({}x{})",
                        width, height
                    );
                }
                // Late capture, time-based (software OSR paints on damage only):
                // dump at most once per 3s so post-interaction state gets caught.
                static LAST_DUMP_MS: std::sync::atomic::AtomicU64 =
                    std::sync::atomic::AtomicU64::new(0);
                let now = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_millis() as u64)
                    .unwrap_or(0);
                let last = LAST_DUMP_MS.load(std::sync::atomic::Ordering::SeqCst);
                if now.saturating_sub(last) > 3000 {
                    LAST_DUMP_MS.store(now, std::sync::atomic::Ordering::SeqCst);
                    use std::io::Write;
                    let (path, txt) = if slot == 0 {
                        (
                            "/tmp/illinor-osr-late-content.bgra",
                            "/tmp/illinor-osr-late-content.txt",
                        )
                    } else {
                        (
                            "/tmp/illinor-osr-late-chrome.bgra",
                            "/tmp/illinor-osr-late-chrome.txt",
                        )
                    };
                    let _ = std::fs::File::create(path).and_then(|mut f| f.write_all(buffer_slice));
                    let _ = std::fs::write(txt, format!("{}x{}", width, height));
                    eprintln!("[illinor-osr] late capture slot={slot} #{n}");
                }
                if !FIRSTFRAME_DUMPED[slot].swap(true, std::sync::atomic::Ordering::SeqCst) {
                    use std::io::Write;
                    let (path, txt) = if slot == 0 {
                        (
                            "/tmp/illinor-osr-firstframe-content.bgra",
                            "/tmp/illinor-osr-firstframe-content.txt",
                        )
                    } else {
                        (
                            "/tmp/illinor-osr-firstframe-chrome.bgra",
                            "/tmp/illinor-osr-firstframe-chrome.txt",
                        )
                    };
                    match std::fs::File::create(path).and_then(|mut f| f.write_all(buffer_slice)) {
                        Ok(()) => {
                            let _ = std::fs::write(txt, format!("{}x{}", width, height));
                            eprintln!(
                                "[illinor-osr] captured first CPU frame slot={slot} {}x{} -> {path}",
                                width, height
                            );
                        }
                        Err(e) => eprintln!("[illinor-osr] frame capture failed: {e}"),
                    }
                }

            }

            // Create texture from CEF paint buffer
            let texture_desc = TextureDescriptor {
                label: Some("CEF Paint Texture"),
                size: Extent3d {
                    width: width as u32,
                    height: height as u32,
                    depth_or_array_layers: 1,
                },
                mip_level_count: 1,
                sample_count: 1,
                dimension: TextureDimension::D2,
                format: wgpu::TextureFormat::Bgra8Unorm,
                usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                view_formats: &[],
            };

            let texture = self.handler._device.create_texture(&texture_desc);

            // Upload the CEF buffer data to the texture
            self.handler._queue.write_texture(
                wgpu::TexelCopyTextureInfo {
                    texture: &texture,
                    mip_level: 0,
                    origin: wgpu::Origin3d::ZERO,
                    aspect: wgpu::TextureAspect::All,
                },
                buffer_slice,
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(4 * width as u32),
                    rows_per_image: Some(height as u32),
                },
                texture_desc.size,
            );

            // Create sampler
            let sampler = self
                .handler
                ._device
                .create_sampler(&wgpu::SamplerDescriptor {
                    address_mode_u: wgpu::AddressMode::ClampToEdge,
                    address_mode_v: wgpu::AddressMode::ClampToEdge,
                    address_mode_w: wgpu::AddressMode::ClampToEdge,
                    mag_filter: wgpu::FilterMode::Linear,
                    min_filter: wgpu::FilterMode::Linear,
                    mipmap_filter: wgpu::MipmapFilterMode::Linear,
                    ..Default::default()
                });

            // Create bind group layout (matching the existing one)
            let texture_bind_group_layout =
                self.handler
                    ._device
                    .create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                        label: Some("CEF Texture Bind Group Layout Linux"),
                        entries: &[
                            wgpu::BindGroupLayoutEntry {
                                binding: 0,
                                visibility: wgpu::ShaderStages::FRAGMENT,
                                ty: wgpu::BindingType::Texture {
                                    multisampled: false,
                                    view_dimension: wgpu::TextureViewDimension::D2,
                                    sample_type: wgpu::TextureSampleType::Float {
                                        filterable: true,
                                    },
                                },
                                count: None,
                            },
                            wgpu::BindGroupLayoutEntry {
                                binding: 1,
                                visibility: wgpu::ShaderStages::FRAGMENT,
                                ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                                count: None,
                            },
                        ],
                    });

            // Create bind group
            let bind_group = self
                .handler
                ._device
                .create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("CEF Texture Bind Group Linux"),
                    layout: &texture_bind_group_layout,
                    entries: &[
                        wgpu::BindGroupEntry {
                            binding: 0,
                            resource: wgpu::BindingResource::TextureView(&texture.create_view(
                                &wgpu::TextureViewDescriptor {
                                    label: Some("CEF Texture View Linux"),
                                    ..Default::default()
                                },
                            )),
                        },
                        wgpu::BindGroupEntry {
                            binding: 1,
                            resource: wgpu::BindingResource::Sampler(&sampler),
                        },
                    ],
                });

            // Popup widgets go to their own layer, never over the page.
            if type_ != PaintElementType::default() {
                let owner = (self.handler.slot, self.handler.tab_id);
                POPUP.with_borrow_mut(|p| {
                    if let Some(layer) = p.as_mut().filter(|l| l.owner == owner) {
                        if debug_dump_enabled() {
                            eprintln!("[illinor-osr] popup painted {width}x{height} at {:?}", layer.rect);
                        }
                        layer.bind_group = Some(bind_group);
                    }
                });
                mark_dirty();
                return;
            }

            // Update the global texture
            if self.handler.slot == 0 {
                crate::tabs_osr::CONTENT_TEXTURES.with(|m| {
                    m.borrow_mut().insert(self.handler.tab_id, bind_group);
                });
            } else {
                TEXTURE_CHROME.with_borrow_mut(|texture| {
                    texture.replace(bind_group);
                });
            }
            mark_dirty();
        }
    }
}

impl RenderHandlerBuilder {
    pub fn build(handler: OsrRenderHandler) -> RenderHandler {
        Self::new(handler)
    }
}

thread_local! {
    pub static TEXTURE_CHROME: RefCell<Option<wgpu::BindGroup>> = const { RefCell::new(None) };
    /// Top-left of the window's content area on screen, in logical pixels.
    static WINDOW_ORIGIN: std::cell::Cell<(f32, f32)> = const { std::cell::Cell::new((0.0, 0.0)) };
}

/// An open popup widget (`<select>` list, date picker, …).
struct PopupLayer {
    /// (slot, tab id) of the browser that opened it.
    owner: (u8, u64),
    /// Position and size in the owner's view coordinates (logical px).
    rect: Option<(i32, i32, i32, i32)>,
    bind_group: Option<wgpu::BindGroup>,
}

thread_local! {
    static POPUP: RefCell<Option<PopupLayer>> = const { RefCell::new(None) };
}

/// The popup to composite over browser (`slot`, `tab_id`), if one is open
/// and painted: its view-space rect and texture.
pub fn popup_layer(slot: u8, tab_id: u64) -> Option<((i32, i32, i32, i32), wgpu::BindGroup)> {
    POPUP.with_borrow(|p| {
        let layer = p.as_ref().filter(|l| l.owner == (slot, tab_id))?;
        Some((layer.rect?, layer.bind_group.clone()?))
    })
}

/// Drop any popup owned by a tab that is going away.
pub fn clear_popup_for_tab(tab_id: u64) {
    POPUP.with_borrow_mut(|p| {
        if p.as_ref().map(|l| l.owner == (0, tab_id)).unwrap_or(false) {
            *p = None;
        }
    });
}

pub fn set_window_origin(x: f32, y: f32) {
    WINDOW_ORIGIN.set((x, y));
}

/// Set whenever something visible changed; the main loop redraws the window
/// only then instead of spinning at the display refresh rate.
static DIRTY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub fn mark_dirty() {
    DIRTY.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub fn take_dirty() -> bool {
    DIRTY.swap(false, std::sync::atomic::Ordering::Relaxed)
}

/// Frame dumps to /tmp + paint logging are opt-in (ILLINOR_OSR_DUMP=1):
/// writing multi-megabyte frames from the paint callback stalls the UI.
fn debug_dump_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("ILLINOR_OSR_DUMP").is_ok())
}

// Milestone instrumentation: log which paint path is active and dump the
// first CPU-painted frame to /tmp so off-screen rendering can be verified.
static ACCEL_LOGGED: [std::sync::atomic::AtomicBool; 2] =
    [const { std::sync::atomic::AtomicBool::new(false) }; 2];
static FIRSTFRAME_DUMPED: [std::sync::atomic::AtomicBool; 2] =
    [const { std::sync::atomic::AtomicBool::new(false) }; 2];
static PAINT_FRAMES: [std::sync::atomic::AtomicU32; 2] =
    [const { std::sync::atomic::AtomicU32::new(0) }; 2];


#[derive(Clone)]
pub struct OsrRequestContextHandler {}

wrap_request_context_handler! {
    pub(crate) struct RequestContextHandlerBuilder {
        handler: OsrRequestContextHandler,
    }

    impl RequestContextHandler {}
}

impl RequestContextHandlerBuilder {
    pub(crate) fn build(handler: OsrRequestContextHandler) -> RequestContextHandler {
        Self::new(handler)
    }
}
