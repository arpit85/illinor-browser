#[path = "../../blocklist.rs"]
#[allow(dead_code)]
mod blocklist;
mod chrome_osr;
mod dialogs;
#[path = "../../guard.rs"]
#[allow(dead_code)]
mod guard;
mod input;
#[cfg(target_os = "macos")]
mod mac_app;
mod profile;
mod shield;
mod ui;
mod tabs_osr;
#[path = "../../tracker.rs"]
#[allow(dead_code)]
mod tracker;
mod webrender;

use ui::TOOLBAR_HEIGHT;

use cef::{args::Args, *};
use std::{cell::RefCell, process::ExitCode, sync::Arc, time::Duration};
use wgpu::{Backends, CurrentSurfaceTexture, util::DeviceExt};
use winit::{
    application::ApplicationHandler,
    event::WindowEvent,
    event_loop::{ActiveEventLoop, ControlFlow, EventLoop},
    platform::pump_events::{EventLoopExtPumpEvents, PumpStatus},
    window::{Window, WindowAttributes, WindowId},
};

use crate::webrender::{
    OsrApp, OsrRenderHandler, OsrRequestContextHandler, RequestContextHandlerBuilder,
    RenderHandlerBuilder, TEXTURE_CHROME,
};

struct State {
    window: Arc<Window>,
    device: wgpu::Device,
    pipeline: wgpu::RenderPipeline,
    queue: wgpu::Queue,
    size: winit::dpi::PhysicalSize<u32>,
    surface: wgpu::Surface<'static>,
    surface_format: wgpu::TextureFormat,
    quad: Geometry,
}

