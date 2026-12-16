//! Colour management: an image with an embedded colour profile (ICC) other
//! than sRGB is converted to sRGB, the colours a screen is assumed to show
//! (as browsers do). Images without a profile, or with an sRGB one, keep
//! their pixels as they are.
use std::sync::{Arc, Mutex};

/// A conversion from one embedded profile to sRGB.
pub struct ToSrgb(qcms::Transform);

/// Conversions made lately, by the profile's hash (`None`: nothing to do).
type Made = Vec<([u8; 32], Option<Arc<ToSrgb>>)>;
static MADE: Mutex<Made> = Mutex::new(Vec::new());
const KEPT: usize = 16;

impl ToSrgb {
    /// The conversion for `icc`; `None` when the profile is sRGB, not an RGB
    /// profile, or cannot be read (the pixels then stay as they are).
    pub fn for_profile(icc: &[u8]) -> Option<Arc<ToSrgb>> {
        use sha2::Digest;
        // RGB profiles of devices only: qcms would read greyscale pixels in
        // RGBA data wrongly and stops (a panic) on CMYK with RGBA data.
        let class = icc.get(12..16)?;
        if icc.len() < 132
            || icc.get(16..20)? != b"RGB "
            || ![&b"mntr"[..], b"scnr", b"prtr", b"spac"].contains(&class)
            || is_srgb(icc)
        {
            return None;
        }
        let key: [u8; 32] = sha2::Sha256::digest(icc).into();
        let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(i) = made.iter().position(|(k, _)| *k == key) {
            let entry = made.remove(i);
            let found = entry.1.clone();
            made.push(entry);
            return found;
        }
        let found = Self::make(icc).map(Arc::new);
        if made.len() >= KEPT {
            made.remove(0);
        }
        made.push((key, found.clone()));
        found
    }
    fn make(icc: &[u8]) -> Option<ToSrgb> {
        let input = qcms::Profile::new_from_slice(icc, false)?;
        let mut output = qcms::Profile::new_sRGB();
        output.precache_output_transform();
        qcms::Transform::new(
            &input,
            &output,
            qcms::DataType::RGBA8,
            qcms::Intent::Perceptual,
        )
        .map(ToSrgb)
    }
    /// Converts RGBA pixels in place (alpha stays).
    pub fn apply(&self, rgba: &mut [u8]) {
        let whole = rgba.len() / 4 * 4;
        self.0.apply(&mut rgba[..whole]);
    }
}

/// Converts `rgba` to sRGB when `icc` is a profile other than sRGB. Returns
/// whether the pixels changed.
pub fn to_srgb(icc: Option<&[u8]>, rgba: &mut [u8]) -> bool {
    match icc.and_then(ToSrgb::for_profile) {
        Some(conversion) => {
            conversion.apply(rgba);
            true
        }
        None => false,
    }
}

/// Whether the profile describes itself as sRGB ("sRGB IEC61966-2.1",
/// "sRGB built-in", …): those need no conversion.
fn is_srgb(icc: &[u8]) -> bool {
    description(icc).is_some_and(|d| d.to_ascii_lowercase().contains("srgb"))
}

/// The profile's description (`desc` tag: ICC v2 text or v4 `mluc`).
fn description(icc: &[u8]) -> Option<String> {
    let u32_at = |at: usize| -> Option<usize> {
        Some(u32::from_be_bytes(icc.get(at..at + 4)?.try_into().ok()?) as usize)
    };
    let count = u32_at(128)?.min(256);
    for i in 0..count {
        let entry = 132 + i * 12;
        if icc.get(entry..entry + 4)? != b"desc" {
            continue;
        }
        let (offset, size) = (u32_at(entry + 4)?, u32_at(entry + 8)?);
        let tag = icc.get(offset..offset.checked_add(size)?)?;
        return match tag.get(..4)? {
            b"desc" => {
                let length = u32::from_be_bytes(tag.get(8..12)?.try_into().ok()?) as usize;
                let text = tag.get(12..12 + length.min(tag.len().saturating_sub(12)))?;
                Some(
                    String::from_utf8_lossy(text)
                        .trim_end_matches('\0')
                        .to_string(),
                )
            }
            b"mluc" => {
                // The first record: UTF-16BE text.
                let length = u32::from_be_bytes(tag.get(20..24)?.try_into().ok()?) as usize;
                let offset = u32::from_be_bytes(tag.get(24..28)?.try_into().ok()?) as usize;
                let text = tag.get(offset..offset.checked_add(length)?)?;
                let units: Vec<u16> = text
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_be_bytes(*c))
                    .collect();
                Some(String::from_utf16_lossy(&units))
            }
            _ => None,
        };
    }
    None
}

