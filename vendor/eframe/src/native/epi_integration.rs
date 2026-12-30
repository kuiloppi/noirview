//! Common tools used by [`super::glow_integration`] and [`super::wgpu_integration`].

use web_time::Instant;

use std::path::PathBuf;
use winit::event_loop::ActiveEventLoop;

use raw_window_handle::{HasDisplayHandle as _, HasWindowHandle as _};

use egui::{DeferredViewportUiCallback, ViewportBuilder, ViewportId};
use egui_winit::{EventResponse, WindowSettings};

use crate::epi;

#[cfg_attr(target_os = "ios", allow(dead_code, unused_variables, unused_mut))]
pub fn viewport_builder(
    egui_zoom_factor: f32,
    event_loop: &ActiveEventLoop,
    native_options: &mut epi::NativeOptions,
    window_settings: Option<WindowSettings>,
) -> ViewportBuilder {
    profiling::function_scope!();

    let mut viewport_builder = native_options.viewport.clone();

    // On some Linux systems, a window size larger than the monitor causes crashes,
    // and on Windows the window does not appear at all.
    let clamp_size_to_monitor_size = viewport_builder.clamp_size_to_monitor_size.unwrap_or(true);

    // Always use the default window size / position on iOS. Trying to restore the previous position
    // causes the window to be shown too small.
    #[cfg(not(target_os = "ios"))]
    let inner_size_points = if let Some(mut window_settings) = window_settings {
        // Restore pos/size from previous session

        if clamp_size_to_monitor_size {
            window_settings.clamp_size_to_sane_values(largest_monitor_point_size(
                egui_zoom_factor,
                event_loop,
            ));
        }
        window_settings.clamp_position_to_monitors(egui_zoom_factor, event_loop);

        viewport_builder = window_settings.initialize_viewport_builder(
            egui_zoom_factor,
            event_loop,
            viewport_builder,
        );
        // NoirView patch: put in fullscreen in `EpiIntegration::new`. Asked
        // for here, the size and place set after it undid it on Windows.
        #[cfg(feature = "persistence")]
        {
            viewport_builder.fullscreen = None;
        }
        window_settings.inner_size_points()
    } else {
        if let Some(pos) = viewport_builder.position {
            viewport_builder = viewport_builder.with_position(pos);
        }

        if clamp_size_to_monitor_size {
            if let Some(initial_window_size) = viewport_builder.inner_size {
                let initial_window_size = egui::NumExt::at_most(
                    initial_window_size,
                    largest_monitor_point_size(egui_zoom_factor, event_loop),
                );
                viewport_builder = viewport_builder.with_inner_size(initial_window_size);
            }
        }
        // NoirView patch: all of it is to be seen on a small display.
        #[cfg(windows)]
        if let Some((size, room)) =
            (viewport_builder.inner_size).zip(room_for_a_window(egui_zoom_factor, event_loop))
        {
            let least = viewport_builder.min_inner_size.unwrap_or_default();
            let (size, place) = first_window(size, least, room);
            viewport_builder.inner_size = Some(size);
            viewport_builder.position = viewport_builder.position.or(place);
        }

        viewport_builder.inner_size
    };

    #[cfg(not(target_os = "ios"))]
    if native_options.centered {
        profiling::scope!("center");
        if let Some(monitor) = event_loop
            .primary_monitor()
            .or_else(|| event_loop.available_monitors().next())
        {
            let monitor_size = monitor
                .size()
                .to_logical::<f32>(egui_zoom_factor as f64 * monitor.scale_factor());
            let inner_size = inner_size_points.unwrap_or(egui::Vec2 { x: 800.0, y: 600.0 });
            if 0.0 < monitor_size.width && 0.0 < monitor_size.height {
                let x = (monitor_size.width - inner_size.x) / 2.0;
                let y = (monitor_size.height - inner_size.y) / 2.0;
                viewport_builder = viewport_builder.with_position([x, y]);
            }
        }
    }

    match std::mem::take(&mut native_options.window_builder) {
        Some(hook) => hook(viewport_builder),
        None => viewport_builder,
    }
}

pub fn apply_window_settings(
    window: &winit::window::Window,
    window_settings: Option<WindowSettings>,
) {
    profiling::function_scope!();
    if let Some(window_settings) = window_settings {
        window_settings.initialize_window(window);
    }
}

