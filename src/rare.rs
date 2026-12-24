//! Kinds of image files the decoders used refuse, made ready for them: TIFF
//! images of palette colours and icons of any PNG.
use image::{DynamicImage, RgbImage};

/// The colours of a palette image, by index.
pub type Palette = Vec<[u8; 3]>;

/// Makes the file `data` readable. A palette TIFF is read as grey levels
/// (they are its indexes) and given its colours by `coloured`.
pub fn ready(data: Vec<u8>) -> (Vec<u8>, Option<Palette>) {
    if data.starts_with(&[0, 0, 1, 0]) {
        return (largest_icon(data), None);
    }
    let mut data = data;
    let palette = read_as_indexes(&mut data);
    (data, palette)
}
/// The indexes of `image` as their colours.
pub fn coloured(image: DynamicImage, palette: &Palette) -> DynamicImage {
    let DynamicImage::ImageLuma8(indexes) = image else {
        return image;
    };
    let mut out = RgbImage::new(indexes.width(), indexes.height());
    for (pixel, index) in out.pixels_mut().zip(indexes.pixels()) {
        pixel.0 = palette.get(index[0] as usize).copied().unwrap_or_default();
    }
    out.into()
}
/// The icon's largest image, of the most colours: a PNG as it is, others as
/// an icon of that image alone.
fn largest_icon(mut data: Vec<u8>) -> Vec<u8> {
    const ENTRY: usize = 16;
    let Some(&[low, high]) = data.get(4..6) else {
        return data;
    };
    let count = u16::from_le_bytes([low, high]) as usize;
    let side = |b: u8| if b == 0 { 256 } else { b as u32 };
    let (entries, _) = data[6..].as_chunks::<ENTRY>();
    let best = entries.iter().take(count).max_by_key(|e| {
        let bits = u16::from_le_bytes([e[6], e[7]]);
        (side(e[0]) * side(e[1]), bits)
    });
    let Some(best) = best.copied() else {
        return data;
    };
    let number = |at: usize| u32::from_le_bytes(best[at..at + 4].try_into().unwrap()) as usize;
    let (len, start) = (number(8), number(12));
    let image = data.get(start..start.saturating_add(len).min(data.len()));
    if let Some(png) = image.filter(|i| i.starts_with(b"\x89PNG\r\n\x1a\n")) {
        return png.to_vec();
    }
    data[4..6].copy_from_slice(&1u16.to_le_bytes());
    data[6..6 + ENTRY].copy_from_slice(&best);
    data
}
/// A TIFF whose first image has 8-bit palette colours is changed to grey
/// levels in place. Returns its colours.
fn read_as_indexes(data: &mut [u8]) -> Option<Palette> {
    let little = match data.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let short = |at: usize| -> Option<u16> {
        let bytes = data.get(at..at.checked_add(2)?)?.try_into().ok()?;
        Some(if little {
            u16::from_le_bytes(bytes)
        } else {
            u16::from_be_bytes(bytes)
        })
    };
    let long = |at: usize| -> Option<usize> {
        let (a, b) = (short(at)? as usize, short(at.checked_add(2)?)? as usize);
        Some(if little { b << 16 | a } else { a << 16 | b })
    };
    let first = long(4)?;
    let (mut kind, mut bits, mut colours) = (None, None, None);
    for i in 0..short(first)? as usize {
        let entry = first + 2 + i * 12;
        match short(entry)? {
            258 => bits = short(entry + 8),
            262 => kind = Some(entry + 8),
            320 => colours = Some((long(entry + 4)?, long(entry + 8)?)),
            _ => {}
        }
    }
    let (kind, (count, start)) = (kind?, colours?);
    if short(kind)? != 3 || bits? != 8 || count != 3 * 256 {
        return None;
    }
    let values: Vec<u16> = (0..count)
        .map(|i| short(start.checked_add(i * 2)?))
        .collect::<Option<_>>()?;
    // Some programs write 8-bit values.
    let shift = if values.iter().all(|v| *v < 256) {
        0
    } else {
        8
    };
    let value = |i: usize| (values[i] >> shift) as u8;
    let palette = (0..256)
        .map(|i| [value(i), value(256 + i), value(512 + i)])
        .collect();
    let grey = if little { [1, 0] } else { [0, 1] };
    data[kind..kind + 2].copy_from_slice(&grey);
    Some(palette)
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use image::{codecs::png::PngEncoder, ExtendedColorType, ImageEncoder};

    /// A 2-pixel-high TIFF of the indexes `0..w`.
    pub fn palette_tiff(little: bool, w: u16, colour: impl Fn(u8) -> [u16; 3]) -> Vec<u8> {
        let short = |v: u16| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let long = |v: u32| {
            if little {
                v.to_le_bytes()
            } else {
                v.to_be_bytes()
            }
        };
        let mut out = if little { b"II*\0" } else { b"MM\0*" }.to_vec();
        let pixels: Vec<u8> = (0..w * 2).map(|i| (i % w) as u8).collect();
        let map = 8 + pixels.len() as u32;
        out.extend(long(map + 1536));
        out.extend(&pixels);
        for part in 0..3 {
            (0..=255).for_each(|i| out.extend(short(colour(i)[part])));
        }
        let entries: [(u16, u16, u32, u32); 9] = [
            (256, 3, 1, w as u32),
            (257, 3, 1, 2),
            (258, 3, 1, 8),
            (259, 3, 1, 1),
            (262, 3, 1, 3),
            (273, 4, 1, 8),
            (277, 3, 1, 1),
            (279, 4, 1, pixels.len() as u32),
            (320, 3, 768, map),
        ];
        out.extend(short(entries.len() as u16));
        for (tag, kind, count, value) in entries {
            out.extend(short(tag));
            out.extend(short(kind));
            out.extend(long(count));
            if kind == 3 && count == 1 {
                out.extend(short(value as u16));
                out.extend([0, 0]);
            } else {
                out.extend(long(value));
            }
        }
        out.extend([0; 4]);
        out
    }
    pub fn icon(images: &[(u8, u16, Vec<u8>)]) -> Vec<u8> {
        let mut out = vec![0, 0, 1, 0, images.len() as u8, 0];
        let mut at = 6 + 16 * images.len();
        for (side, bits, image) in images {
            out.extend([*side, *side, 0, 0, 1, 0]);
            out.extend(bits.to_le_bytes());
            out.extend((image.len() as u32).to_le_bytes());
            out.extend((at as u32).to_le_bytes());
            at += image.len();
        }
        images.iter().for_each(|(_, _, image)| out.extend(image));
        out
    }
    pub fn png(side: u32, colour: [u8; 3]) -> Vec<u8> {
        let mut out = vec![];
        let pixels = colour.repeat((side * side) as usize);
        PngEncoder::new(&mut out)
            .write_image(&pixels, side, side, ExtendedColorType::Rgb8)
            .unwrap();
        out
    }
    #[test]
    fn a_palette_tiff_has_its_colours() {
        for little in [true, false] {
            for (high, wide) in [(true, 256), (false, 7)] {
                let wanted = |i: u8| [i, 255 - i, i / 2];
                let data = palette_tiff(little, wide, |i| {
                    wanted(i).map(|v| v as u16 * if high { 257 } else { 1 })
                });
                assert!(image::load_from_memory(&data).is_err(), "not needed");
                let (data, palette) = ready(data);
                let read = image::load_from_memory(&data).unwrap();
                let image = coloured(read, &palette.unwrap()).into_rgb8();
                assert_eq!(image.dimensions(), (wide as u32, 2));
                for (x, _, pixel) in image.enumerate_pixels() {
                    assert_eq!(pixel.0, wanted(x as u8), "{little} {high} {x}");
                }
            }
        }
        // Others stay as they are.
        let mut grey = std::io::Cursor::new(vec![]);
        DynamicImage::new_luma8(4, 4)
            .write_to(&mut grey, image::ImageFormat::Tiff)
            .unwrap();
        let grey = grey.into_inner();
        assert_eq!(ready(grey.clone()), (grey, None));
    }
    #[test]
    fn an_icon_shows_its_largest_image_of_any_png() {
        let small = png(16, [255, 0, 0]);
        let large = png(48, [0, 0, 255]);
        let data = icon(&[(16, 32, small), (48, 0, large)]);
        assert!(image::load_from_memory(&data).is_err(), "not needed");
        let image = image::load_from_memory(&ready(data).0).unwrap();
        assert_eq!((image.width(), image.height()), (48, 48));
        assert_eq!(image.into_rgb8().get_pixel(5, 5).0, [0, 0, 255]);
        // One of the older kind stays an icon.
        let mut old = std::io::Cursor::new(vec![]);
        image::RgbaImage::from_pixel(8, 8, image::Rgba([9, 8, 7, 255]))
            .write_to(&mut old, image::ImageFormat::Ico)
            .unwrap();
        let image = image::load_from_memory(&ready(old.into_inner()).0).unwrap();
        assert_eq!(image.into_rgba8().get_pixel(3, 3).0, [9, 8, 7, 255]);
    }
    #[test]
    fn cut_off_files_stop_nothing() {
        let icon = icon(&[(16, 32, png(16, [1, 2, 3])), (0, 8, vec![40; 60])]);
        for data in [palette_tiff(true, 256, |i| [i as u16 * 257; 3]), icon] {
            for end in (0..data.len()).rev().step_by(3).chain(0..120) {
                let (cut, _) = ready(data[..end.min(data.len())].to_vec());
                let _ = image::load_from_memory(&cut);
            }
        }
    }
}
