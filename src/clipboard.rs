//! Files and images on the clipboard (Copy file: Explorer pastes them like
//! files copied there). Elsewhere than on Windows images and text go through
//! egui.
use anyhow::Result;
use eframe::egui::{self, Color32, ColorImage};
use image::RgbaImage;
use std::path::PathBuf;

/// Memory for the clipboard. Windows owns it once it has taken it.
#[cfg(windows)]
struct Memory(windows_sys::Win32::Foundation::HGLOBAL);
#[cfg(windows)]
impl Memory {
    fn new(parts: &[&[u8]]) -> Result<Self> {
        use windows_sys::Win32::System::Memory::{
            GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
        };
        let size = parts.iter().map(|part| part.len()).sum();
        // SAFETY: the parts are written one after another into memory of
        // their size.
        unsafe {
            let memory = Self(GlobalAlloc(GMEM_MOVEABLE, size));
            anyhow::ensure!(!memory.0.is_null(), "out of memory");
            let mut to = GlobalLock(memory.0) as *mut u8;
            anyhow::ensure!(!to.is_null(), "could not lock memory");
            for part in parts {
                std::ptr::copy_nonoverlapping(part.as_ptr(), to, part.len());
                to = to.add(part.len());
            }
            GlobalUnlock(memory.0);
            Ok(memory)
        }
    }
}
#[cfg(windows)]
impl Drop for Memory {
    fn drop(&mut self) {
        // SAFETY: still this one's own.
        unsafe { windows_sys::Win32::Foundation::GlobalFree(self.0) };
    }
}
/// `data` (each with its format) in place of what is on the clipboard.
/// Another program can hold it for a moment (a clipboard history after each
/// copy): waited for as long as `patience`.
#[cfg(windows)]
fn put(data: Vec<(u32, Memory)>, patience: std::time::Duration) -> Result<()> {
    use anyhow::Context;
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, HWND_MESSAGE,
    };
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    let failed = || std::io::Error::last_os_error();
    // SAFETY: the window and the open clipboard are this thread's, and gone
    // again before the end.
    unsafe {
        // Opened for a window of its own: when it is opened for none, another
        // program doing the same can get it in the middle of this.
        #[rustfmt::skip]
        let window = CreateWindowExW(
            0, class.as_ptr(), null(), 0, 0, 0, 0, 0, HWND_MESSAGE, null_mut(), null_mut(), null(),
        );
        let end = std::time::Instant::now() + patience;
        let mut open = OpenClipboard(window) != 0;
        while !open && std::time::Instant::now() < end {
            std::thread::sleep(std::time::Duration::from_millis(5));
            open = OpenClipboard(window) != 0;
        }
        let mut result = Ok(());
        if open {
            if EmptyClipboard() == 0 {
                result = Err(failed());
            }
            for (format, memory) in data {
                if result.is_ok() {
                    if SetClipboardData(format, memory.0 as _).is_null() {
                        result = Err(failed());
                    } else {
                        std::mem::forget(memory);
                    }
                }
            }
            CloseClipboard();
        }
        if !window.is_null() {
            DestroyWindow(window);
        }
        anyhow::ensure!(open, "the clipboard is in use by another program");
        result.context("the clipboard did not take it")
    }
}
/// What the window's own thread waits for the clipboard at most.
#[cfg(windows)]
const MOMENT: std::time::Duration = std::time::Duration::from_millis(120);
#[cfg(windows)]
fn bytes_of(wide: &[u16]) -> Vec<u8> {
    wide.iter().flat_map(|unit| unit.to_le_bytes()).collect()
}

