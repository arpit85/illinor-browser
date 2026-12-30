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

        fn on_schedule_message_pump_work(&self, delay_ms: i64) {
            crate::pump::schedule(delay_ms);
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

            let started = std::time::Instant::now();
            let slot = self.handler.slot as usize;
            if !ACCEL_LOGGED[slot].swap(true, std::sync::atomic::Ordering::SeqCst) {
                eprintln!("[illinor-osr] accelerated paint path active (slot {slot})");
            }

            let src_texture = {
                use cef::osr_texture_import::shared_texture_handle::SharedTextureHandle;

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

            store_frame(&self.handler, type_, Frame::new(&self.handler._device, src_texture));
            crate::perf::paint(self.handler.slot, 0, started.elapsed());
        }

        #[cfg(all(
            any(target_os = "macos", target_os = "windows", target_os = "linux"),
            feature = "accelerated_osr"
        ))]
        fn on_paint(
            &self,
            _browser: Option<&mut Browser>,
            type_: PaintElementType,
            dirty_rects: Option<&[Rect]>,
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

            let started = std::time::Instant::now();
            let (w, h) = (width as u32, height as u32);
            let is_view = type_ == PaintElementType::default();

            // Same size as the frame we already have: update only the areas
            // Chromium says changed. Otherwise upload everything into a new
            // texture.
            let key = (self.handler.slot, self.handler.tab_id);
            let reused = if is_view {
                FRAMES.with_borrow(|f| {
                    f.get(&key)
                        .filter(|f| f.is_bgra(w, h))
                        .map(|f| f.texture.clone())
                })
            } else {
                None
            };
            let full = [Rect { x: 0, y: 0, width, height }];
            let uploaded = match reused {
                Some(texture) => {
                    let rects = dirty_rects.filter(|r| !r.is_empty()).unwrap_or(&full);
                    let bytes = upload(&self.handler._queue, &texture, buffer_slice, (w, h), rects);
                    mark_dirty();
                    bytes
                }
                None => {
                    let texture = self.handler._device.create_texture(&TextureDescriptor {
                        label: Some("CEF Paint Texture"),
                        size: Extent3d {
                            width: w,
                            height: h,
                            depth_or_array_layers: 1,
                        },
                        mip_level_count: 1,
                        sample_count: 1,
                        dimension: TextureDimension::D2,
                        format: wgpu::TextureFormat::Bgra8Unorm,
                        usage: TextureUsages::TEXTURE_BINDING | TextureUsages::COPY_DST,
                        view_formats: &[],
                    });
                    let bytes = upload(&self.handler._queue, &texture, buffer_slice, (w, h), &full);
                    store_frame(&self.handler, type_, Frame::new(&self.handler._device, texture));
                    bytes
                }
            };
            crate::perf::paint(self.handler.slot, uploaded, started.elapsed());
        }
    }
}

impl RenderHandlerBuilder {
    pub fn build(handler: OsrRenderHandler) -> RenderHandler {
        Self::new(handler)
    }
}

/// The latest picture of one browser, ready to draw.
struct Frame {
    texture: wgpu::Texture,
    bind_group: wgpu::BindGroup,
}

impl Frame {
    fn new(device: &wgpu::Device, texture: wgpu::Texture) -> Self {
        // The layout and sampler never change; build them once.
        thread_local! {
            static SHARED: std::cell::OnceCell<(wgpu::BindGroupLayout, wgpu::Sampler)> =
                const { std::cell::OnceCell::new() };
        }
        let bind_group = SHARED.with(|shared| {
            let (layout, sampler) = shared.get_or_init(|| {
                (
                    device.create_bind_group_layout(&FRAME_LAYOUT),
                    device.create_sampler(&wgpu::SamplerDescriptor {
                        mag_filter: wgpu::FilterMode::Linear,
                        min_filter: wgpu::FilterMode::Linear,
                        ..Default::default()
                    }),
                )
            });
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("CEF Frame"),
                layout,
                entries: &[
                    wgpu::BindGroupEntry {
                        binding: 0,
                        resource: wgpu::BindingResource::TextureView(
                            &texture.create_view(&wgpu::TextureViewDescriptor::default()),
                        ),
                    },
                    wgpu::BindGroupEntry {
                        binding: 1,
                        resource: wgpu::BindingResource::Sampler(sampler),
                    },
                ],
            })
        });
        Self {
            texture,
            bind_group,
        }
    }

    fn is_bgra(&self, w: u32, h: u32) -> bool {
        self.texture.width() == w
            && self.texture.height() == h
            && self.texture.format() == wgpu::TextureFormat::Bgra8Unorm
    }
}

