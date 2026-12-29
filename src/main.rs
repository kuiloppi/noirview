#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
mod animation;
mod app;
mod audio;
mod bar_layout;
mod clicks;
mod clipboard;
mod colour;
// Catalog for large collections; the keyword cache stores its rows here.
#[allow(dead_code)]
mod catalog;
mod comfy;
mod decode_stats;
mod dialog_place;
mod disk;
mod failures;
mod folder;
mod fonts;
#[cfg(test)]
mod fuzz;
mod gesture;
mod grid_layout;
mod grid_pages;
mod icons;
mod identity;
mod image_queue;
mod imaging;
mod input;
mod iptc;
mod jpeg_preview;
mod jpeg_scaled;
mod keyword_index;
mod later;
mod magnifier;
mod memory;
mod metadata;
mod model;
mod move_history;
mod operations;
mod pointer;
mod pregen;
mod rare;
mod ratings;
mod repaint;
mod resize;
// Compact lists for large folders; not wired in yet.
#[cfg(test)]
mod scale_bench;
#[allow(dead_code)]
mod scope;
mod session_end;
mod sorting;
mod startup;
mod state;
mod storage;
mod sysinfo;
mod tags;
mod thumb_sizes;
mod thumbnail_cache;
mod trying;
mod two_windows;
// Parts of the USN client are used on Windows only.
#[cfg_attr(not(windows), allow(dead_code))]
mod usn;
mod view;
mod watch;
mod webp_animation;
mod xpkeywords;

fn main() -> eframe::Result {
    // `noirview --watch`: the background folder watcher, without a window.
    // (Lossy: the name of an image to open may not be valid text.)
    let args: Vec<String> = std::env::args_os()
        .map(|a| a.to_string_lossy().into_owned())
        .collect();
    if args.iter().any(|a| a == "--watch") {
        std::process::exit(watch::control::headless(&args));
    }
    let mut display = storage::read_display();
    let data = storage::data_dir();
    // Automatic on Windows is OpenGL: through wgpu (Vulkan, DirectX 12) the
    // window could show its frame off the client area after resizing (NVIDIA's
    // default present method). Unless OpenGL did not start before.
    let gl_unavailable = data.as_ref().map(|d| {
        // (Up to 0.1.190 windows opened at the same time could leave this one
        // although OpenGL works.)
        let _ = std::fs::remove_file(d.join("opengl-unavailable"));
        d.join("opengl-failed")
    });
    let gl_works = || cfg!(windows) && !gl_unavailable.as_ref().is_some_and(|p| p.exists());
    let mut auto_gl = display.backend.is_empty() && gl_works();
    let chosen = |auto_gl: bool, display: &storage::Display| match auto_gl {
        true => "OpenGL (automatic)".to_owned(),
        false => display.backend.clone(),
    };
    // A graphics choice that did not work last time: start with the automatic
    // choice, or the next one; the window says so.
    let tried = chosen(auto_gl, &display);
    if let Some(d) = data.as_ref().filter(|_| !tried.is_empty()) {
        if trying::failed(d, &tried) {
            let _ = std::fs::write(d.join("backend-failed"), tried.as_bytes());
            let opengl = auto_gl || display.backend == "opengl";
            display.backend.clear();
            if let Some(u) = gl_unavailable.as_ref().filter(|_| opengl) {
                let _ = std::fs::write(u, b"");
            }
            // (Written, so that a third start does not try it once more.)
            auto_gl = !opengl && gl_works() && storage::write_display(d, &display).is_ok();
        }
        let now = chosen(auto_gl, &display);
        if !now.is_empty() {
            trying::begin(d, &now);
        }
    }
    // A panic or a failure to start is written next to the library.
    if let Some(d) = data.clone() {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let _ = std::fs::write(d.join("noirview-error.txt"), info.to_string());
            previous(info);
        }));
    }
    let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
    if display.low_latency {
        // One queued frame: input shows up a frame sooner.
        wgpu_options.desired_maximum_frame_latency = Some(1);
    }
    // A chosen graphics backend (Settings → Display); otherwise wgpu picks.
    let backend = match display.backend.as_str() {
        "dx12" => Some(eframe::egui_wgpu::wgpu::Backends::DX12),
        "vulkan" => Some(eframe::egui_wgpu::wgpu::Backends::VULKAN),
        _ => None,
    };
    if let Some(backends) = backend {
        let mut setup = eframe::egui_wgpu::WgpuSetupCreateNew::default();
        setup.instance_descriptor.backends = backends;
        wgpu_options.wgpu_setup = eframe::egui_wgpu::WgpuSetup::CreateNew(setup);
    }
    // OpenGL draws through eframe's glow renderer instead of wgpu.
    let renderer = if auto_gl || display.backend == "opengl" {
        eframe::Renderer::Glow
    } else {
        eframe::Renderer::Wgpu
    };
    let options = eframe::NativeOptions {
        renderer,
        wgpu_options,
        persist_window: display.remember_window,
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title(concat!("NoirView ", env!("CARGO_PKG_VERSION")))
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([800.0, 540.0]),
        ..Default::default()
    };
    let run = || {
        eframe::run_native(
            "NoirView",
            options,
            Box::new(|cc| Ok(Box::new(app::Viewer::new(cc)))),
        )
    };
    let details = data.map(|d| d.join("noirview-error.txt"));
    let place = (details.as_ref())
        .map(|d| format!("\n\nWhat happened is in the file\n{}", d.display()))
        .unwrap_or_default();
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    if let (Ok(Err(e)), Some(d)) = (&ran, &details) {
        let _ = std::fs::write(d, format!("{e}"));
    }
    if matches!(ran, Ok(Ok(()))) {
        trying::closed();
    } else if !(trying::ended() && start_again()) {
        // (Where the graphics chosen failed, the new start takes the next.)
        // OpenGL may work the next time (a driver was being updated).
        if let Some(u) = gl_unavailable.filter(|_| !trying::has_drawn()) {
            let _ = std::fs::remove_file(u);
        }
        tell_end(&match &ran {
            Ok(Err(e)) => format!("NoirView cannot go on:\n{e}{place}"),
            _ => format!("NoirView stopped because of an error.{place}"),
        });
    }
    ran.unwrap_or_else(|_| std::process::exit(101))
}
fn start_again() -> bool {
    std::env::current_exe().is_ok_and(|exe| {
        std::process::Command::new(exe)
            .args(std::env::args_os().skip(1))
            .spawn()
            .is_ok()
    })
}
/// Why NoirView ended, in a window of the system's: its own is gone.
fn tell_end(text: &str) {
    #[cfg(windows)]
    {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND,
        };
        let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
        let title = windows_sys::core::w!("NoirView");
        let style = MB_OK | MB_ICONERROR | MB_SETFOREGROUND;
        unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title, style) };
    }
    #[cfg(not(windows))]
    eprintln!("{text}");
}
