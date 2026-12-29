//! Animations in the big image (the single image view and the image opened
//! from the grid): GIF, animated PNG (APNG) and animated WebP. The normal
//! image pipeline still shows the first frame (the still image) at once; a
//! background thread decodes the frames, uploads them as textures and the
//! player switches to them once a second frame exists. Grid thumbnails keep
//! the first frame.
use eframe::egui;
use image::{AnimationDecoder, ImageDecoder};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

/// Browsers show frames with a delay of 10 ms or less (often written by
/// tools that meant "as fast as possible") for 100 ms.
pub fn frame_delay(numer: u32, denom: u32) -> Duration {
    let ms = numer.checked_div(denom).unwrap_or(0);
    if ms <= 10 {
        Duration::from_millis(100)
    } else {
        Duration::from_millis(ms.into())
    }
}

/// The formats that may hold an animation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Gif,
    Png,
    WebP,
}

/// The animation format by the file's extension (`None`: not looked for one).
pub fn kind(path: &Path) -> Option<Kind> {
    let ext = path.extension()?.to_str()?;
    [("gif", Kind::Gif), ("png", Kind::Png), ("webp", Kind::WebP)]
        .into_iter()
        .find(|(name, _)| ext.eq_ignore_ascii_case(name))
        .map(|(_, kind)| kind)
}

/// What decoding the frames found.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Decoded {
    pub frames: usize,
    /// How many times the animation plays (`None`: without end).
    pub plays: Option<u32>,
}

/// How many times an animation plays. A GIF's loop count counts the
/// repetitions after the first play (as browsers read it); APNG and WebP
/// count every play.
fn plays(count: image::metadata::LoopCount, kind: Kind) -> Option<u32> {
    match count {
        image::metadata::LoopCount::Infinite => None,
        image::metadata::LoopCount::Finite(n) if kind == Kind::Gif => {
            Some(n.get().saturating_add(1))
        }
        image::metadata::LoopCount::Finite(n) => Some(n.get()),
    }
}

/// Decodes the composited frames of an animation in order, giving each with
/// its delay to `frame` (which returns false to stop). Stops with an error
/// before the frames would need more than `budget` bytes of RGBA. A still
/// PNG or WebP (or one that cannot be read: its own reading reports that)
/// gives no frames. With `colour`, frames with an embedded colour profile
/// are converted to sRGB (as the still image is).
pub fn decode_frames(
    path: &Path,
    budget: usize,
    colour: bool,
    cancel: &AtomicBool,
    frame: impl FnMut(egui::ColorImage, Duration) -> bool,
) -> anyhow::Result<Decoded> {
    crate::failures::guarded(|| frames_of(path, budget, colour, cancel, frame))
}
fn frames_of(
    path: &Path,
    budget: usize,
    colour: bool,
    cancel: &AtomicBool,
    mut frame: impl FnMut(egui::ColorImage, Duration) -> bool,
) -> anyhow::Result<Decoded> {
    let Some(kind) = kind(path) else {
        return Ok(Decoded::default());
    };
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(error) if kind == Kind::Gif => return Err(error.into()),
        Err(_) => return Ok(Decoded::default()),
    };
    let mut reader = std::io::BufReader::new(file);
    // The content decides: a WebP from the web may be named `.gif`.
    use std::io::BufRead;
    let kind = match image::guess_format(reader.fill_buf().unwrap_or_default()) {
        Ok(image::ImageFormat::Gif) => Kind::Gif,
        Ok(image::ImageFormat::Png) => Kind::Png,
        Ok(image::ImageFormat::WebP) => Kind::WebP,
        Ok(_) => return Ok(Decoded::default()),
        // Damaged: as the format it should be says.
        Err(_) => kind,
    };
    match kind {
        Kind::Gif => {
            let mut decoder = image::codecs::gif::GifDecoder::new(reader)?;
            admit(&mut decoder, budget)?;
            let plays = plays(decoder.loop_count(), kind);
            let frames = decoder.into_frames();
            play_frames(frames, plays, None, budget, cancel, &mut frame)
        }
        Kind::Png => {
            let Ok(mut decoder) = image::codecs::png::PngDecoder::new(reader) else {
                return Ok(Decoded::default());
            };
            if !decoder.is_apng().unwrap_or(false) {
                return Ok(Decoded::default());
            }
            admit(&mut decoder, budget)?;
            let conversion = conversion(colour, &mut decoder);
            let decoder = decoder.apng()?;
            let plays = plays(decoder.loop_count(), kind);
            let frames = decoder.into_frames();
            play_frames(frames, plays, conversion, budget, cancel, &mut frame)
        }
        Kind::WebP => {
            let Ok(mut decoder) = image::codecs::webp::WebPDecoder::new(reader) else {
                return Ok(Decoded::default());
            };
            if !decoder.has_animation() {
                return Ok(Decoded::default());
            }
            admit(&mut decoder, budget)?;
            let conversion = conversion(colour, &mut decoder);
            let plays = plays(decoder.loop_count(), kind);
            let source = std::io::BufReader::new(std::fs::File::open(path)?);
            let frames = crate::webp_animation::Frames::new(source, decoder.dimensions())?;
            let frames = image::Frames::new(Box::new(frames));
            play_frames(frames, plays, conversion, budget, cancel, &mut frame)
        }
    }
}