impl State {
    async fn new(window: Arc<Window>) -> State {
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
            #[cfg(target_os = "windows")]
            backends: Backends::from_comma_list("dx12"),
            #[cfg(target_os = "macos")]
            backends: Backends::from_comma_list("metal"),
            #[cfg(target_os = "linux")]
            backends: Backends::from_comma_list("vulkan"),
            //flags: wgpu::InstanceFlags::debugging(),
            ..wgpu::InstanceDescriptor::new_without_display_handle()
        });
        let adapter = instance
            .request_adapter(&wgpu::RequestAdapterOptions {
                ..Default::default()
            })
            .await
            .unwrap();
        let (device, queue) = adapter
            .request_device(&wgpu::DeviceDescriptor {
                #[cfg(all(target_os = "linux", feature = "accelerated_osr"))]
                required_features: wgpu::Features::VULKAN_EXTERNAL_MEMORY_DMA_BUF,
                required_limits: wgpu::Limits {
                    max_non_sampler_bindings: 2048,
                    ..Default::default()
                },
                ..Default::default()
            })
            .await
            .unwrap();

        let size = window.inner_size();

        let surface = instance.create_surface(window.clone()).unwrap();
        let surface_format = wgpu::TextureFormat::Bgra8Unorm;
        let texture_bind_group_layout =
            device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
                label: Some("Cef Texture Bind Group Layout"),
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
            });
        let shader = device.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("Cef Shader"),
            source: wgpu::ShaderSource::Wgsl(include_str!("shader.wgsl").into()),
        });

        let render_pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
                label: Some("Cef Pipeline Layout"),
                bind_group_layouts: &[Some(&texture_bind_group_layout)],
                immediate_size: 0,
            });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("Cef Render Pipeline"),
            layout: Some(&render_pipeline_layout),
            vertex: wgpu::VertexState {
                module: &shader,
                entry_point: Some("vs_main"),
                buffers: &[Some(Vertex::desc())],
                compilation_options: Default::default(),
            },
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs_main"),
                targets: &[Some(wgpu::ColorTargetState {
                    format: wgpu::TextureFormat::Bgra8Unorm,
                    blend: Some(wgpu::BlendState {
                        color: wgpu::BlendComponent::OVER,
                        alpha: wgpu::BlendComponent::OVER,
                    }),
                    write_mask: wgpu::ColorWrites::ALL,
                })],
                compilation_options: Default::default(),
            }),
            primitive: wgpu::PrimitiveState {
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                strip_index_format: None,
                front_face: wgpu::FrontFace::Cw,
                cull_mode: Some(wgpu::Face::Back),
                polygon_mode: wgpu::PolygonMode::Fill,
                unclipped_depth: false,
                conservative: false,
            },
            depth_stencil: None,
            multisample: wgpu::MultisampleState {
                count: 1,
                mask: !0,
                alpha_to_coverage_enabled: false,
            },
            multiview_mask: None,
            cache: None,
        });
        let quad = Geometry::new(&device);

        let state = State {
            window,
            pipeline,
            device,
            queue,
            size,
            surface,
            surface_format,
            quad,
        };

        state.configure_surface();

        state
    }

    fn get_window(&self) -> &Window {
        &self.window
    }

    fn configure_surface(&self) {
        let surface_config = wgpu::SurfaceConfiguration {
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            format: self.surface_format,
            color_space: wgpu::SurfaceColorSpace::Auto,
            view_formats: vec![self.surface_format],
            alpha_mode: wgpu::CompositeAlphaMode::Auto,
            width: self.size.width,
            height: self.size.height,
            desired_maximum_frame_latency: 2,
            present_mode: wgpu::PresentMode::AutoVsync,
        };
        self.surface.configure(&self.device, &surface_config);
    }

    fn resize(&mut self, new_size: winit::dpi::PhysicalSize<u32>) {
        if new_size.width > 0 && new_size.height > 0 {
            self.size = new_size;
            self.configure_surface();
        }
    }

    fn render(&mut self) {
        let surface_texture = match self.surface.get_current_texture() {
            CurrentSurfaceTexture::Success(success) => success,
            CurrentSurfaceTexture::Suboptimal(suboptimal) => {
                self.configure_surface();
                suboptimal
            }
            _ => return,
        };

        let frame = surface_texture
            .texture
            .create_view(&wgpu::TextureViewDescriptor {
                label: Some("Surface"),
                format: Some(wgpu::TextureFormat::Bgra8Unorm),
                ..Default::default()
            });

        let mut encoder = self
            .device
            .create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("Render Encoder"),
            });
        let w = self.size.width;
        let h = self.size.height;
        if w == 0 || h == 0 {
            self.queue.present(surface_texture);
            return;
        }
        let scale = self.window.scale_factor() as f32;
        // Zero while a page is fullscreen (the toolbar is hidden).
        let chrome_h = ((ui::chrome_height() * scale) as u32).min(h.saturating_sub(1));
        let active = tabs_osr::active_id();
        let content = tabs_osr::content_texture(active);
        let chrome = TEXTURE_CHROME.with_borrow(|t| t.clone());
        // Open popup widgets (`<select>` lists) for the page and the toolbar,
        // as window-space physical rects clamped to the surface.
        let popup_rect = |layer: Option<((i32, i32, i32, i32), wgpu::BindGroup)>, top: u32| {
            let ((x, y, pw, ph), bind_group) = layer?;
            let x0 = (x as f32 * scale).max(0.0).min(w as f32);
            let y0 = (top as f32 + y as f32 * scale).max(0.0).min(h as f32);
            let x1 = ((x + pw) as f32 * scale).max(0.0).min(w as f32);
            let y1 = (top as f32 + (y + ph) as f32 * scale).max(0.0).min(h as f32);
            (x1 - x0 >= 1.0 && y1 - y0 >= 1.0).then_some(((x0, y0, x1 - x0, y1 - y0), bind_group))
        };
        let content_popup = popup_rect(webrender::popup_layer(0, active), chrome_h);
        let chrome_popup = if chrome_h > 0 {
            popup_rect(webrender::popup_layer(1, 0), 0)
        } else {
            None
        };
        {
            let mut render_pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("Cef Render Pass"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &frame,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                    depth_slice: None,
                })],
                ..Default::default()
            });
            render_pass.set_pipeline(&self.pipeline);
            render_pass.set_vertex_buffer(0, self.quad.vertex_buffer.slice(..));
            // Content region: below the chrome strip.
            if let Some(bind_group) = content.as_ref() {
                render_pass.set_viewport(
                    0.0,
                    chrome_h as f32,
                    w as f32,
                    (h - chrome_h) as f32,
                    0.0,
                    1.0,
                );
                render_pass.set_scissor_rect(0, chrome_h, w, h - chrome_h);
                render_pass.set_bind_group(0, bind_group, &[]);
                render_pass.draw(0..self.quad.vertex_count, 0..1);
            }
            // Chrome region: top strip.
            if let Some(bind_group) = chrome.as_ref().filter(|_| chrome_h > 0) {
                render_pass.set_viewport(0.0, 0.0, w as f32, chrome_h as f32, 0.0, 1.0);
                render_pass.set_scissor_rect(0, 0, w, chrome_h);
                render_pass.set_bind_group(0, bind_group, &[]);
                render_pass.draw(0..self.quad.vertex_count, 0..1);
            }
            // Popup widgets, over everything else.
            for ((x, y, pw, ph), bind_group) in content_popup.iter().chain(chrome_popup.iter()) {
                render_pass.set_viewport(*x, *y, *pw, *ph, 0.0, 1.0);
                render_pass.set_scissor_rect(
                    *x as u32,
                    *y as u32,
                    (*pw as u32).min(w - *x as u32).max(1),
                    (*ph as u32).min(h - *y as u32).max(1),
                );
                render_pass.set_bind_group(0, bind_group, &[]);
                render_pass.draw(0..self.quad.vertex_count, 0..1);
            }
        }
        self.queue.submit(std::iter::once(encoder.finish()));

        self.window.pre_present_notify();
        self.queue.present(surface_texture);
    }
}

