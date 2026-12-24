//! Files and images on the clipboard (Copy file: Explorer pastes them like
//! files copied there). Elsewhere than on Windows images and text go through
//! egui.
use anyhow::Result;
use eframe::egui::{self, Color32, ColorImage};
use image::RgbaImage;
use std::path::PathBuf;

#[cfg(windows)]
pub fn copy_files(paths: &[PathBuf]) -> Result<()> {
    use anyhow::{bail, ensure};
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
    };
    use windows_sys::Win32::System::Memory::{
        GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE,
    };
    use windows_sys::Win32::UI::Shell::DROPFILES;
    const CF_HDROP: u32 = 15;
    ensure!(!paths.is_empty(), "nothing to copy");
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
    let header = std::mem::size_of::<DROPFILES>();
    let size = header + wide.len() * 2;
    unsafe {
        let memory = GlobalAlloc(GMEM_MOVEABLE, size);
        ensure!(!memory.is_null(), "out of memory");
        let base = GlobalLock(memory) as *mut u8;
        if base.is_null() {
            GlobalFree(memory);
            bail!("could not lock memory");
        }
        let files = base as *mut DROPFILES;
        std::ptr::write_bytes(base, 0, size);
        (*files).pFiles = header as u32;
        (*files).fWide = 1;
        std::ptr::copy_nonoverlapping(wide.as_ptr() as *const u8, base.add(header), wide.len() * 2);
        GlobalUnlock(memory);
        // A clipboard history can hold it for a moment after each copy.
        let mut tries = 0;
        while OpenClipboard(std::ptr::null_mut()) == 0 {
            tries += 1;
            if tries == 10 {
                GlobalFree(memory);
                bail!("the clipboard is in use by another program");
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        EmptyClipboard();
        let set = SetClipboardData(CF_HDROP, memory as _);
        CloseClipboard();
        if set.is_null() {
            GlobalFree(memory);
            bail!("could not set the clipboard");
        }
    }
    Ok(())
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
/// Another program can hold the clipboard for a moment: tried for 0.1 s
/// (the library itself tries for a fifth of that).
#[cfg(windows)]
fn set_text(text: &str) -> Result<()> {
    let mut tries = 0;
    loop {
        match arboard::Clipboard::new().and_then(|mut c| c.set_text(text)) {
            Ok(()) => return Ok(()),
            Err(arboard::Error::ClipboardOccupied) if tries < 4 => tries += 1,
            Err(arboard::Error::ClipboardOccupied) => {
                anyhow::bail!("the clipboard is in use by another program")
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Copy image, from a thread of its own (the clipboard's copy is packed as
/// PNG too, which takes its time). `Some` where egui is to copy it.
#[cfg(windows)]
pub fn copy_image(image: RgbaImage) -> Result<Option<ColorImage>> {
    let (width, height) = image.dimensions();
    let data = arboard::ImageData {
        width: width as usize,
        height: height as usize,
        bytes: image.into_raw().into(),
    };
    arboard::Clipboard::new()?.set_image(data)?;
    Ok(None)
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