/// Refuses an animation whose one frame is over the `budget`, before any
/// memory is taken for it: a damaged file may claim 65535 x 65535 pixels,
/// and running out of memory ends the program. The decoder may take a few
/// frames' worth while it works.
fn admit(decoder: &mut impl image::ImageDecoder, budget: usize) -> anyhow::Result<()> {
    let (width, height) = decoder.dimensions();
    let frame = u64::from(width) * u64::from(height) * 4;
    anyhow::ensure!(frame <= budget as u64, too_large(budget));
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(frame * 4 + (16 << 20));
    decoder.set_limits(limits)?;
    Ok(())
}
fn too_large(budget: usize) -> String {
    format!(
        "the animation needs more than {} MB (limit in Settings); showing the first frame",
        budget >> 20
    )
}

/// The conversion of the animation's embedded colour profile to sRGB.
fn conversion(
    colour: bool,
    decoder: &mut impl image::ImageDecoder,
) -> Option<Arc<crate::colour::ToSrgb>> {
    if !colour {
        return None;
    }
    let icc = decoder.icc_profile().ok().flatten()?;
    crate::colour::ToSrgb::for_profile(&icc)
}

fn play_frames(
    frames: image::Frames<'_>,
    plays: Option<u32>,
    conversion: Option<Arc<crate::colour::ToSrgb>>,
    budget: usize,
    cancel: &AtomicBool,
    frame: &mut impl FnMut(egui::ColorImage, Duration) -> bool,
) -> anyhow::Result<Decoded> {
    let mut bytes = 0usize;
    let mut count = 0;
    for next in frames {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let next = next.map_err(|error| {
            anyhow::anyhow!("the animation could not be decoded ({error}); showing the first frame")
        })?;
        let (numer, denom) = next.delay().numer_denom_ms();
        let mut buffer = next.into_buffer();
        if let Some(conversion) = &conversion {
            conversion.apply(&mut buffer);
        }
        let size = [buffer.width() as usize, buffer.height() as usize];
        bytes = bytes.saturating_add(size[0] * size[1] * 4);
        anyhow::ensure!(bytes <= budget, too_large(budget));
        let color = egui::ColorImage::from_rgba_unmultiplied(size, buffer.as_raw());
        count += 1;
        if !frame(color, frame_delay(numer, denom)) {
            break;
        }
    }
    Ok(Decoded {
        frames: count,
        plays,
    })
}

enum Message {
    Frame(egui::TextureHandle, Duration),
    Done(Option<u32>),
    Stopped(String),
}