/// NoirView patch: the main display without the taskbar, in points.
#[cfg(windows)]
#[allow(unsafe_code)]
fn room_for_a_window(egui_zoom_factor: f32, event_loop: &ActiveEventLoop) -> Option<egui::Rect> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA};
    let scale = egui_zoom_factor * event_loop.primary_monitor()?.scale_factor() as f32;
    let mut area = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    // SAFETY: fills the rectangle given.
    let told = unsafe { SystemParametersInfoW(SPI_GETWORKAREA, 0, (&raw mut area).cast(), 0) };
    let at = |x: i32, y: i32| egui::pos2(x as f32, y as f32) / scale;
    let room = egui::Rect::from_min_max(at(area.left, area.top), at(area.right, area.bottom));
    (told != 0 && room.is_positive()).then_some(room)
}
/// NoirView patch: the size (at least `least`) and the place of the first
/// window. Windows puts a new window up to some 200 points from the corner,
/// whatever its size: where it would not fit there, it is made to fit and put
/// in the middle.
#[cfg(any(windows, test))]
fn first_window(
    size: egui::Vec2,
    least: egui::Vec2,
    room: egui::Rect,
) -> (egui::Vec2, Option<egui::Pos2>) {
    /// The title bar and the borders.
    const FRAME: egui::Vec2 = egui::vec2(16.0, 39.0);
    let spare = room.size() - size - FRAME;
    if spare.min_elem() >= 200.0 {
        return (size, None);
    }
    let size = size.min(room.size() - FRAME).max(least);
    let place = room.center() - (size + FRAME) / 2.0;
    (size, Some(place.max(room.min)))
}

#[cfg(not(target_os = "ios"))]
fn largest_monitor_point_size(egui_zoom_factor: f32, event_loop: &ActiveEventLoop) -> egui::Vec2 {
    profiling::function_scope!();
    let mut max_size = egui::Vec2::ZERO;

    let available_monitors = {
        profiling::scope!("available_monitors");
        event_loop.available_monitors()
    };

    for monitor in available_monitors {
        let size = monitor
            .size()
            .to_logical::<f32>(egui_zoom_factor as f64 * monitor.scale_factor());
        let size = egui::vec2(size.width, size.height);
        max_size = max_size.max(size);
    }

    if max_size == egui::Vec2::ZERO {
        egui::Vec2::splat(16000.0)
    } else {
        max_size
    }
}

// ----------------------------------------------------------------------------

/// For loading/saving app state and/or egui memory to disk.
pub fn create_storage(_app_name: &str) -> Option<Box<dyn epi::Storage>> {
    #[cfg(feature = "persistence")]
    if let Some(storage) = super::file_storage::FileStorage::from_app_id(_app_name) {
        return Some(Box::new(storage));
    }
    None
}

#[allow(clippy::unnecessary_wraps)]
pub fn create_storage_with_file(_file: impl Into<PathBuf>) -> Option<Box<dyn epi::Storage>> {
    #[cfg(feature = "persistence")]
    return Some(Box::new(
        super::file_storage::FileStorage::from_ron_filepath(_file),
    ));
    #[cfg(not(feature = "persistence"))]
    None
}

// ----------------------------------------------------------------------------

/// Everything needed to make a winit-based integration for [`epi`].
///
/// Only one instance per app (not one per viewport).
pub struct EpiIntegration {
    pub frame: epi::Frame,
    last_auto_save: Instant,
    pub beginning: Instant,
    is_first_frame: bool,
    pub egui_ctx: egui::Context,
    pending_full_output: egui::FullOutput,

    /// When set, it is time to close the native window.
    close: bool,

    can_drag_window: bool,
    #[cfg(feature = "persistence")]
    persist_window: bool,
    #[cfg(feature = "persistence")]
    normal_window: NormalWindow,
    app_icon_setter: super::app_icon::AppTitleIconSetter,
}