#[cfg(windows)]
pub fn copy_files(paths: &[PathBuf]) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::UI::Shell::DROPFILES;
    const CF_HDROP: u32 = 15;
    anyhow::ensure!(!paths.is_empty(), "nothing to copy");
    // DROPFILES, then the paths as wide strings, each ended by a zero and the
    // list by another.
    let mut wide: Vec<u16> = vec![];
    for p in paths {
        let p = p.canonicalize().unwrap_or_else(|_| p.clone());
        // canonicalize gives \\?\ paths (\\?\UNC\ for a network folder);
        // Explorer wants plain ones.
        wide.extend(crate::model::plain_path(&p).as_os_str().encode_wide());
        wide.push(0);
    }
    wide.push(0);
    // (Where the paths begin, and that they are wide.)
    let mut header = [0; std::mem::size_of::<DROPFILES>()];
    let size = header.len() as u32;
    header[std::mem::offset_of!(DROPFILES, pFiles)..][..4].copy_from_slice(&size.to_le_bytes());
    header[std::mem::offset_of!(DROPFILES, fWide)] = 1;
    let memory = Memory::new(&[&header, &bytes_of(&wide)])?;
    put(vec![(CF_HDROP, memory)], MOMENT)
}

#[cfg(not(windows))]
pub fn copy_files(_paths: &[PathBuf]) -> Result<()> {
    anyhow::bail!("copying files is available on Windows")
}

/// Text to the clipboard. (egui's own copying does not tell when it could
/// not be done. In tests it is what is used: the clipboard is shared.)
pub fn copy_text(ctx: &egui::Context, text: String) -> Result<()> {
    #[cfg(all(windows, not(test)))]
    {
        let _ = ctx;
        set_text(&text)
    }
    #[cfg(not(all(windows, not(test))))]
    {
        ctx.copy_text(text);
        Ok(())
    }
}
#[cfg(windows)]
fn set_text(text: &str) -> Result<()> {
    const CF_UNICODETEXT: u32 = 13;
    let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
    put(
        vec![(CF_UNICODETEXT, Memory::new(&[&bytes_of(&wide)])?)],
        MOMENT,
    )
}