struct Playback {
    path: PathBuf,
    /// The budget, colour and filter it was made with.
    made: (usize, bool, egui::TextureOptions),
    frames: Vec<(egui::TextureHandle, Duration)>,
    rx: mpsc::Receiver<Message>,
    cancel: Arc<AtomicBool>,
    /// Every frame has arrived.
    complete: bool,
    /// Decoding stopped (too large or an error): the first frame stays.
    stopped: bool,
    /// How many times it plays (`None`: without end), and has played.
    plays: Option<u32>,
    played: u32,
    index: usize,
    due: Option<Instant>,
}
impl Drop for Playback {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}
impl Playback {
    fn receive(&mut self) -> Option<String> {
        let mut note = None;
        while let Ok(message) = self.rx.try_recv() {
            match message {
                Message::Frame(texture, delay) => self.frames.push((texture, delay)),
                Message::Done(plays) => {
                    self.complete = true;
                    self.plays = plays;
                }
                Message::Stopped(error) => {
                    self.stopped = true;
                    self.frames.clear();
                    note = Some(error);
                }
            }
        }
        note
    }
    /// Moves to the frame due at `now`. Returns the time until the next
    /// frame, or `None` while there is nothing to animate.
    fn advance(&mut self, now: Instant) -> Option<Duration> {
        if self.stopped || self.frames.len() < 2 || self.plays.is_some_and(|n| self.played >= n) {
            return None;
        }
        let due = self.due.get_or_insert(now + self.frames[0].1);
        // After a long stall (hidden window) start again from now rather
        // than racing through the missed frames.
        if now.saturating_duration_since(*due) > Duration::from_secs(1) {
            *due = now;
        }
        while now >= *due {
            let next = self.index + 1;
            if next < self.frames.len() {
                self.index = next;
            } else if self.complete {
                self.played += 1;
                if self.plays.is_some_and(|n| self.played >= n) {
                    // Played as many times as the file says: the last frame
                    // stays (as in browsers).
                    return None;
                }
                self.index = 0;
            } else {
                // Waiting for the next frame: the decoder wakes the UI when
                // it arrives; this is only a fallback.
                return Some(Duration::from_millis(100));
            }
            *due += self.frames[self.index].1;
        }
        Some(due.saturating_duration_since(now))
    }
    fn texture(&self) -> Option<egui::TextureId> {
        (!self.stopped && self.frames.len() >= 2).then(|| self.frames[self.index].0.id())
    }
}

#[derive(Default)]
pub struct Player {
    playing: Option<Playback>,
    used: bool,
}
impl Player {
    /// The frame to show now for `path`, or `None` when the normal (first
    /// frame) texture should be shown: not an animation, a single frame,
    /// still waiting for the second frame, or decoding stopped. The returned
    /// note explains a stop once.
    pub fn frame(
        &mut self,
        ctx: &egui::Context,
        path: &Path,
        budget_mb: usize,
        colour: bool,
        filter: egui::TextureOptions,
        now: Instant,
    ) -> (Option<egui::TextureId>, Option<String>) {
        self.used = true;
        if kind(path).is_none() {
            self.playing = None;
            return (None, None);
        }
        let made = (budget_mb << 20, colour, filter);
        if (self.playing.as_ref()).is_none_or(|p| p.path != path || p.made != made) {
            self.playing = Some(start(ctx, path, made));
        }
        let playback = self.playing.as_mut().unwrap();
        let note = playback.receive();
        if let Some(wait) = playback.advance(now) {
            ctx.request_repaint_after(wait);
        }
        (playback.texture(), note)
    }
    /// `paths` are other images now (`None`: any can be): one that plays is
    /// read again, also when it was too short or damaged before.
    pub fn changed(&mut self, paths: Option<&[PathBuf]>) {
        self.playing
            .take_if(|p| paths.is_none_or(|paths| paths.contains(&p.path)));
    }
    /// Frees the frames when no big image asked for them this frame.
    pub fn end_frame(&mut self) {
        if !std::mem::take(&mut self.used) {
            self.playing = None;
        }
    }
}