impl EpiIntegration {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        egui_ctx: egui::Context,
        window: &winit::window::Window,
        app_name: &str,
        native_options: &crate::NativeOptions,
        storage: Option<Box<dyn epi::Storage>>,
        #[cfg(feature = "glow")] gl: Option<std::sync::Arc<glow::Context>>,
        #[cfg(feature = "glow")] glow_register_native_texture: Option<
            Box<dyn FnMut(glow::Texture) -> egui::TextureId>,
        >,
        #[cfg(feature = "wgpu")] wgpu_render_state: Option<egui_wgpu::RenderState>,
    ) -> Self {
        #[cfg(feature = "persistence")]
        let normal_window = NormalWindow::new(storage.as_deref());
        #[cfg(feature = "persistence")]
        if native_options.persist_window && normal_window.last.is_some_and(|w| w.fullscreen) {
            window.set_fullscreen(Some(winit::window::Fullscreen::Borderless(None)));
        }

        let frame = epi::Frame {
            info: epi::IntegrationInfo { cpu_usage: None },
            storage,
            #[cfg(feature = "glow")]
            gl,
            #[cfg(feature = "glow")]
            glow_register_native_texture,
            #[cfg(feature = "wgpu")]
            wgpu_render_state,
            raw_display_handle: window.display_handle().map(|h| h.as_raw()),
            raw_window_handle: window.window_handle().map(|h| h.as_raw()),
        };

        let icon = native_options
            .viewport
            .icon
            .clone()
            .unwrap_or_else(|| std::sync::Arc::new(load_default_egui_icon()));

        let app_icon_setter = super::app_icon::AppTitleIconSetter::new(
            native_options
                .viewport
                .title
                .clone()
                .unwrap_or_else(|| app_name.to_owned()),
            Some(icon),
        );

        Self {
            frame,
            last_auto_save: Instant::now(),
            egui_ctx,
            pending_full_output: Default::default(),
            close: false,
            can_drag_window: false,
            #[cfg(feature = "persistence")]
            persist_window: native_options.persist_window,
            #[cfg(feature = "persistence")]
            normal_window,
            app_icon_setter,
            beginning: Instant::now(),
            is_first_frame: true,
        }
    }

    /// If `true`, it is time to close the native window.
    pub fn should_close(&self) -> bool {
        self.close
    }

    pub fn on_window_event(
        &mut self,
        window: &winit::window::Window,
        egui_winit: &mut egui_winit::State,
        event: &winit::event::WindowEvent,
    ) -> EventResponse {
        profiling::function_scope!(egui_winit::short_window_event_description(event));

        use winit::event::{ElementState, MouseButton, WindowEvent};

        if let WindowEvent::MouseInput {
            button: MouseButton::Left,
            state: ElementState::Pressed,
            ..
        } = event
        {
            self.can_drag_window = true;
        }

        // NoirView patch: a window only moved draws no frame.
        #[cfg(feature = "persistence")]
        if matches!(event, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
            self.normal_window
                .note(self.egui_ctx.zoom_factor(), window, Instant::now());
        }

        egui_winit.on_window_event(window, event)
    }

    pub fn pre_update(&mut self) {
        self.app_icon_setter.update();
    }

    /// Run user code - this can create immediate viewports, so hold no locks over this!
    ///
    /// If `viewport_ui_cb` is None, we are in the root viewport and will call [`crate::App::update`].
    pub fn update(
        &mut self,
        app: &mut dyn epi::App,
        viewport_ui_cb: Option<&DeferredViewportUiCallback>,
        mut raw_input: egui::RawInput,
    ) -> egui::FullOutput {
        raw_input.time = Some(self.beginning.elapsed().as_secs_f64());

        let close_requested = raw_input.viewport().close_requested();

        app.raw_input_hook(&self.egui_ctx, &mut raw_input);

        let full_output = self.egui_ctx.run(raw_input, |egui_ctx| {
            if let Some(viewport_ui_cb) = viewport_ui_cb {
                // Child viewport
                profiling::scope!("viewport_callback");
                viewport_ui_cb(egui_ctx);
            } else {
                profiling::scope!("App::update");
                app.update(egui_ctx, &mut self.frame);
            }
        });

        let is_root_viewport = viewport_ui_cb.is_none();
        if is_root_viewport && close_requested {
            let canceled = full_output.viewport_output[&ViewportId::ROOT]
                .commands
                .contains(&egui::ViewportCommand::CancelClose);
            if canceled {
                log::debug!("Closing of root viewport canceled with ViewportCommand::CancelClose");
            } else {
                log::debug!("Closing root viewport (ViewportCommand::CancelClose was not sent)");
                self.close = true;
            }
        }

        self.pending_full_output.append(full_output);
        std::mem::take(&mut self.pending_full_output)
    }

    pub fn report_frame_time(&mut self, seconds: f32) {
        self.frame.info.cpu_usage = Some(seconds);
    }

    pub fn post_rendering(&mut self, window: &winit::window::Window) {
        profiling::function_scope!();
        if std::mem::take(&mut self.is_first_frame) {
            // We keep hidden until we've painted something. See https://github.com/emilk/egui/pull/2279
            window.set_visible(true);
        }
        #[cfg(feature = "persistence")]
        self.normal_window
            .note(self.egui_ctx.zoom_factor(), window, Instant::now());
    }

    // ------------------------------------------------------------------------
    // Persistence stuff:

    pub fn maybe_autosave(
        &mut self,
        app: &mut dyn epi::App,
        window: Option<&winit::window::Window>,
    ) {
        let now = Instant::now();
        if now - self.last_auto_save > app.auto_save_interval() {
            self.save(app, window);
            self.last_auto_save = now;
        }
    }

    #[allow(clippy::unused_self)]
    pub fn save(&mut self, _app: &mut dyn epi::App, _window: Option<&winit::window::Window>) {
        #[cfg(feature = "persistence")]
        if let Some(storage) = self.frame.storage_mut() {
            profiling::function_scope!();

            if let Some(window) = _window {
                if self.persist_window {
                    profiling::scope!("native_window");
                    let zoom = self.egui_ctx.zoom_factor();
                    if let Some(settings) = self.normal_window.to_save(zoom, window) {
                        epi::set_value(storage, STORAGE_WINDOW_KEY, &settings);
                    }
                }
            }
            if _app.persist_egui_memory() {
                profiling::scope!("egui_memory");
                self.egui_ctx
                    .memory(|mem| epi::set_value(storage, STORAGE_EGUI_MEMORY_KEY, mem));
            }
            {
                profiling::scope!("App::save");
                _app.save(storage);
            }

            profiling::scope!("Storage::flush");
            storage.flush();
        }
    }
}