/// Copy image, from a thread of its own (it is packed as PNG too, which takes
/// its time: before the clipboard is opened, which the others wait for).
/// `Some` where egui is to copy it.
#[cfg(windows)]
pub fn copy_image(image: RgbaImage) -> Result<Option<ColorImage>> {
    use windows_sys::Win32::System::DataExchange::RegisterClipboardFormatW;
    const CF_DIBV5: u32 = 17;
    let mut png = Vec::new();
    image.write_with_encoder(image::codecs::png::PngEncoder::new(&mut png))?;
    let png = Memory::new(&[&png])?;
    let name: Vec<u16> = "PNG\0".encode_utf16().collect();
    // SAFETY: a text that ends in a zero.
    let format = unsafe { RegisterClipboardFormatW(name.as_ptr()) };
    let picture = bitmap(image)?;
    // PNG first: some programs take the first form they know, and it keeps
    // see-through parts best.
    let mut data = vec![(CF_DIBV5, picture)];
    if format != 0 {
        data.insert(0, (format, png));
    }
    put(data, std::time::Duration::from_secs(2))?;
    Ok(None)
}
/// The image as Windows' own bitmap: from the bottom row up (Word does not
/// take the other order), blue first.
#[cfg(windows)]
fn bitmap(mut image: RgbaImage) -> Result<Memory> {
    use windows_sys::Win32::Graphics::Gdi::{BITMAPV5HEADER, BI_BITFIELDS, LCS_GM_IMAGES};
    /// `LCS_sRGB`.
    const SRGB: u32 = 0x7352_4742;
    image::imageops::flip_vertical_in_place(&mut image);
    for pixel in image.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let size = std::mem::size_of::<BITMAPV5HEADER>();
    // SAFETY: a structure of numbers only.
    let mut header: BITMAPV5HEADER = unsafe { std::mem::zeroed() };
    header.bV5Size = size as u32;
    header.bV5Width = image.width() as i32;
    header.bV5Height = image.height() as i32;
    header.bV5Planes = 1;
    header.bV5BitCount = 32;
    header.bV5Compression = BI_BITFIELDS;
    header.bV5SizeImage = image.as_raw().len() as u32;
    header.bV5RedMask = 0x00ff_0000;
    header.bV5GreenMask = 0x0000_ff00;
    header.bV5BlueMask = 0x0000_00ff;
    header.bV5AlphaMask = 0xff00_0000;
    header.bV5CSType = SRGB;
    header.bV5Intent = LCS_GM_IMAGES as u32;
    // SAFETY: its bytes, as long as it is there.
    let header = unsafe { std::slice::from_raw_parts((&raw const header).cast::<u8>(), size) };
    Memory::new(&[header, image.as_raw()])
}
#[cfg(not(windows))]
pub fn copy_image(image: RgbaImage) -> Result<Option<ColorImage>> {
    Ok(Some(colours(&image)))
}
/// For egui's copying: it hands the bytes over as they are, and a clipboard
/// takes colours not multiplied by their opacity (egui's own form would
/// darken see-through parts).
#[cfg_attr(windows, allow(dead_code))]
fn colours(image: &RgbaImage) -> ColorImage {
    let bytes = |p: &image::Rgba<u8>| Color32::from_rgba_premultiplied(p[0], p[1], p[2], p[3]);
    ColorImage {
        size: [image.width() as usize, image.height() as usize],
        pixels: image.pixels().map(bytes).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn see_through() -> RgbaImage {
        let mut image = RgbaImage::from_pixel(3, 2, image::Rgba([200, 100, 50, 128]));
        image.put_pixel(1, 1, image::Rgba([10, 20, 30, 255]));
        image
    }
    #[test]
    fn a_copied_image_keeps_the_colours_of_its_see_through_parts() {
        let image = see_through();
        let copied = colours(&image);
        let bytes: Vec<u8> = copied.pixels.iter().flat_map(|c| c.to_array()).collect();
        assert_eq!((copied.size, bytes), ([3, 2], image.into_raw()));
    }
    #[cfg(windows)]
    #[test]
    fn images_and_files_reach_the_clipboard() {
        // One test: the clipboard is shared.
        let image = see_through();
        assert!(copy_image(image.clone()).unwrap().is_none());
        let back = arboard::Clipboard::new().unwrap().get_image().unwrap();
        assert_eq!((back.width, back.height), (3, 2));
        assert_eq!(back.bytes.into_owned(), image.into_raw());

        set_text("sky, sea\nseed 7 日本").unwrap();
        let text = arboard::Clipboard::new().unwrap().get_text().unwrap();
        assert_eq!(text, "sky, sea\nseed 7 日本");

        // While another program looks at the clipboard all the time, opening
        // it for no window.
        let looking = std::sync::atomic::AtomicBool::new(true);
        std::thread::scope(|scope| {
            use std::sync::atomic::Ordering;
            use windows_sys::Win32::System::DataExchange::{CloseClipboard, OpenClipboard};
            scope.spawn(|| {
                while looking.load(Ordering::SeqCst) {
                    if unsafe { OpenClipboard(std::ptr::null_mut()) } != 0 {
                        unsafe { CloseClipboard() };
                    }
                    std::thread::sleep(std::time::Duration::from_micros(200));
                }
            });
            let big = RgbaImage::from_pixel(700, 500, image::Rgba([1, 2, 3, 255]));
            let copied: Vec<_> = (0..30)
                .map(|n| match n % 2 {
                    0 => copy_image(big.clone()).map(|_| ()),
                    _ => set_text(&format!("copy {n}")),
                })
                .collect();
            looking.store(false, Ordering::SeqCst);
            assert!(copied.iter().all(Result::is_ok), "{copied:?}");
        });

        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a b ä.png");
        std::fs::write(&file, b"x").unwrap();
        copy_files(std::slice::from_ref(&file)).unwrap();
        let files = arboard::Clipboard::new()
            .unwrap()
            .get()
            .file_list()
            .unwrap();
        let real = crate::model::plain_path(&file.canonicalize().unwrap());
        assert_eq!(files, [real]);
        // A folder shared on the network, where one can be opened.
        let text = dir.path().canonicalize().unwrap();
        let text = crate::model::plain_path(&text).display().to_string();
        let shared = PathBuf::from(format!(r"\\localhost\{}$\{}", &text[..1], &text[3..]));
        if shared.is_dir() {
            copy_files(&[shared.join("a b ä.png")]).unwrap();
            let files = arboard::Clipboard::new()
                .unwrap()
                .get()
                .file_list()
                .unwrap();
            assert!(files[0].to_string_lossy().starts_with(r"\\"), "{files:?}");
            assert!(files[0].is_file(), "{files:?}");
        } else {
            eprintln!("skipped: {} cannot be opened", shared.display());
        }
    }
}