/// Bind group layout of a frame (shared with the render pipeline).
pub const FRAME_LAYOUT: wgpu::BindGroupLayoutDescriptor<'static> =
    wgpu::BindGroupLayoutDescriptor {
        label: Some("CEF Frame Layout"),
        entries: &[
            wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Texture {
                    multisampled: false,
                    view_dimension: wgpu::TextureViewDimension::D2,
                    sample_type: wgpu::TextureSampleType::Float { filterable: true },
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
    };

/// Copy `rects` of a full BGRA page buffer into `texture`. Returns the
/// number of bytes uploaded.
fn upload(
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    buffer: &[u8],
    (w, h): (u32, u32),
    rects: &[Rect],
) -> usize {
    let mut bytes = 0;
    for r in rects {
        // Clamp: a rectangle outside the buffer would be a validation
        // error, which aborts the process.
        let x0 = r.x.clamp(0, w as i32) as u32;
        let y0 = r.y.clamp(0, h as i32) as u32;
        let x1 = r.x.saturating_add(r.width).clamp(0, w as i32) as u32;
        let y1 = r.y.saturating_add(r.height).clamp(0, h as i32) as u32;
        if x1 <= x0 || y1 <= y0 {
            continue;
        }
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture,
                mip_level: 0,
                origin: wgpu::Origin3d { x: x0, y: y0, z: 0 },
                aspect: wgpu::TextureAspect::All,
            },
            buffer,
            wgpu::TexelCopyBufferLayout {
                offset: (y0 as u64 * w as u64 + x0 as u64) * 4,
                bytes_per_row: Some(4 * w),
                rows_per_image: None,
            },
            wgpu::Extent3d {
                width: x1 - x0,
                height: y1 - y0,
                depth_or_array_layers: 1,
            },
        );
        bytes += (x1 - x0) as usize * (y1 - y0) as usize * 4;
    }
    bytes
}

/// Make `frame` the current picture of the handler's page, toolbar or popup.
fn store_frame(handler: &OsrRenderHandler, type_: PaintElementType, frame: Frame) {
    let key = (handler.slot, handler.tab_id);
    if type_ == PaintElementType::default() {
        FRAMES.with_borrow_mut(|f| f.insert(key, frame));
    } else {
        // Popup widgets go to their own layer, never over the page.
        POPUP.with_borrow_mut(|p| {
            if let Some(layer) = p.as_mut().filter(|l| l.owner == key) {
                if debug_dump_enabled() {
                    eprintln!(
                        "[illinor-osr] popup painted {}x{} at {:?}",
                        frame.texture.width(),
                        frame.texture.height(),
                        layer.rect
                    );
                }
                layer.bind_group = Some(frame.bind_group);
            }
        });
    }
    mark_dirty();
}

/// Current picture of a browser: (0, tab id) for pages, (1, 0) for the
/// toolbar.
pub fn frame(slot: u8, tab_id: u64) -> Option<wgpu::BindGroup> {
    FRAMES.with_borrow(|f| f.get(&(slot, tab_id)).map(|f| f.bind_group.clone()))
}

/// Free the picture of a closed tab.
pub fn drop_frame(tab_id: u64) {
    FRAMES.with_borrow_mut(|f| f.remove(&(0, tab_id)));
}

/// Free every picture (shutdown).
pub fn drop_all_frames() {
    FRAMES.with_borrow_mut(|f| f.clear());
}

thread_local! {
    static FRAMES: RefCell<std::collections::HashMap<(u8, u64), Frame>> = RefCell::default();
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

#[cfg(test)]
mod tests {
    use super::*;

    /// Read a BGRA texture back from the GPU.
    fn read_back(device: &wgpu::Device, queue: &wgpu::Queue, t: &wgpu::Texture) -> Vec<u8> {
        let (w, h) = (t.width(), t.height());
        let row = (w * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
        let out = device.create_buffer(&wgpu::BufferDescriptor {
            label: None,
            size: (row * h) as u64,
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut encoder = device.create_command_encoder(&Default::default());
        encoder.copy_texture_to_buffer(
            t.as_image_copy(),
            wgpu::TexelCopyBufferInfo {
                buffer: &out,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(row),
                    rows_per_image: None,
                },
            },
            t.size(),
        );
        queue.submit([encoder.finish()]);
        out.slice(..).map_async(wgpu::MapMode::Read, |r| r.unwrap());
        device.poll(wgpu::PollType::wait_indefinitely()).unwrap();
        let data = out.slice(..).get_mapped_range().unwrap();
        data.chunks(row as usize)
            .flat_map(|r| r[..w as usize * 4].to_vec())
            .collect()
    }

    #[test]
    fn partial_uploads_touch_only_the_changed_areas() {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_without_display_handle());
        let adapter = pollster::block_on(instance.request_adapter(&Default::default())).unwrap();
        let (device, queue) = pollster::block_on(adapter.request_device(&Default::default())).unwrap();
        let (w, h) = (37u32, 23u32);
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: None,
            size: wgpu::Extent3d { width: w, height: h, depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: wgpu::TextureFormat::Bgra8Unorm,
            usage: wgpu::TextureUsages::COPY_DST | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        });
        let rect = |x, y, width, height| Rect { x, y, width, height };
        let old: Vec<u8> = (0..w * h * 4).map(|i| (i % 251) as u8).collect();
        let new: Vec<u8> = old.iter().map(|b| b ^ 0xFF).collect();

        let all = upload(&queue, &texture, &old, (w, h), &[rect(0, 0, w as i32, h as i32)]);
        assert_eq!(all, old.len());
        // Two ordinary areas, one hanging over the bottom-right corner, and
        // two that are entirely outside or empty.
        let rects = [
            rect(3, 2, 5, 4),
            rect(0, 22, 37, 1),
            rect(30, 18, 100, 100),
            rect(-9, -9, 5, 5),
            rect(4, 4, 0, 7),
        ];
        upload(&queue, &texture, &new, (w, h), &rects);

        let got = read_back(&device, &queue, &texture);
        for y in 0..h as i32 {
            for x in 0..w as i32 {
                let changed = rects.iter().any(|r| {
                    x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
                });
                let i = (y as usize * w as usize + x as usize) * 4;
                let want = if changed { &new } else { &old };
                assert_eq!(got[i..i + 4], want[i..i + 4], "pixel {x},{y}");
            }
        }
    }
}