/// NoirView patch: what is stored of the window. The same as
/// [`WindowSettings`], which is read from it, but the size and place are
/// always those of the ordinary window: a window closed in fullscreen,
/// maximized or minimized (0 × 0 on Windows) had lost its own.
#[cfg(feature = "persistence")]
#[derive(Clone, Copy, Debug, Default, PartialEq, serde::Deserialize, serde::Serialize)]
#[serde(default)]
struct SavedWindow {
    inner_position_pixels: Option<egui::Pos2>,
    outer_position_pixels: Option<egui::Pos2>,
    fullscreen: bool,
    maximized: bool,
    inner_size_points: Option<egui::Vec2>,
}

/// NoirView patch: the ordinary window's size and place.
#[cfg(feature = "persistence")]
struct NormalWindow {
    last: Option<SavedWindow>,
    /// Seen since then, but perhaps on its way to fullscreen: Windows tells
    /// the new place and size one by one, before the new state.
    seen: Option<(Instant, SavedWindow)>,
}

#[cfg(feature = "persistence")]
impl NormalWindow {
    fn new(storage: Option<&dyn epi::Storage>) -> Self {
        let stored = storage.and_then(|s| epi::get_value(s, STORAGE_WINDOW_KEY));
        Self {
            last: stored,
            seen: None,
        }
    }

    /// The window as it is, unless it is in fullscreen, maximized or minimized.
    fn ordinary(zoom: f32, window: &winit::window::Window) -> Option<SavedWindow> {
        let size = window.inner_size();
        if size.width == 0
            || size.height == 0
            || window.is_minimized() == Some(true)
            || window.is_maximized()
            || window.fullscreen().is_some()
        {
            return None;
        }
        let place = |p: winit::dpi::PhysicalPosition<i32>| egui::pos2(p.x as f32, p.y as f32);
        let size = size.to_logical::<f32>(zoom as f64 * window.scale_factor());
        Some(SavedWindow {
            inner_position_pixels: window.inner_position().ok().map(place),
            outer_position_pixels: window.outer_position().ok().map(place),
            fullscreen: false,
            maximized: false,
            inner_size_points: Some(egui::vec2(size.width, size.height)),
        })
    }

    fn note(&mut self, zoom: f32, window: &winit::window::Window, now: Instant) {
        self.noted(Self::ordinary(zoom, window), now);
    }