struct App {
    state: Option<State>,
    chrome: Option<cef::Browser>,
    chrome_size: std::rc::Rc<RefCell<winit::dpi::LogicalSize<f32>>>,
    cursor: Option<winit::dpi::PhysicalPosition<f64>>,
    selftest: Option<cef::Task>,
    accelerated: bool,
}

impl App {
    fn new() -> Self {
        App {
            state: None,
            chrome: None,
            chrome_size: std::rc::Rc::new(RefCell::new(winit::dpi::LogicalSize::new(0.0, 0.0))),
            cursor: None,
            selftest: None,
            accelerated: false,
        }
    }

    /// Redraw the window if anything changed since the last frame.
    fn redraw_if_dirty(&self) {
        if webrender::take_dirty() {
            if let Some(state) = self.state.as_ref() {
                state.window.request_redraw();
            }
        }
    }

    /// Recompute everything that depends on the window size, the display
    /// scale or the toolbar height, and tell both browsers.
    fn relayout(&mut self) {
        let Some(state) = self.state.as_ref() else {
            return;
        };
        let scale = state.window.scale_factor();
        let logical = state.size.to_logical::<f32>(scale);
        let top = ui::chrome_height();
        tabs_osr::resize_all(winit::dpi::LogicalSize::new(
            logical.width,
            (logical.height - top).max(0.0),
        ));
        // The toolbar keeps its size even while hidden (fullscreen video).
        *self.chrome_size.borrow_mut() =
            winit::dpi::LogicalSize::new(logical.width, TOOLBAR_HEIGHT);
        if let Some(host) = self.chrome.as_ref().and_then(|b| b.host()) {
            host.was_resized();
        }
        input::set_layout((top * scale as f32) as u32, scale);
        self.update_window_origin();
        webrender::mark_dirty();
    }

    /// The window moved to a display with a different pixel density.
    fn rescale(&mut self, scale: f64) {
        ui::set_scale(scale as f32);
        tabs_osr::with_all_hosts(|host| host.notify_screen_info_changed());
        if let Some(host) = self.chrome.as_ref().and_then(|b| b.host()) {
            host.notify_screen_info_changed();
        }
        self.relayout();
    }

