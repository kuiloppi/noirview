//! Characters the fonts in the program do not have (Japanese, Chinese,
//! Korean, Greek, Hebrew…), in file names, folders and keywords: drawn with
//! the fonts of Windows. The files are mapped, not read: only the parts with
//! the characters shown take memory, shared with other programs.
use eframe::egui::{self, epaint::text::FontTweak, FontData, FontDefinitions, FontFamily};
use std::{path::Path, sync::Arc};

/// For each kind of writing the font files that have it, the best first, and
/// which font of the file. The first kind that has a character draws it.
#[cfg(windows)]
const FONTS: &[&[(&str, u32)]] = &[
    // Accents written apart from their letters, Greek, Hebrew, Arabic.
    &[("segoeui.ttf", 0)],
    // Japanese (the second font of the first file: Yu Gothic UI).
    &[("YuGothM.ttc", 1), ("meiryo.ttc", 0), ("msgothic.ttc", 0)],
    // Chinese (the second font of the first file: Microsoft YaHei UI).
    &[("msyh.ttc", 1), ("simsun.ttc", 0), ("msjh.ttc", 0)],
    // Korean.
    &[("malgun.ttf", 0), ("gulim.ttc", 0)],
];
#[cfg(not(windows))]
const FONTS: &[&[(&str, u32)]] = &[&[
    ("opentype/noto/NotoSansCJK-Regular.ttc", 0),
    ("noto-cjk/NotoSansCJK-Regular.ttc", 0),
]];
fn folder() -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let windows = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
        Path::new(&windows).join("Fonts")
    }
    #[cfg(not(windows))]
    {
        "/usr/share/fonts".into()
    }
}

/// How far above the baseline a line starts, and how high it is, of the font
/// size (as egui counts them).
struct Line {
    ascent: f32,
    height: f32,
    /// What egui's sizes are multiplied by for this font.
    scale: f32,
}
impl Line {
    fn of(font: &impl ab_glyph::Font) -> Option<Self> {
        let em = font.units_per_em()?;
        let scale = font.height_unscaled() / em;
        (scale > 0.).then(|| Self {
            ascent: font.ascent_unscaled() / em,
            height: scale + font.line_gap_unscaled() / em,
            scale,
        })
    }
    /// Another font's characters stand on the same line as this one's. (egui
    /// centres the lines on each other, and fonts leave very different empty
    /// spaces above and below their characters.)
    fn tweak(&self, other: &Self) -> FontTweak {
        let own = self.ascent - 0.5 * self.height;
        let theirs = other.ascent - 0.5 * other.height;
        FontTweak {
            baseline_offset_factor: (own - theirs) / other.scale,
            ..Default::default()
        }
    }
}

/// The font in `path` (the one at `index`, or the file's first). None: not
/// there, or not one that can be used (egui stops the program at such).
fn font(path: &Path, index: u32, line: &Line) -> Option<FontData> {
    let file = std::fs::File::open(path).ok()?;
    // SAFETY: only read. Windows does not let a mapped file be cut or
    // replaced, and puts new versions of its fonts in place at a restart.
    let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
    let read = |index| {
        let font = ab_glyph::FontRef::try_from_slice_and_index(&map, index).ok()?;
        Some((index, line.tweak(&Line::of(&font)?)))
    };
    let (index, tweak) = read(index).or_else(|| read(0))?;
    // In use for as long as the program runs.
    let map: &'static memmap2::Mmap = Box::leak(Box::new(map));
    let mut data = FontData::from_static(map);
    data.index = index;
    data.tweak = tweak;
    Some(data)
}

fn definitions(folder: &Path) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    // The program's own text font, which the others are lined up with.
    let own = (fonts.families.get(&FontFamily::Proportional))
        .and_then(|names| fonts.font_data.get(names.first()?))
        .and_then(|data| {
            Line::of(&ab_glyph::FontRef::try_from_slice_and_index(&data.font, data.index).ok()?)
        });
    let Some(own) = own else {
        return fonts;
    };
    for files in FONTS {
        let found =
            (files.iter()).find_map(|(name, i)| Some((*name, font(&folder.join(name), *i, &own)?)));
        if let Some((name, data)) = found {
            fonts.font_data.insert(name.into(), Arc::new(data));
            for family in fonts.families.values_mut() {
                family.push(name.into());
            }
        }
    }
    fonts
}
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(definitions(&folder()));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn own() -> (Vec<u8>, Line) {
        let fonts = FontDefinitions::default();
        let name = &fonts.families[&FontFamily::Proportional][0];
        let bytes = fonts.font_data[name].font.to_vec();
        let line = Line::of(&ab_glyph::FontRef::try_from_slice(&bytes).unwrap()).unwrap();
        (bytes, line)
    }
    #[test]
    fn a_font_file_that_cannot_be_used_is_passed_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.ttf");
        let (bytes, line) = own();
        assert!(font(&path, 0, &line).is_none(), "not there");
        for data in [&b""[..], b"not a font", &bytes[..200], &[0; 5000]] {
            std::fs::write(&path, data).unwrap();
            assert!(font(&path, 0, &line).is_none(), "{} bytes", data.len());
        }
        // A file without the font asked for: its first.
        let path = dir.path().join("b.ttf");
        std::fs::write(&path, &bytes).unwrap();
        let data = font(&path, 0, &line).unwrap();
        assert_eq!(data.index, 0);
        assert!(data.tweak.baseline_offset_factor.abs() < 1e-6, "its own");
    }
    #[test]
    fn characters_of_other_fonts_stand_on_the_same_line() {
        let own = Line {
            ascent: 0.93,
            height: 1.15,
            scale: 1.12,
        };
        // A font with much empty space below its characters.
        let other = Line {
            ascent: 0.88,
            height: 1.7,
            scale: 1.25,
        };
        let tweak = own.tweak(&other);
        // As egui places them (sizes in points, 20 here).
        let line = |font: &Line, factor: f32| {
            let size = 20.;
            size * font.ascent + size * font.scale * factor - 0.5 * size * font.height
        };
        let (a, b) = (line(&own, 0.), line(&other, tweak.baseline_offset_factor));
        assert!((a - b).abs() < 1e-4, "{a} {b}");
    }
    /// Each kind of writing whose font this computer has.
    #[test]
    fn names_in_other_languages_are_drawn() {
        let texts: &[&str] = if cfg!(windows) {
            &["e\u{301}αш", "日本語ひらカタ", "汉语图", "한국어"]
        } else {
            &["日本語ひらカタ汉语图한국어"]
        };
        let ctx = egui::Context::default();
        install(&ctx);
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        for (files, text) in FONTS.iter().zip(texts) {
            let there = (files.iter()).find(|(name, _)| folder().join(name).is_file());
            let Some((name, _)) = there else {
                eprintln!("skipped: no font for {text}");
                continue;
            };
            for id in [
                egui::FontId::proportional(14.),
                egui::FontId::monospace(12.),
            ] {
                for c in text.chars() {
                    assert!(ctx.fonts(|f| f.has_glyph(&id, c)), "{name} {c} {id:?}");
                }
            }
            eprintln!("{name}: {text}");
        }
    }
}
