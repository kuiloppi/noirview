//! Settings: how the stored thumbnail sizes look. The image on screen is
//! made at each size and stored as the cache stores it (in the background),
//! then drawn as the grid draws it in a tile of the grid's size: the whole
//! tile, or its middle when the tile is larger than the room in Settings.
use crate::model::Settings;
use crossbeam_channel::{bounded, Receiver, TryRecvError};
use eframe::egui::{self, Color32, Pos2, Rect, Vec2};
use std::path::{Path, PathBuf};

type Made = Result<Vec<(u32, image::RgbaImage, usize)>, String>;

/// One size of the image, as stored.
pub struct Sample {
    pub side: u32,
    /// Bytes the stored thumbnail takes.
    pub bytes: usize,
    /// Its pixels.
    pub size: [u32; 2],
    texture: egui::TextureHandle,
}

#[derive(Default)]
pub struct Preview {
    /// The image, colour setting and texture filter the samples are for.
    made_for: Option<(PathBuf, bool, bool)>,
    pending: Option<Receiver<Made>>,
    samples: Vec<Sample>,
    error: Option<String>,
}

impl Preview {
    /// Samples of `path`, made unless they are made or being made already.
    pub fn want(&mut self, ctx: &egui::Context, path: &Path, settings: &Settings) {
        let nearest = settings.upscale == crate::model::Upscale::Nearest;
        let key = (path.to_path_buf(), settings.colour_manage, nearest);
        if self.made_for.as_ref() != Some(&key) {
            self.made_for = Some(key);
            self.samples.clear();
            self.error = None;
            let (tx, rx) = bounded(1);
            let (path, settings, wake) = (path.to_path_buf(), settings.clone(), ctx.clone());
            std::thread::spawn(move || {
                let made = crate::imaging::thumbnail_samples(&path, &settings)
                    .map_err(|e| format!("{e:#}"));
                let _ = tx.send(made);
                wake.request_repaint();
            });
            self.pending = Some(rx);
        }
        let Some(rx) = &self.pending else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(made)) => {
                let filter = if nearest {
                    egui::TextureOptions::NEAREST
                } else {
                    egui::TextureOptions::LINEAR
                };
                self.samples = made
                    .into_iter()
                    .map(|(side, pixels, bytes)| {
                        let size = [pixels.width(), pixels.height()];
                        let image = egui::ColorImage::from_rgba_unmultiplied(
                            [size[0] as usize, size[1] as usize],
                            pixels.as_raw(),
                        );
                        Sample {
                            side,
                            bytes,
                            size,
                            texture: ctx.load_texture(
                                format!("thumbnail {side} px"),
                                image,
                                filter,
                            ),
                        }
                    })
                    .collect();
                self.pending = None;
            }
            Ok(Err(error)) => {
                self.error = Some(error);
                self.pending = None;
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => {
                self.error = Some("the preview could not be made".into());
                self.pending = None;
            }
        }
    }
    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }
    pub fn samples(&self) -> &[Sample] {
        &self.samples
    }
    pub fn sample(&self, side: u32) -> Option<&Sample> {
        self.samples.iter().find(|s| s.side == side)
    }
}

/// The image of `sample` as the grid draws it in a tile of `tile` (points:
/// the image box, fitted within a 6 point margin), shown within `room`:
/// the middle of it when it is larger. Whether it was cut to the room.
pub fn draw(ui: &mut egui::Ui, sample: &Sample, tile: Vec2, room: Vec2) -> bool {
    let shown = drawn_size(sample.size, tile);
    let view = shown.min(room);
    let (rect, _) = ui.allocate_exact_size(view, egui::Sense::hover());
    let part = Rect::from_center_size(Pos2::new(0.5, 0.5), view / shown);
    ui.painter()
        .rect_filled(rect, 0., Color32::from_rgb(21, 26, 33));
    ui.painter()
        .image(sample.texture.id(), rect, part, Color32::WHITE);
    view != shown
}

/// The samples side by side, each with its caption under it, within the
/// width there is. Returns whether any was cut to the room.
pub fn row(
    ui: &mut egui::Ui,
    shown: &[&Sample],
    tile: Vec2,
    caption: impl Fn(&Sample) -> egui::RichText,
) -> bool {
    const GAP: f32 = 16.;
    let room = Vec2::new(column(ui.available_width(), shown.len(), GAP), 360.);
    let mut cut = false;
    ui.horizontal_top(|ui| {
        // The row's own item spacing is the only gap between the samples, so
        // the sum in `column` is exact.
        ui.spacing_mut().item_spacing.x = GAP;
        for sample in shown {
            ui.vertical(|ui| {
                // The caption wraps under its image.
                ui.set_max_width(room.x);
                cut |= draw(ui, sample, tile, room);
                ui.label(caption(sample));
            });
        }
    });
    cut
}