    /// Tell the render handlers where the window sits on screen.
    fn update_window_origin(&self) {
        let Some(state) = self.state.as_ref() else {
            return;
        };
        if let Ok(pos) = state.window.inner_position() {
            let p = pos.to_logical::<f32>(state.window.scale_factor());
            webrender::set_window_origin(p.x, p.y);
        }
    }
}

impl ApplicationHandler for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if self.state.is_some() {
            return; // already set up; `resumed` can fire more than once
        }
        let window = Arc::new(
            event_loop
                .create_window(
                    WindowAttributes::default()
                        .with_title("Illinor Browser")
                        .with_inner_size(winit::dpi::LogicalSize::new(1280.0, 832.0))
                        .with_min_inner_size(winit::dpi::LogicalSize::new(480.0, 240.0)),
                )
                .unwrap(),
        );

        ui::set_window(window.clone());
        // Let the OS input methods (Hindi, Chinese, Japanese, accents, …)
        // compose text for us; see `WindowEvent::Ime`.
        window.set_ime_allowed(true);

        let state = pollster::block_on(State::new(window.clone()));
        self.state = Some(state);
        let accelerated_osr = cfg!(all(
            any(
                target_os = "macos",
                target_os = "windows",
                target_os = "linux"
            ),
            feature = "accelerated_osr"
        ));
        // Accelerated (shared-texture) OSR is opt-in for now: on heavy sites
        // the imported-texture path has proven crash-prone (CEF recycles the
        // IOSurface after the paint callback). Software paint (a CPU buffer
        // per damage frame) is the stable default.
        let accelerated =
            accelerated_osr && std::env::var("ILLINOR_OSR_ACCELERATED").is_ok();
        self.accelerated = accelerated;
        let device_scale_factor = window.scale_factor();
        let win_logical = window.inner_size().to_logical(device_scale_factor);
        let mut context = cef::request_context_create_context(
            Some(&RequestContextSettings::default()),
            Some(&mut RequestContextHandlerBuilder::build(
                OsrRequestContextHandler {},
            )),
        );

        // Content tabs live in the tab registry (Stage 4).
        tabs_osr::init(
            self.state.as_ref().unwrap().device.clone(),
            self.state.as_ref().unwrap().queue.clone(),
            device_scale_factor as f32,
            accelerated,
        );
        tabs_osr::set_content_size(winit::dpi::LogicalSize::new(
            win_logical.width,
            (win_logical.height - TOOLBAR_HEIGHT).max(0.0),
        ));
        tabs_osr::create_home_tab();

        // --- chrome (toolbar): a second OSR browser in the top strip ---
        let (chrome_handler, chrome_size) = OsrRenderHandler::new(
            self.state.as_ref().unwrap().device.clone(),
            self.state.as_ref().unwrap().queue.clone(),
            device_scale_factor as _,
            winit::dpi::LogicalSize::new(win_logical.width, TOOLBAR_HEIGHT),
            1,
            0,
        );
        let chrome_window_info = WindowInfo {
            windowless_rendering_enabled: true as _,
            shared_texture_enabled: accelerated as _,
            external_begin_frame_enabled: accelerated as _,
            ..Default::default()
        };
        let chrome_rh = RenderHandlerBuilder::build(chrome_handler);
        let mut chrome_client = chrome_osr::ChromeOsrClient::new(chrome_rh);
        let chrome_url = CefString::from(chrome_osr::chrome_html_data_url().as_str());
        let chrome_browser = cef::browser_host_create_browser_sync(
            Some(&chrome_window_info),
            Some(&mut chrome_client),
            Some(&chrome_url),
            Some(&BrowserSettings {
                windowless_frame_rate: 60,
                ..Default::default()
            }),
            None,
            context.as_mut(),
        );
        assert!(chrome_browser.is_some(), "chrome browser creation failed");
        let chrome_browser = chrome_browser.unwrap();
        chrome_osr::set_chrome_browser(chrome_browser.clone());
        self.chrome.replace(chrome_browser);
        self.chrome_size = chrome_size;
        self.update_window_origin();
        // The page starts with keyboard focus.
        input::focus_slot(input::SLOT_CONTENT);

        input::set_layout(
            (TOOLBAR_HEIGHT * device_scale_factor as f32) as u32,
            device_scale_factor as f64,
        );

        // Automated input self-test (click address bar, type a URL, Enter)
        // is STRICTLY opt-in (ILLINOR_SELFTEST=1): it synthesizes input into
        // the chrome browser and would hijack a real browsing session.
        if std::env::var("ILLINOR_SELFTEST").is_ok() {
            self.selftest = Some(InputSelfTest::new());
            post_delayed_task(
                ThreadId::UI,
                Some(self.selftest.as_mut().unwrap()),
                4000,
            );
        }

        window.request_redraw();
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(state) = self.state.as_mut() else {
            return;
        };
        match event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
            }
            WindowEvent::RedrawRequested => {
                if self.accelerated {
                    tabs_osr::with_all_hosts(|host| host.send_external_begin_frame());
                    if let Some(host) = self.chrome.as_mut().and_then(|b| b.host()) {
                        host.send_external_begin_frame();
                    }
                }
                state.render();
                if self.accelerated {
                    // Externally driven frames: keep the loop ticking.
                    state.get_window().request_redraw();
                }
            }
            WindowEvent::Resized(size) => {
                state.resize(size);
                self.relayout();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.rescale(scale_factor);
            }
            WindowEvent::Ime(ime) => {
                input::ime(ime);
            }
            WindowEvent::Moved(_) => {
                self.update_window_origin();
            }
            WindowEvent::Focused(focused) => {
                input::window_focused(focused);
            }
            WindowEvent::CursorMoved { position, .. } => {
                self.cursor = Some(position);
                input::cursor_moved(position.x, position.y);
            }
            WindowEvent::CursorLeft { .. } => {
                input::cursor_left();
            }
            WindowEvent::MouseInput { state, button, .. } => {
                if let Some(p) = self.cursor {
                    match state {
                        winit::event::ElementState::Pressed => {
                            input::mouse_pressed(p.x, p.y, button)
                        }
                        winit::event::ElementState::Released => {
                            input::mouse_released(p.x, p.y, button)
                        }
                    }
                }
            }
            WindowEvent::MouseWheel { delta, .. } => {
                if let Some(p) = self.cursor {
                    match delta {
                        winit::event::MouseScrollDelta::LineDelta(x, y) => {
                            input::mouse_wheel(p.x, p.y, x as f64, y as f64, false)
                        }
                        winit::event::MouseScrollDelta::PixelDelta(pp) => {
                            input::mouse_wheel(p.x, p.y, pp.x, pp.y, true)
                        }
                    }
                }
            }
            WindowEvent::KeyboardInput { event, .. } => {
                input::keyboard(&event);
            }
            WindowEvent::ModifiersChanged(mods) => {
                input::set_modifiers(mods);
            }
            _ => (),
        }
    }

    /// Runs at the end of every winit turn — including the turns winit
    /// spins internally during a live window resize, when the outer loop in
    /// `main` is blocked. Keeps Chromium painting throughout.
    fn about_to_wait(&mut self, _event_loop: &ActiveEventLoop) {
        do_message_loop_work();
        tabs_osr::run_deferred();
        if ui::take_layout_dirty() {
            self.relayout(); // a page entered or left fullscreen
        }
        self.redraw_if_dirty();
    }
}