    fn noted(&mut self, ordinary: Option<SavedWindow>, now: Instant) {
        // It lasted: not a step on the way to something else.
        if let Some((since, seen)) = self.seen {
            if now.duration_since(since) > std::time::Duration::from_millis(300) {
                self.last = Some(seen);
            }
        }
        match ordinary {
            Some(window) if self.seen.is_some_and(|(_, seen)| seen == window) => {}
            other => self.seen = other.map(|window| (now, window)),
        }
    }

    fn to_save(&self, zoom: f32, window: &winit::window::Window) -> Option<SavedWindow> {
        Self::ordinary(zoom, window).or_else(|| {
            Some(SavedWindow {
                fullscreen: window.fullscreen().is_some(),
                maximized: window.is_maximized(),
                ..self.last?
            })
        })
    }
}

#[cfg(all(test, feature = "persistence"))]
mod normal_window_tests {
    use super::*;

    #[test]
    fn the_first_window_fits_the_display() {
        use egui::{pos2, vec2, Rect};
        let (usual, least) = (vec2(1280.0, 820.0), vec2(800.0, 540.0));
        let display = |w: f32, h: f32| Rect::from_min_size(pos2(0.0, 0.0), vec2(w, h - 48.0));
        // Room enough: where Windows puts it.
        assert_eq!(
            first_window(usual, least, display(2560.0, 1440.0)),
            (usual, None)
        );
        for (w, h) in [
            (1920.0, 1080.0),
            (1366.0, 768.0),
            (1280.0, 720.0),
            (1024.0, 768.0),
        ] {
            let room = display(w, h);
            let (size, place) = first_window(usual, least, room);
            let whole = Rect::from_min_size(place.unwrap(), size + vec2(16.0, 39.0));
            assert!(room.contains_rect(whole), "{whole:?} in {room:?}");
            assert!(size.x >= least.x && size.y >= least.y, "{size:?}");
            assert!(size.x <= usual.x && size.y <= usual.y, "{size:?}");
        }
        // Smaller than the least size: its title bar is in sight.
        let (size, place) = first_window(usual, least, display(700.0, 500.0));
        assert_eq!((size, place), (least, Some(pos2(0.0, 0.0))));
        // A taskbar on the left.
        let room = Rect::from_min_max(pos2(80.0, 0.0), pos2(1366.0, 768.0));
        assert!(first_window(usual, least, room).1.unwrap().x >= 80.0);
    }

    #[test]
    fn a_step_on_the_way_to_fullscreen_is_not_the_ordinary_window() {
        let window = |width| SavedWindow {
            inner_size_points: Some(egui::vec2(width, 500.0)),
            ..Default::default()
        };
        let start = Instant::now();
        let at = |ms| start + std::time::Duration::from_millis(ms);
        let mut normal = NormalWindow {
            last: Some(window(900.0)),
            seen: None,
        };
        normal.noted(Some(window(1000.0)), at(0));
        assert_eq!(normal.last, Some(window(900.0)));
        // Much later: the place told of first, then the new state.
        normal.noted(Some(window(1920.0)), at(9000));
        normal.noted(None, at(9020));
        normal.noted(None, at(20000));
        assert_eq!(normal.last, Some(window(1000.0)));
        // Straight to it from a window that had not been drawn for long.
        normal.noted(Some(window(1100.0)), at(21000));
        normal.noted(None, at(30000));
        assert_eq!(normal.last, Some(window(1100.0)));
    }
}

fn load_default_egui_icon() -> egui::IconData {
    profiling::function_scope!();
    crate::icon_data::from_png_bytes(&include_bytes!("../../data/icon.png")[..]).unwrap()
}

#[cfg(feature = "persistence")]
const STORAGE_EGUI_MEMORY_KEY: &str = "egui";

#[cfg(feature = "persistence")]
const STORAGE_WINDOW_KEY: &str = "window";

pub fn load_window_settings(_storage: Option<&dyn epi::Storage>) -> Option<WindowSettings> {
    profiling::function_scope!();
    #[cfg(feature = "persistence")]
    {
        epi::get_value(_storage?, STORAGE_WINDOW_KEY)
    }
    #[cfg(not(feature = "persistence"))]
    None
}

pub fn load_egui_memory(_storage: Option<&dyn epi::Storage>) -> Option<egui::Memory> {
    profiling::function_scope!();
    #[cfg(feature = "persistence")]
    {
        epi::get_value(_storage?, STORAGE_EGUI_MEMORY_KEY)
    }
    #[cfg(not(feature = "persistence"))]
    None
}
