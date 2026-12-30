# NoirView's changes to eframe 0.31.1

eframe 0.31.1 from crates.io (MIT OR Apache-2.0, see `LICENSE-MIT` and `LICENSE-APACHE`), changed as follows. To update eframe, copy the new version here and re-apply the changes (search for "NoirView patch").

## Surface size check (`src/native/wgpu_integration.rs`)

- `surface_sizes()`: the size each viewport's wgpu surface was last configured to.
- Before `paint_and_update_textures`, the window's `inner_size()` is compared with it; if they differ, `painter.on_window_resized` reconfigures the surface first. eframe does a similar check only on Linux (Wayland).

## Frames the surface had no room for (`src/native/wgpu_integration.rs`)

- `FRAME_SKIPPED`: set by a wrapper around the options' `on_surface_error`. egui-wgpu 0.31 leaves such a frame (every frame of a window minimized on Windows) before it submits the uploads and frees the textures, which then stayed in memory for good (egui #7434, corrected in 0.34). After painting, the queue is submitted and the textures are freed here.
- While the window is in sight, an outdated surface is configured again and another frame is asked for.

## A frame OpenGL could not show (`src/native/glow_integration.rs`)

- `FRAME_SHOWN`: a failed `swap_buffers` ended the program (`?`). Once a frame has been shown, it is only logged and another frame is asked for; before that it is an error as before (NoirView then starts with another graphics choice).

## The window's size and place (`src/native/epi_integration.rs`)

- `SavedWindow` / `NormalWindow`: what is stored under `window` has the ordinary window's size and place also when it is closed in fullscreen, maximized or minimized (`WindowSettings::from_window` stored the fullscreen's, the maximized one's or 0 × 0). A size seen for less than 0.3 s before the new state is a step on the way to it and does not count. Unit test in the same file: `cargo test --manifest-path vendor/eframe/Cargo.toml normal_window` (makes a `Cargo.lock` there; remove it).
- Closed in fullscreen: set again in `EpiIntegration::new`, after the size and place.
- `first_window` / `room_for_a_window` (Windows): a window with no stored size and place is made to fit the main display without its taskbar, and put in the middle, unless there is plenty of room. Unit test beside the others: `the_first_window_fits_the_display`.
- `persist_window` off: the window stored before is not used (`glow_integration.rs`, `wgpu_integration.rs`).

## Window diagnostics (`src/noirview_diag.rs`)

- `pub mod noirview_diag` in `lib.rs`: `window_diagnostics()` returns what the root window's events and paints showed (sizes, scale, cursor, and on Windows `GetClientRect` / `GetWindowRect` / `GetDpiForWindow`). `record_event` is called at the start of `on_window_event` and `record_paint` just before painting, in both `wgpu_integration.rs` and `glow_integration.rs`. `take_paint_stats()` reports paint times with and without texture uploads.
- `Cargo.toml`: windows-sys features `Win32_UI_HiDpi`, `Win32_UI_WindowsAndMessaging`.