wrap_task! {
    struct InputSelfTest;

    impl Task {
        fn execute(&self) {
            eprintln!("[illinor-selftest] simulating: click address bar, type, Enter");
            // Clear the pre-filled address bar first (the self-test types
            // through the real input path; the clear is just setup).
            crate::chrome_osr::push_js("document.getElementById('url').value=''");
            // Window-space physical pixels, like real winit input: the
            // middle of the address field.
            let (x, y) = input::selftest_point(400.0, 28.0);
            input::mouse_pressed(x, y, winit::event::MouseButton::Left);
            input::mouse_released(x, y, winit::event::MouseButton::Left);
            for ch in "example.com".chars() {
                let s = ch.to_string();
                let key = winit::keyboard::Key::Character(s.as_str().into());
                input::key_input(winit::event::ElementState::Pressed, None, &key, Some(&s), false);
                input::key_input(winit::event::ElementState::Released, None, &key, None, false);
            }
            let enter = winit::keyboard::Key::Named(winit::keyboard::NamedKey::Enter);
            input::key_input(winit::event::ElementState::Pressed, None, &enter, Some("\r"), false);
            input::key_input(winit::event::ElementState::Released, None, &enter, None, false);
        }
    }
}

fn main() -> std::process::ExitCode {
    #[cfg(all(target_os = "windows", debug_assertions))]
    pix::load_winpix_gpu_capturer().unwrap();

    #[cfg(target_os = "macos")]
    let _loader = {
        let loader = library_loader::LibraryLoader::new(&std::env::current_exe().unwrap(), false);
        assert!(loader.load());
        loader
    };

    env_logger::init();

    // Must exist before CEF or winit touch NSApp (see mac_app.rs).
    #[cfg(target_os = "macos")]
    mac_app::setup_application();

    let _ = api_hash(sys::CEF_API_VERSION_LAST, 0);

    let args = Args::new();
    let cmd = args.as_cmd_line().unwrap();

    let switch = CefString::from("type");
    let is_browser_process = cmd.has_switch(Some(&switch)) != 1;
    let mut app = webrender::AppBuilder::build(OsrApp::new());
    let ret = execute_process(
        Some(args.as_main_args()),
        Some(&mut app),
        std::ptr::null_mut(),
    );

    if is_browser_process {
        assert!(ret == -1, "cannot execute browser process");
    } else {
        let process_type = CefString::from(&cmd.switch_value(Some(&switch)));
        println!("launch process {process_type}");
        assert!(ret >= 0, "cannot execute non-browser process");
        // non-browser process does not initialize cef
        return 0.into();
    }
    let profile = profile::Profile::open();
    let settings = Settings {
        windowless_rendering_enabled: true as _,
        external_message_pump: true as _,
        // DEV ONLY: the ad-hoc-signed helper apps lack sandbox entitlements, so
        // Chromium's sandboxed helper init traps. Re-enable the sandbox with
        // proper entitlements before any distribution build.
        no_sandbox: 1,
        root_cache_path: profile.root_cache_path(),
        cache_path: profile.cache_path(),
        ..Default::default()
    };
    let initialized = initialize(
        Some(args.as_main_args()),
        Some(&settings),
        Some(&mut app),
        std::ptr::null_mut(),
    );
    if initialized != 1 {
        // Usually: this profile is already open in another window. Chromium
        // allows one process per profile and has told that one to come
        // forward (see `on_already_running_app_relaunch`).
        eprintln!(
            "[illinor-profile] not starting: the profile is already in use, or Chromium failed to initialize (code {})",
            get_exit_code()
        );
        profile.close();
        return ExitCode::SUCCESS;
    }

    // Load the HTTPS / phishing / tracker policy before any tab exists.
    shield::init();

    let mut event_loop = EventLoop::new().unwrap();

    // Sleep in the OS event queue: wake immediately for input, otherwise
    // every few ms to give Chromium its turn (see the pump timeout below).
    event_loop.set_control_flow(ControlFlow::Wait);

    let mut app = App::new();
    let ret = loop {
        // CEF work, deferred commands and redraw scheduling happen in
        // `App::about_to_wait`, which winit calls on every turn.
        let status = event_loop.pump_app_events(Some(Duration::from_millis(4)), &mut app);

        if let PumpStatus::Exit(exit_code) = status {
            break ExitCode::from(exit_code as u8);
        }
        #[cfg(target_os = "macos")]
        if mac_app::quit_requested() {
            break ExitCode::SUCCESS;
        }
    };

    // Orderly teardown: close every browser and let Chromium process the
    // closes before shutting down, then release GPU resources.
    tabs_osr::close_all();
    if let Some(host) = app.chrome.take().and_then(|b| b.host()) {
        host.close_browser(1);
    }
    chrome_osr::clear_chrome_browser();
    webrender::TEXTURE_CHROME.with_borrow_mut(|t| t.take());
    for _ in 0..50 {
        do_message_loop_work();
        std::thread::sleep(Duration::from_millis(5));
    }
    eprintln!(
        "[illinor-shield] tracker requests blocked this session: {}",
        shield::trackers_blocked()
    );
    ui::clear_window();
    drop(app);
    cef::shutdown();
    profile.close();
    ret
}