fn start(ctx: &egui::Context, path: &Path, made: (usize, bool, egui::TextureOptions)) -> Playback {
    let (budget, colour, filter) = made;
    let (tx, rx) = mpsc::channel();
    let cancel = Arc::new(AtomicBool::new(false));
    let (thread_ctx, thread_path, thread_cancel) = (ctx.clone(), path.to_owned(), cancel.clone());
    let _ = std::thread::Builder::new()
        .name("animation frames".into())
        .spawn(move || {
            let name = thread_path.to_string_lossy().into_owned();
            let mut index = 0;
            let result = decode_frames(
                &thread_path,
                budget,
                colour,
                &thread_cancel,
                |color, delay| {
                    let texture = thread_ctx.load_texture(format!("{name}#{index}"), color, filter);
                    index += 1;
                    // Wake the UI once the second frame makes playback possible.
                    if index >= 2 {
                        thread_ctx.request_repaint();
                    }
                    tx.send(Message::Frame(texture, delay)).is_ok()
                },
            );
            let _ = tx.send(match result {
                Ok(decoded) => Message::Done(decoded.plays),
                Err(error) => Message::Stopped(format!("{error:#}")),
            });
            thread_ctx.request_repaint();
        });
    Playback {
        path: path.to_owned(),
        made,
        frames: Vec::new(),
        rx,
        cancel,
        complete: false,
        stopped: false,
        plays: None,
        played: 0,
        index: 0,
        due: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{codecs::gif::GifEncoder, Delay, Frame, Rgba, RgbaImage};

    fn write_gif(path: &Path, frames: &[(u8, u32)], size: u32) {
        write_gif_repeat(path, frames, size, image::codecs::gif::Repeat::Infinite);
    }

    fn write_gif_repeat(
        path: &Path,
        frames: &[(u8, u32)],
        size: u32,
        repeat: image::codecs::gif::Repeat,
    ) {
        let file = std::fs::File::create(path).unwrap();
        let mut encoder = GifEncoder::new(file);
        encoder.set_repeat(repeat).unwrap();
        for (gray, ms) in frames {
            let buffer = RgbaImage::from_pixel(size, size, Rgba([*gray, *gray, *gray, 255]));
            encoder
                .encode_frame(Frame::from_parts(
                    buffer,
                    0,
                    0,
                    Delay::from_numer_denom_ms(*ms, 1),
                ))
                .unwrap();
        }
    }

    fn write_apng(path: &Path, frames: &[(u8, u16)], size: u32, plays: u32) {
        let file = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
        let mut encoder = png::Encoder::new(file, size, size);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_animated(frames.len() as u32, plays).unwrap();
        let mut writer = encoder.write_header().unwrap();
        for (gray, ms) in frames {
            writer.set_frame_delay(*ms, 1000).unwrap();
            let buffer = RgbaImage::from_pixel(size, size, Rgba([*gray, *gray, *gray, 255]));
            writer.write_image_data(buffer.as_raw()).unwrap();
        }
        writer.finish().unwrap();
    }

    /// An animated WebP: each frame a lossless still WebP's `VP8L` chunk in
    /// an `ANMF` chunk.
    fn write_webp(path: &Path, frames: &[(u8, u32)], size: u32, loops: u16) {
        fn chunk(name: &[u8], data: &[u8]) -> Vec<u8> {
            let mut out = name.to_vec();
            out.extend((data.len() as u32).to_le_bytes());
            out.extend(data);
            if data.len() % 2 == 1 {
                out.push(0);
            }
            out
        }
        let u24 = |v: u32| v.to_le_bytes()[..3].to_vec();
        let mut body = b"WEBP".to_vec();
        // Flags: animation and alpha.
        let mut vp8x = vec![0x02 | 0x10, 0, 0, 0];
        vp8x.extend(u24(size - 1));
        vp8x.extend(u24(size - 1));
        body.extend(chunk(b"VP8X", &vp8x));
        let mut anim = vec![0u8; 4];
        anim.extend(loops.to_le_bytes());
        body.extend(chunk(b"ANIM", &anim));
        for (gray, ms) in frames {
            let mut still = vec![];
            let buffer = RgbaImage::from_pixel(size, size, Rgba([*gray, *gray, *gray, 255]));
            image::codecs::webp::WebPEncoder::new_lossless(&mut still)
                .encode(buffer.as_raw(), size, size, image::ExtendedColorType::Rgba8)
                .unwrap();
            assert_eq!(&still[12..16], b"VP8L");
            let mut anmf = vec![];
            for v in [0, 0, size - 1, size - 1, *ms] {
                anmf.extend(u24(v));
            }
            // Flags: no blending (each frame replaces the canvas exactly).
            anmf.push(0b10);
            anmf.extend(&still[12..]);
            body.extend(chunk(b"ANMF", &anmf));
        }
        let mut file = b"RIFF".to_vec();
        file.extend((body.len() as u32).to_le_bytes());
        file.extend(body);
        std::fs::write(path, file).unwrap();
    }

    fn decode_all(path: &Path) -> (Decoded, Vec<(u8, u128)>) {
        let mut seen = vec![];
        let decoded = decode_frames(
            path,
            1 << 20,
            true,
            &AtomicBool::new(false),
            |color, delay| {
                seen.push((color.pixels[0].r(), delay.as_millis()));
                true
            },
        )
        .unwrap();
        (decoded, seen)
    }

    /// A damaged header claiming a huge screen, or a frame larger than it:
    /// an error, not all the memory there is.
    #[test]
    fn a_gif_claiming_a_huge_size_is_refused_before_memory_is_taken() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.gif");
        let mut plain = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut plain);
            for shade in [10, 200] {
                let frame = image::RgbaImage::from_pixel(8, 6, image::Rgba([shade, 0, 0, 255]));
                encoder.encode_frame(image::Frame::new(frame)).unwrap();
            }
        }
        let run = |data: &[u8]| {
            std::fs::write(&path, data).unwrap();
            let cancel = AtomicBool::new(false);
            decode_frames(&path, 64 << 20, true, &cancel, |_, _| true)
        };
        assert_eq!(run(&plain).unwrap().frames, 2);
        let mut screen = plain.clone();
        screen[6..10].fill(0xff);
        let error = run(&screen).unwrap_err().to_string();
        assert!(error.contains("more than 64 MB"), "{error}");
        // The first frame's own width and height.
        let mut frame = plain.clone();
        let at = (13..frame.len())
            .find(|i| frame[*i..].starts_with(&[0x2c, 0, 0, 0, 0, 8, 0, 6, 0]))
            .unwrap();
        frame[at + 5..at + 9].fill(0xff);
        assert!(run(&frame).is_err());
    }
    #[test]
    fn apng_and_webp_animations_decode_with_their_delays_and_plays() {
        let dir = tempfile::tempdir().unwrap();
        let apng = dir.path().join("a.png");
        write_apng(&apng, &[(0, 50), (255, 120), (40, 0)], 8, 2);
        let (decoded, seen) = decode_all(&apng);
        assert_eq!(
            decoded,
            Decoded {
                frames: 3,
                plays: Some(2)
            }
        );
        assert_eq!(seen, vec![(0, 50), (255, 120), (40, 100)]);
        let webp = dir.path().join("a.webp");
        write_webp(&webp, &[(10, 60), (200, 80)], 8, 0);
        let (decoded, seen) = decode_all(&webp);
        assert_eq!(
            decoded,
            Decoded {
                frames: 2,
                plays: None
            }
        );
        assert_eq!(seen, vec![(10, 60), (200, 80)]);
        write_webp(&webp, &[(10, 60), (200, 80)], 8, 3);
        assert_eq!(decode_all(&webp).0.plays, Some(3));
        // A GIF's loop count is the repetitions after the first play.
        let gif = dir.path().join("a.gif");
        write_gif_repeat(
            &gif,
            &[(0, 40), (255, 40)],
            8,
            image::codecs::gif::Repeat::Finite(2),
        );
        assert_eq!(
            decode_all(&gif).0,
            Decoded {
                frames: 2,
                plays: Some(3)
            }
        );
        // Named as another format: played all the same.
        for (from, name) in [(&webp, "webp.gif"), (&gif, "gif.png"), (&apng, "png.webp")] {
            let path = dir.path().join(name);
            std::fs::copy(from, &path).unwrap();
            assert_eq!(decode_all(&path), decode_all(from), "{name}");
        }
        // Still images, or none at all: nothing to play, no error.
        let still = RgbaImage::from_pixel(8, 8, Rgba([1, 2, 3, 255]));
        for name in ["still.png", "still.webp"] {
            let path = dir.path().join(name);
            still.save(&path).unwrap();
            assert_eq!(decode_all(&path), (Decoded::default(), vec![]));
        }
        std::fs::copy(dir.path().join("still.png"), dir.path().join("still.gif")).unwrap();
        for name in ["none.png", "none.webp", "a.jpg", "still.gif"] {
            assert_eq!(decode_all(&dir.path().join(name)).0, Decoded::default());
        }
        assert!(decode_frames(
            &dir.path().join("none.gif"),
            1 << 20,
            true,
            &AtomicBool::new(false),
            |_, _| true
        )
        .is_err());
    }

    #[test]
    fn short_delays_play_like_in_browsers() {
        assert_eq!(frame_delay(0, 1), Duration::from_millis(100));
        assert_eq!(frame_delay(10, 1), Duration::from_millis(100));
        assert_eq!(frame_delay(20, 1), Duration::from_millis(20));
        assert_eq!(frame_delay(70, 1), Duration::from_millis(70));
        assert_eq!(frame_delay(5, 0), Duration::from_millis(100));
        assert_eq!(kind(Path::new("a/B.GIF")), Some(Kind::Gif));
        assert_eq!(kind(Path::new("a.png")), Some(Kind::Png));
        assert_eq!(kind(Path::new("a.WebP")), Some(Kind::WebP));
        assert_eq!(kind(Path::new("a.jpg")), None);
        assert_eq!(kind(Path::new("gif")), None);
    }

    #[test]
    fn frames_decode_in_order_with_their_delays_and_stop_at_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gif");
        write_gif(&path, &[(0, 50), (128, 120), (255, 0)], 16);
        let cancel = AtomicBool::new(false);
        let mut seen = vec![];
        let n = decode_frames(&path, 1 << 20, true, &cancel, |color, delay| {
            seen.push((color.pixels[0].r(), delay.as_millis()));
            true
        })
        .unwrap();
        assert_eq!(
            n,
            Decoded {
                frames: 3,
                plays: None
            }
        );
        assert_eq!(seen.len(), 3);
        assert_eq!(seen[0], (0, 50));
        assert_eq!(seen[1].1, 120);
        assert!(seen[1].0 > 100 && seen[1].0 < 160, "{seen:?}");
        assert_eq!(seen[2], (255, 100));
        // Two 16×16 frames fit in 2 KiB, the third does not.
        let mut count = 0;
        let error = decode_frames(&path, 2 * 16 * 16 * 4, true, &cancel, |_, _| {
            count += 1;
            true
        })
        .unwrap_err();
        assert_eq!(count, 2);
        assert!(error.to_string().contains("showing the first frame"));
    }

    fn playback(ctx: &egui::Context, delays: &[u64], complete: bool) -> Playback {
        let (_, rx) = mpsc::channel();
        let frames = delays
            .iter()
            .map(|ms| {
                let texture = ctx.load_texture(
                    "frame",
                    egui::ColorImage::new([1, 1], egui::Color32::BLACK),
                    egui::TextureOptions::LINEAR,
                );
                (texture, Duration::from_millis(*ms))
            })
            .collect();
        Playback {
            path: "a.gif".into(),
            made: (0, true, egui::TextureOptions::LINEAR),
            frames,
            rx,
            cancel: Arc::default(),
            complete,
            stopped: false,
            plays: None,
            played: 0,
            index: 0,
            due: None,
        }
    }

    #[test]
    fn playback_follows_frame_delays_loops_and_waits_for_missing_frames() {
        let ctx = egui::Context::default();
        let t0 = Instant::now();
        let ms = |n: u64| t0 + Duration::from_millis(n);
        let mut p = playback(&ctx, &[100, 50, 200], true);
        assert_eq!(p.advance(t0), Some(Duration::from_millis(100)));
        assert_eq!(p.index, 0);
        p.advance(ms(99));
        assert_eq!(p.index, 0);
        assert_eq!(p.advance(ms(100)), Some(Duration::from_millis(50)));
        assert_eq!(p.index, 1);
        p.advance(ms(160));
        assert_eq!(p.index, 2);
        // Loops back to the first frame.
        p.advance(ms(350));
        assert_eq!(p.index, 0);
        let first = p.texture();
        p.advance(ms(450));
        assert_ne!(p.texture(), first);
        // Not complete yet: the last arrived frame stays until the next one.
        let mut p = playback(&ctx, &[100, 100], false);
        p.advance(t0);
        p.advance(ms(250));
        assert_eq!(p.index, 1);
        assert!(p.advance(ms(400)).is_some());
        assert_eq!(p.index, 1);
        // One frame, or stopped: nothing to animate.
        let mut single = playback(&ctx, &[100], true);
        assert_eq!(single.advance(t0), None);
        assert_eq!(single.texture(), None);
        let mut stopped = playback(&ctx, &[100, 100], false);
        stopped.stopped = true;
        assert_eq!(stopped.advance(t0), None);
        assert_eq!(stopped.texture(), None);
        // Played as many times as the file says: the last frame stays.
        let mut twice = playback(&ctx, &[100, 100], true);
        twice.plays = Some(2);
        twice.advance(t0);
        twice.advance(ms(250));
        assert_eq!(twice.index, 0);
        assert!(twice.advance(ms(350)).is_some());
        assert_eq!(twice.index, 1);
        assert_eq!(twice.advance(ms(400)), None);
        assert_eq!(twice.index, 1);
        assert_eq!(twice.advance(ms(5000)), None);
        assert_eq!(twice.index, 1);
        assert!(twice.texture().is_some());
    }

    /// A file still being written, then whole, then another one under the name.
    #[test]
    fn a_changed_file_plays_anew() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gif");
        write_gif(&path, &[(10, 50), (200, 50)], 8);
        let whole = std::fs::read(&path).unwrap();
        std::fs::write(&path, &whole[..whole.len() / 2]).unwrap();
        let ctx = egui::Context::default();
        let mut player = Player::default();
        let filter = egui::TextureOptions::LINEAR;
        let mut plays = |changed: Option<&Path>, colour: bool| {
            if let Some(path) = changed {
                player.changed(Some(&[path.to_path_buf()]));
            }
            let end = Instant::now() + Duration::from_secs(10);
            loop {
                let now = Instant::now();
                let (frame, note) = player.frame(&ctx, &path, 64, colour, filter, now);
                let playing = player.playing.as_ref().unwrap();
                if note.is_some() || playing.stopped || playing.complete {
                    return (frame.is_some(), playing.frames.len());
                }
                assert!(now < end);
                std::thread::sleep(Duration::from_millis(2));
            }
        };
        assert!(!plays(None, true).0);
        std::fs::write(&path, &whole).unwrap();
        // (Another image changed: nothing to do with this one.)
        assert!(!plays(Some(Path::new("b.gif")), true).0);
        assert_eq!(plays(Some(&path), true), (true, 2));
        write_gif(&path, &[(10, 50), (200, 50), (90, 50)], 8);
        assert_eq!(plays(None, true), (true, 2));
        assert_eq!(plays(Some(&path), true), (true, 3));
        // The settings it was made with changed.
        write_gif(&path, &[(10, 50), (200, 50)], 8);
        assert_eq!(plays(None, false), (true, 2));
    }
    #[test]
    fn player_plays_a_real_gif_and_frees_it_when_not_shown() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.gif");
        write_gif(&path, &[(0, 40), (255, 40), (90, 40)], 8);
        let ctx = egui::Context::default();
        let mut player = Player::default();
        let filter = egui::TextureOptions::LINEAR;
        let start = Instant::now();
        let end = start + Duration::from_secs(10);
        let mut shown = std::collections::HashSet::new();
        let mut now = start;
        while shown.len() < 3 {
            assert!(Instant::now() < end, "frames never arrived");
            if let (Some(id), _) = player.frame(&ctx, &path, 64, true, filter, now) {
                shown.insert(id);
            }
            player.end_frame();
            now += Duration::from_millis(20);
            std::thread::yield_now();
        }
        // A still image clears it; so does a frame where nothing asked.
        assert_eq!(
            player
                .frame(&ctx, Path::new("b.jpg"), 64, true, filter, now)
                .0,
            None
        );
        assert!(player.playing.is_none());
        // A PNG that is not animated: the normal image, no note.
        let still = dir.path().join("still.png");
        RgbaImage::from_pixel(8, 8, Rgba([1, 2, 3, 255]))
            .save(&still)
            .unwrap();
        for _ in 0..50 {
            assert_eq!(
                player.frame(&ctx, &still, 64, true, filter, Instant::now()),
                (None, None)
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        // An animated WebP plays.
        let webp = dir.path().join("a.webp");
        write_webp(&webp, &[(0, 40), (255, 40), (90, 40)], 8, 0);
        let mut shown = std::collections::HashSet::new();
        let mut now = Instant::now();
        while shown.len() < 3 {
            assert!(Instant::now() < end, "WebP frames never arrived");
            if let (Some(id), _) = player.frame(&ctx, &webp, 64, true, filter, now) {
                shown.insert(id);
            }
            player.end_frame();
            now += Duration::from_millis(20);
            std::thread::yield_now();
        }
        player.frame(&ctx, &path, 64, true, filter, now);
        player.end_frame();
        assert!(player.playing.is_some());
        player.end_frame();
        assert!(player.playing.is_none());
        // Over the budget: a note and the first frame (no animation texture).
        let big = dir.path().join("big.gif");
        write_gif(&big, &[(0, 40), (255, 40)], 600);
        let mut note = None;
        while note.is_none() {
            assert!(Instant::now() < end, "no note");
            let (id, n) = player.frame(&ctx, &big, 1, true, filter, Instant::now());
            assert_eq!(id, None);
            note = n;
            std::thread::yield_now();
        }
        assert!(note.unwrap().contains("1 MB"));
    }
}