/// The ICC profile of a JPEG, from its APP2 `ICC_PROFILE` segments (a large
/// profile is split over several).
#[derive(Default)]
pub struct JpegIcc {
    chunks: Vec<(u8, u8, Vec<u8>)>,
}
impl JpegIcc {
    /// One APP2 segment's data (after the length).
    pub fn push(&mut self, app2: &[u8]) {
        if let Some([sequence, count, data @ ..]) = app2.strip_prefix(b"ICC_PROFILE\0") {
            self.chunks.push((*sequence, *count, data.to_vec()));
        }
    }
    /// The whole profile, when every part is there.
    pub fn profile(mut self) -> Option<Vec<u8>> {
        let count = self.chunks.first()?.1;
        self.chunks.sort_by_key(|c| c.0);
        let complete = self.chunks.len() == count as usize
            && self
                .chunks
                .iter()
                .enumerate()
                .all(|(i, c)| c.0 as usize == i + 1 && c.1 == count);
        complete.then(|| self.chunks.into_iter().flat_map(|c| c.2).collect())
    }
}

/// The ICC profile of a JPEG file's bytes (the segments before the scan).
pub fn jpeg_icc(data: &[u8]) -> Option<Vec<u8>> {
    if data.get(..2)? != [0xff, 0xd8] {
        return None;
    }
    let mut icc = JpegIcc::default();
    let mut at = 2;
    while at + 4 <= data.len() {
        if data[at] != 0xff {
            return None;
        }
        let marker = data[at + 1];
        if marker == 0xff {
            at += 1;
            continue;
        }
        if marker == 0xda || marker == 0xd9 {
            break;
        }
        if marker == 0x01 || (0xd0..=0xd8).contains(&marker) {
            at += 2;
            continue;
        }
        let length = u16::from_be_bytes([data[at + 2], data[at + 3]]) as usize;
        let segment = data.get(at + 4..at + 2 + length.max(2))?;
        if marker == 0xe2 {
            icc.push(segment);
        }
        at += 2 + length;
    }
    icc.profile()
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A matrix/curve RGB profile: sRGB primaries (D50-adapted), the given
    /// gamma, and the description.
    pub fn profile(gamma: f32, name: &str) -> Vec<u8> {
        let s15 = |v: f64| ((v * 65536.).round() as i32).to_be_bytes();
        let xyz = |v: [f64; 3]| {
            let mut t = b"XYZ \0\0\0\0".to_vec();
            for c in v {
                t.extend(s15(c));
            }
            t
        };
        let curve = {
            let mut t = b"curv\0\0\0\0".to_vec();
            t.extend(1u32.to_be_bytes());
            t.extend(((gamma * 256.).round() as u16).to_be_bytes());
            t.extend([0, 0]);
            t
        };
        let desc = {
            let mut t = b"desc\0\0\0\0".to_vec();
            t.extend((name.len() as u32 + 1).to_be_bytes());
            t.extend(name.as_bytes());
            t.push(0);
            // Unicode language and count, ScriptCode code, count and text.
            t.extend([0; 8 + 3 + 67]);
            while !t.len().is_multiple_of(4) {
                t.push(0);
            }
            t
        };
        let tags: Vec<(&[u8; 4], Vec<u8>)> = vec![
            (b"desc", desc),
            (b"wtpt", xyz([0.9642, 1.0, 0.8249])),
            (b"rXYZ", xyz([0.4361, 0.2225, 0.0139])),
            (b"gXYZ", xyz([0.3851, 0.7169, 0.0971])),
            (b"bXYZ", xyz([0.1431, 0.0606, 0.7141])),
            (b"rTRC", curve.clone()),
            (b"gTRC", curve.clone()),
            (b"bTRC", curve),
        ];
        let mut table = (tags.len() as u32).to_be_bytes().to_vec();
        let mut body = vec![];
        let start = 128 + 4 + tags.len() * 12;
        for (sig, data) in &tags {
            table.extend(*sig);
            table.extend(((start + body.len()) as u32).to_be_bytes());
            table.extend((data.len() as u32).to_be_bytes());
            body.extend(data);
            while !body.len().is_multiple_of(4) {
                body.push(0);
            }
        }
        let mut header = vec![0u8; 128];
        let size = (128 + table.len() + body.len()) as u32;
        header[..4].copy_from_slice(&size.to_be_bytes());
        header[8..12].copy_from_slice(&[2, 0x10, 0, 0]);
        header[12..16].copy_from_slice(b"mntr");
        header[16..20].copy_from_slice(b"RGB ");
        header[20..24].copy_from_slice(b"XYZ ");
        header[36..40].copy_from_slice(b"acsp");
        header[68..80].copy_from_slice(&[0, 0, 0xf6, 0xd6, 0, 1, 0, 0, 0, 0, 0xd3, 0x2d]);
        header.extend(table);
        header.extend(body);
        header
    }

    /// A JPEG with `icc` split over APP2 segments of at most `part` bytes.
    pub fn jpeg_with_icc(jpeg: &[u8], icc: &[u8], part: usize) -> Vec<u8> {
        let parts: Vec<&[u8]> = icc.chunks(part).collect();
        let mut out = jpeg[..2].to_vec();
        for (i, data) in parts.iter().enumerate() {
            let mut segment = b"ICC_PROFILE\0".to_vec();
            segment.extend([i as u8 + 1, parts.len() as u8]);
            segment.extend(*data);
            out.extend([0xff, 0xe2]);
            out.extend(((segment.len() + 2) as u16).to_be_bytes());
            out.extend(segment);
        }
        out.extend(&jpeg[2..]);
        out
    }

    #[test]
    fn a_linear_profile_brightens_mid_grey_and_srgb_stays() {
        let linear = profile(1.0, "Linear RGB");
        assert_eq!(description(&linear).as_deref(), Some("Linear RGB"));
        let mut pixels = vec![128, 128, 128, 200, 0, 0, 0, 255];
        assert!(to_srgb(Some(&linear), &mut pixels));
        // Linear 0.5 is about 188 in sRGB; alpha stays.
        assert!((185..=191).contains(&pixels[0]), "{pixels:?}");
        assert_eq!(pixels[0], pixels[1]);
        assert_eq!(pixels[3], 200);
        assert_eq!(&pixels[4..], &[0, 0, 0, 255]);
        // An sRGB profile, none, or one that cannot be read: unchanged.
        let srgb = profile(2.2, "sRGB IEC61966-2.1");
        let mut same = vec![128, 64, 32, 255];
        assert!(!to_srgb(Some(&srgb), &mut same));
        assert!(!to_srgb(None, &mut same));
        assert!(!to_srgb(Some(&linear[..200]), &mut same));
        assert!(!to_srgb(Some(b"not a profile at all"), &mut same));
        // Greyscale and CMYK profiles, or a device link: left as they are.
        for (at, value) in [(16, b"GRAY"), (16, b"CMYK"), (12, b"link")] {
            let mut other = linear.clone();
            other[at..at + 4].copy_from_slice(value);
            assert!(!to_srgb(Some(&other), &mut same), "{value:?}");
        }
        assert_eq!(same, vec![128, 64, 32, 255]);
        // The same profile again: the kept conversion.
        let first = ToSrgb::for_profile(&linear).unwrap();
        assert!(Arc::ptr_eq(&first, &ToSrgb::for_profile(&linear).unwrap()));
    }

    #[test]
    fn jpeg_profiles_are_read_from_their_segments() {
        let mut jpeg = std::io::Cursor::new(Vec::new());
        image::RgbImage::from_pixel(4, 4, image::Rgb([1, 2, 3]))
            .write_to(&mut jpeg, image::ImageFormat::Jpeg)
            .unwrap();
        let jpeg = jpeg.into_inner();
        assert_eq!(jpeg_icc(&jpeg), None);
        let icc = profile(1.8, "Some RGB");
        for part in [100, 1000] {
            let file = jpeg_with_icc(&jpeg, &icc, part);
            assert_eq!(jpeg_icc(&file).as_deref(), Some(icc.as_slice()), "{part}");
            // The file still decodes.
            assert!(image::load_from_memory(&file).is_ok());
        }
        // A part missing: no profile.
        let file = jpeg_with_icc(&jpeg, &icc, 100);
        let mut parts = JpegIcc::default();
        let mut at = 2;
        let mut seen = 0;
        while file[at + 1] == 0xe2 {
            let length = u16::from_be_bytes([file[at + 2], file[at + 3]]) as usize;
            if seen != 1 {
                parts.push(&file[at + 4..at + 2 + length]);
            }
            seen += 1;
            at += 2 + length;
        }
        assert!(seen > 2);
        assert_eq!(parts.profile(), None);
    }
}