#[repr(C)]
#[derive(Copy, Clone, Debug, bytemuck::Pod, bytemuck::Zeroable)]
struct Vertex {
    position: [f32; 3],
    tex_coords: [f32; 2],
}

impl Vertex {
    const ATTRIBS: [wgpu::VertexAttribute; 2] =
        wgpu::vertex_attr_array![0 => Float32x3, 1 => Float32x2];

    fn desc<'a>() -> wgpu::VertexBufferLayout<'a> {
        wgpu::VertexBufferLayout {
            array_stride: std::mem::size_of::<Self>() as wgpu::BufferAddress,
            step_mode: wgpu::VertexStepMode::Vertex,
            attributes: &Self::ATTRIBS,
        }
    }
}

struct Geometry {
    vertex_buffer: wgpu::Buffer,
    vertex_count: u32,
}

impl Geometry {
    fn new(device: &wgpu::Device) -> Self {
        let x = -1.0;
        let y = 1.0;
        let width = 2.0;
        let height = 2.0;
        let z = 1.0; // Z value for 2D quad

        let vertices = [
            Vertex {
                position: [x, y, z],
                tex_coords: [0.0, 0.0],
            },
            Vertex {
                position: [x + width, y, z],
                tex_coords: [1.0, 0.0],
            },
            Vertex {
                position: [x, y - height, z],
                tex_coords: [0.0, 1.0],
            },
            Vertex {
                position: [x + width, y - height, z],
                tex_coords: [1.0, 1.0],
            },
        ];

        let vertex_buffer = device.create_buffer_init(&wgpu::util::BufferInitDescriptor {
            label: Some("Quad Vertex Buffer"),
            contents: bytemuck::cast_slice(&vertices),
            usage: wgpu::BufferUsages::VERTEX,
        });

        Self {
            vertex_buffer,
            vertex_count: vertices.len() as u32,
        }
    }
}

