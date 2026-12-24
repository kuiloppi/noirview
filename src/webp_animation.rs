//! The frames of an animated WebP put together as the file says. The decoder
//! used does not clear a frame's place after it, which left the earlier
//! frames in a see-through animation.
use image::{
    codecs::webp::WebPDecoder, error::ImageError, Delay, DynamicImage, Frame, ImageDecoder,
    ImageResult, Rgba, RgbaImage,
};
use std::io::{self, BufRead, Read, Seek, SeekFrom};

pub struct Frames<R> {
    source: R,
    canvas: RgbaImage,
    /// The place of the frame shown, when it is cleared for the next one.
    clear: Option<[u32; 4]>,
    ended: bool,
}
impl<R: BufRead + Seek> Frames<R> {
    /// `size`: the canvas, as the decoder read it from the same file.
    pub fn new(mut source: R, size: (u32, u32)) -> io::Result<Self> {
        source.seek(SeekFrom::Start(12))?;
        Ok(Self {
            source,
            canvas: RgbaImage::new(size.0, size.1),
            clear: None,
            ended: false,
        })
    }
    /// The next frame's chunk (`None`: no more of them).
    fn chunk(&mut self) -> io::Result<Option<Vec<u8>>> {
        loop {
            let mut head = [0; 8];
            match self.source.read_exact(&mut head) {
                Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
                read => read?,
            }
            let len = u32::from_le_bytes([head[4], head[5], head[6], head[7]]) as u64;
            let padded = len + len % 2;
            if &head[..4] != b"ANMF" {
                self.source.seek_relative(padded as i64)?;
                continue;
            }
            let mut data = vec![];
            self.source.by_ref().take(padded).read_to_end(&mut data)?;
            if (data.len() as u64) < len {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            return Ok(Some(data));
        }
    }
    fn frame(&mut self) -> ImageResult<Option<Frame>> {
        let Some(data) = self.chunk()? else {
            return Ok(None);
        };
        let wrong = || ImageError::IoError(io::Error::other("a frame is damaged"));
        let (head, image) = data.split_at_checked(16).ok_or_else(wrong)?;
        let number = |at: usize| u32::from_le_bytes([head[at], head[at + 1], head[at + 2], 0]);
        let [x, y, w, h] = [number(0) * 2, number(3) * 2, number(6) + 1, number(9) + 1];
        let (duration, replace, clear) = (number(12), head[15] & 2 != 0, head[15] & 1 != 0);
        if x + w > self.canvas.width() || y + h > self.canvas.height() {
            return Err(wrong());
        }
        let image = still(image, w, h)?;
        if image.dimensions() != (w, h) {
            return Err(wrong());
        }
        if let Some([x, y, w, h]) = self.clear.take() {
            for y in y..y + h {
                for x in x..x + w {
                    self.canvas.put_pixel(x, y, Rgba([0; 4]));
                }
            }
        }
        for (at_x, at_y, pixel) in image.enumerate_pixels() {
            let under = self.canvas.get_pixel_mut(x + at_x, y + at_y);
            *under = if replace {
                *pixel
            } else {
                over(*pixel, *under)
            };
        }
        self.clear = clear.then_some([x, y, w, h]);
        let delay = Delay::from_numer_denom_ms(duration, 1);
        Ok(Some(Frame::from_parts(self.canvas.clone(), 0, 0, delay)))
    }
}
impl<R: BufRead + Seek> Iterator for Frames<R> {
    type Item = ImageResult<Frame>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.ended {
            return None;
        }
        let next = self.frame().transpose();
        self.ended = !matches!(next, Some(Ok(_)));
        next
    }
}
/// One frame's image, read as a file of its own.
fn still(chunks: &[u8], w: u32, h: u32) -> ImageResult<RgbaImage> {
    let mut file = b"RIFF\0\0\0\0WEBP".to_vec();
    if chunks.starts_with(b"ALPH") {
        file.extend(b"VP8X\x0a\0\0\0\x10\0\0\0");
        file.extend(&(w - 1).to_le_bytes()[..3]);
        file.extend(&(h - 1).to_le_bytes()[..3]);
    }
    file.extend(chunks);
    let len = (file.len() - 8) as u32;
    file[4..8].copy_from_slice(&len.to_le_bytes());
    let mut decoder = WebPDecoder::new(io::Cursor::new(file))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(w);
    limits.max_image_height = Some(h);
    decoder.set_limits(limits)?;
    Ok(DynamicImage::from_decoder(decoder)?.into_rgba8())
}
/// `top` over `under`, neither multiplied by its alpha.
fn over(top: Rgba<u8>, under: Rgba<u8>) -> Rgba<u8> {
    match (top[3], under[3]) {
        (255, _) | (_, 0) => return top,
        (0, _) => return under,
        _ => {}
    }
    let (a, b) = (top[3] as u32 * 255, under[3] as u32 * (255 - top[3] as u32));
    let all = a + b;
    let mix = |i: usize| ((top[i] as u32 * a + under[i] as u32 * b + all / 2) / all) as u8;
    Rgba([mix(0), mix(1), mix(2), ((all + 127) / 255) as u8])
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A lossy WebP image of 61 x 43 pixels: a slope of colour.
    #[rustfmt::skip]
    pub const LOSSY_WEBP: &[u8] = &[
        82, 73, 70, 70, 194, 0, 0, 0, 87, 69, 66, 80, 86, 80, 56, 32,
        182, 0, 0, 0, 48, 6, 0, 157, 1, 42, 61, 0, 43, 0, 62, 177,
        76, 157, 73, 191, 191, 162, 162, 48, 26, 172, 3, 240, 22, 9, 102, 51,
        127, 235, 0, 77, 213, 108, 34, 7, 82, 44, 100, 2, 36, 11, 69, 148,
        112, 67, 48, 213, 136, 189, 46, 235, 30, 43, 255, 255, 236, 128, 0, 254,
        240, 203, 22, 119, 244, 119, 244, 146, 248, 159, 14, 180, 76, 125, 166, 75,
        130, 215, 95, 22, 250, 228, 69, 249, 135, 235, 25, 104, 192, 249, 16, 135,
        19, 216, 163, 105, 103, 65, 235, 7, 228, 122, 83, 134, 29, 222, 156, 207,
        227, 43, 3, 142, 173, 7, 222, 250, 232, 138, 110, 185, 213, 176, 255, 172,
        57, 13, 254, 50, 25, 171, 106, 70, 168, 173, 238, 185, 31, 141, 159, 197,
        119, 249, 94, 83, 231, 220, 227, 13, 60, 84, 221, 18, 113, 20, 247, 255,
        254, 46, 191, 229, 160, 15, 25, 181, 175, 240, 14, 81, 103, 213, 35, 28,
        190, 17, 91, 64, 244, 255, 102, 0, 0, 0,
    ];

    /// One frame: place and side, colour, flags (1: cleared after, 2: not
    /// blended), as an 8 x 8 animation has it.
    pub type Part = (u32, u32, u32, [u8; 4], u8);
    pub fn animation(parts: &[Part]) -> Vec<u8> {
        let mut body = b"WEBPVP8X\x0a\0\0\0\x12\0\0\0\x07\0\0\x07\0\0".to_vec();
        body.extend(b"ANIM\x06\0\0\0\0\0\0\0\0\0");
        for (x, y, side, colour, flags) in parts {
            let mut still = vec![];
            let pixels = RgbaImage::from_pixel(*side, *side, Rgba(*colour));
            image::codecs::webp::WebPEncoder::new_lossless(&mut still)
                .encode(&pixels, *side, *side, image::ExtendedColorType::Rgba8)
                .unwrap();
            let mut data = vec![];
            for v in [x / 2, y / 2, side - 1, side - 1, 50] {
                data.extend(&v.to_le_bytes()[..3]);
            }
            data.push(*flags);
            data.extend(&still[12..]);
            body.extend(b"ANMF");
            body.extend((data.len() as u32).to_le_bytes());
            body.extend(data);
        }
        let mut file = b"RIFF".to_vec();
        file.extend((body.len() as u32).to_le_bytes());
        file.extend(body);
        file
    }
    fn frames(file: &[u8]) -> Vec<RgbaImage> {
        Frames::new(io::Cursor::new(file), (8, 8))
            .unwrap()
            .map(|f| f.unwrap().into_buffer())
            .collect()
    }
    #[test]
    fn a_frame_is_cleared_after_it_blended_or_put_in_place_as_the_file_says() {
        let (red, half, none) = ([200, 0, 0, 255], [0, 100, 0, 128], [0; 4]);
        let file = animation(&[
            (0, 0, 4, red, 1),
            (4, 4, 4, red, 0),
            (4, 4, 2, half, 0),
            (6, 6, 2, half, 2),
            (0, 0, 8, half, 0),
        ]);
        let frames = frames(&file);
        assert_eq!(frames.len(), 5);
        let at = |i: usize, x, y| frames[i].get_pixel(x, y).0;
        assert_eq!((at(0, 1, 1), at(0, 5, 5)), (red, none));
        // The first one's place is empty again.
        assert_eq!((at(1, 1, 1), at(1, 5, 5)), (none, red));
        // Half green over red, and in place of it.
        let mixed = [100, 50, 0, 255];
        assert_eq!((at(2, 5, 5), at(2, 7, 7)), (mixed, red));
        assert_eq!((at(3, 5, 5), at(3, 7, 7)), (mixed, half));
        assert_eq!(at(4, 1, 1), half);
        let both = at(4, 7, 7);
        assert_eq!(both, [0, 100, 0, 192]);
        // The same through the player's reading.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.webp");
        std::fs::write(&path, &file).unwrap();
        let mut seen = vec![];
        let cancel = std::sync::atomic::AtomicBool::new(false);
        crate::animation::decode_frames(&path, 1 << 20, true, &cancel, |image, _| {
            seen.push(image.pixels[9].a());
            true
        })
        .unwrap();
        assert_eq!(seen, [255, 0, 0, 0, 128]);
    }
    #[test]
    fn a_cut_off_or_damaged_animation_ends_in_an_error_or_early() {
        let file = animation(&[(0, 0, 8, [9; 4], 1), (2, 2, 4, [99; 4], 0)]);
        for end in 12..file.len() {
            let cut = Frames::new(io::Cursor::new(&file[..end]), (8, 8)).unwrap();
            assert!(cut.filter(|f| f.is_ok()).count() < 2, "{end}");
            let mut wrong = file.clone();
            wrong[end] ^= 0x55;
            let frames = Frames::new(io::Cursor::new(&wrong), (8, 8)).unwrap();
            assert!(frames.count() <= 3, "{end}");
        }
        // A frame outside the canvas.
        let file = animation(&[(6, 0, 4, [9; 4], 0)]);
        let mut frames = Frames::new(io::Cursor::new(&file), (8, 8)).unwrap();
        assert!(frames.next().unwrap().is_err() && frames.next().is_none());
    }
}