/// The width of each of `n` columns laid side by side with `gap` between
/// them so that the row stays inside `width` (a whole point less, for
/// rounding): a wider row would widen the settings window, and the next
/// frame's row with it.
fn column(width: f32, n: usize, gap: f32) -> f32 {
    let n = n.max(1) as f32;
    ((width - gap * (n - 1.) - 1.) / n).floor().max(80.)
}

/// The size (points) an image of `size` pixels is drawn at in a grid tile
/// whose image box is `tile` (as `Viewer::grid` draws it).
pub fn drawn_size(size: [u32; 2], tile: Vec2) -> Vec2 {
    let dim = Vec2::new(size[0].max(1) as f32, size[1].max(1) as f32);
    let inner = (tile - Vec2::splat(12.)).max(Vec2::splat(1.));
    dim * (inner.x / dim.x).min(inner.y / dim.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_of_samples_never_widens_the_window_it_is_in() {
        let ctx = egui::Context::default();
        let sample = |side: u32, size: [u32; 2]| Sample {
            side,
            bytes: 12_345,
            size,
            texture: ctx.load_texture(
                "sample",
                egui::ColorImage::new([4, 4], Color32::WHITE),
                Default::default(),
            ),
        };
        let samples = [sample(256, [256, 171]), sample(512, [512, 341])];
        let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(1920., 1080.));
        // One sample, two, one again (as when the size is changed), each for
        // a few frames, with large tiles (cut to the room) and small ones.
        for tile in [Vec2::splat(400.), Vec2::splat(120.)] {
            let mut widths = Vec::new();
            for n in [1, 2, 2, 1, 2] {
                for _ in 0..4 {
                    let shown: Vec<&Sample> = samples.iter().take(n).collect();
                    let _ = ctx.run(
                        egui::RawInput {
                            screen_rect: Some(screen),
                            ..Default::default()
                        },
                        |ctx| {
                            let shown_in = egui::Window::new("Settings")
                                .default_width(750.)
                                .resizable(true)
                                .show(ctx, |ui| {
                                    // Settings pages fill the window's width.
                                    ui.separator();
                                    row(ui, &shown, tile, |s| {
                                        egui::RichText::new(format!(
                                            "{} px (the largest) · this image 12.1 KiB",
                                            s.side
                                        ))
                                    })
                                })
                                .unwrap();
                            widths.push(shown_in.response.rect.width());
                        },
                    );
                }
            }
            // The first frame lays the window out; after that it keeps its width.
            let settled = widths[1];
            assert!(
                widths[1..].iter().all(|w| (w - settled).abs() < 0.5),
                "{tile:?}: {widths:?}"
            );
        }
        assert_eq!(column(749., 2, 16.), 366.);
        assert_eq!(column(749., 1, 16.), 748.);
        assert_eq!(column(100., 2, 16.), 80.);
    }

    #[test]
    fn samples_are_stored_at_each_size_and_drawn_as_a_grid_tile() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.jpg");
        image::RgbImage::from_fn(1200, 800, |x, y| {
            image::Rgb([(x % 251) as u8, (y % 241) as u8, ((x ^ y) % 256) as u8])
        })
        .save(&path)
        .unwrap();
        let made = crate::imaging::thumbnail_samples(&path, &Settings::default()).unwrap();
        let sides: Vec<u32> = made.iter().map(|m| m.0).collect();
        assert_eq!(sides, crate::model::THUMBNAIL_SIDES);
        for window in made.windows(2) {
            // Each larger size takes more bytes.
            assert!(window[0].2 < window[1].2, "{} {}", window[0].2, window[1].2);
        }
        for (side, pixels, _) in &made {
            // Made from the largest, as existing thumbnails are made smaller.
            let size = crate::resize::fit(crate::resize::fit([1200, 800], 512), *side);
            assert_eq!([pixels.width(), pixels.height()], size);
            assert_eq!(size[0], *side);
        }
        // Drawn as the grid draws it: fitted within the margin.
        let near = |a: Vec2, b: Vec2| (a - b).length() < 0.01;
        let tile = Vec2::new(300., 300.);
        assert!(near(
            drawn_size([512, 341], tile),
            Vec2::new(288., 288. * 341. / 512.)
        ));
        assert!(near(drawn_size([200, 400], tile), Vec2::new(144., 288.)));
        // A wide tile: the height decides.
        let wide = drawn_size([512, 341], Vec2::new(300., 200.));
        assert!(near(wide, Vec2::new(188. * 512. / 341., 188.)), "{wide:?}");
        // The preview of the open image follows it (background, once).
        let ctx = egui::Context::default();
        let mut preview = Preview::default();
        let settings = Settings::default();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while preview.samples().is_empty() && std::time::Instant::now() < deadline {
            preview.want(&ctx, &path, &settings);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(preview.samples().len(), 5);
        assert!(!preview.busy() && preview.error().is_none());
        assert_eq!(preview.sample(256).unwrap().size, [256, 171]);
        let missing = dir.path().join("missing.jpg");
        while preview.error().is_none() && std::time::Instant::now() < deadline {
            preview.want(&ctx, &missing, &settings);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(preview.error().is_some() && preview.samples().is_empty());
    }
}