#[cfg(all(target_os = "windows", debug_assertions))]
mod pix {
    use libloading::Library;
    use std::io::{Error, ErrorKind, Result};
    use std::path::PathBuf;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::core::{HSTRING, PCWSTR};

    fn get_latest_winpix_gpu_capturer_path() -> PathBuf {
        PathBuf::from(r"C:\Program Files")
            .join("Microsoft PIX")
            .join("2505.30")
            .join("WinPixGpuCapturer.dll")
    }

    pub fn load_winpix_gpu_capturer() -> Result<()> {
        let module_name = HSTRING::from("WinPixGpuCapturer.dll");

        unsafe {
            let module_pcwstr = PCWSTR::from_raw(module_name.as_ptr());
            let is_loaded = GetModuleHandleW(module_pcwstr).is_ok();

            if !is_loaded {
                let path = get_latest_winpix_gpu_capturer_path();

                if !path.exists() {
                    return Err(Error::new(
                        ErrorKind::NotFound,
                        format!("WinPixGpuCapturer.dll not found at {}", path.display()),
                    ));
                }

                match Library::new(&path) {
                    Ok(lib) => {
                        use std::sync::Once;
                        static INIT: Once = Once::new();
                        static mut LIBRARY: Option<Library> = None;

                        INIT.call_once(|| {
                            LIBRARY = Some(lib);
                        });

                        Ok(())
                    }
                    Err(e) => Err(Error::other(format!(
                        "Failed to load WinPixGpuCapturer.dll: {e}"
                    ))),
                }
            } else {
                Ok(())
            }
        }
    }
}
