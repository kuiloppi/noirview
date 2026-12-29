//! Broken files: every reader and writer of image files is given randomly
//! damaged ones. Run by hand:
//! `NOIRVIEW_FUZZ_SECONDS=60 cargo test --release fuzz:: -- --ignored`.
use crate::{metadata, ratings::Mark};
use rand::{rngs::StdRng, Rng, SeedableRng};
use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

thread_local! {
    /// What the program did, for the random use to print.
    static TRACE: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(vec![]) };
}
pub fn trace(what: String) {
    TRACE.with_borrow_mut(|t| t.push(what));
}
pub fn traced() -> Vec<String> {
    TRACE.take()
}
/// What was done last and when, for the case that it never ends.
static DOING: std::sync::Mutex<Option<(Instant, std::collections::VecDeque<String>)>> =
    std::sync::Mutex::new(None);
/// Something is done (`what`), or goes on (`None`).
pub fn doing(what: Option<&str>) {
    let mut doing = DOING.lock().unwrap();
    let Some((at, last)) = doing.as_mut() else {
        *doing = Some((Instant::now(), Default::default()));
        drop(doing);
        // Tells what it was when nothing more has happened for a while.
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(5));
            if let Some((at, last)) = &*DOING.lock().unwrap() {
                if at.elapsed() > Duration::from_secs(40) {
                    println!("nothing for {:?} after {last:#?}", at.elapsed());
                }
            }
        });
        return;
    };
    *at = Instant::now();
    if let Some(what) = what {
        last.push_back(what.into());
        if last.len() > 12 {
            last.pop_front();
        }
    }
}
pub fn seconds() -> Duration {
    let set = std::env::var("NOIRVIEW_FUZZ_SECONDS").ok();
    Duration::from_secs(set.and_then(|s| s.parse().ok()).unwrap_or(20))
}
pub fn seed() -> u64 {
    let set = std::env::var("NOIRVIEW_FUZZ_SEED").ok();
    set.and_then(|s| s.parse().ok())
        .unwrap_or_else(|| rand::thread_rng().gen())
}
/// Damages `data` in one to four places.
pub fn damage(data: &mut Vec<u8>, rng: &mut StdRng) {
    // Most of the structure is at the start (and, in a PNG, the end).
    let place = |rng: &mut StdRng, len: usize| match rng.gen_range(0..4) {
        0 => rng.gen_range(0..len),
        1 => len - 1 - rng.gen_range(0..len.min(200)),
        _ => rng.gen_range(0..len.min(1500)),
    };
    for _ in 0..rng.gen_range(1..=4) {
        if data.len() < 8 {
            return;
        }
        let at = place(rng, data.len());
        match rng.gen_range(0..8) {
            0 => data[at] ^= 1 << rng.gen_range(0..8),
            1 => data[at] = *[0, 1, 0x7f, 0x80, 0xff].get(rng.gen_range(0..5)).unwrap(),
            2 => data.truncate(at),
            3 => {
                let end = (at + rng.gen_range(1..64)).min(data.len());
                data.drain(at..end);
            }
            4 => {
                let end = (at + rng.gen_range(1..200)).min(data.len());
                let part = data[at..end].to_vec();
                let to = place(rng, data.len());
                data.splice(to..to, part);
            }
            5 => {
                // A length field.
                let big = [0xffffu16, 0, 1, 2, 0x7fff][rng.gen_range(0..5)];
                let end = (at + 2).min(data.len());
                data[at..end].copy_from_slice(&big.to_be_bytes()[..end - at]);
            }
            6 => {
                let big = [u32::MAX, 0, 0x7fff_ffff, 0x8000_0000][rng.gen_range(0..4)];
                let bytes = if rng.gen() {
                    big.to_be_bytes()
                } else {
                    big.to_le_bytes()
                };
                let end = (at + 4).min(data.len());
                data[at..end].copy_from_slice(&bytes[..end - at]);
            }
            _ => {
                let end = (at + rng.gen_range(1..32)).min(data.len());
                rng.fill(&mut data[at..end]);
            }
        }
    }
}
/// Images of every format, with and without metadata.
fn seeds(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let words = BTreeSet::from(["sky & sea".to_string(), "ñandú".to_string()]);
    let mut seeds = vec![];
    for ext in ["png", "jpg", "webp", "gif", "bmp", "tiff"] {
        let path = dir.join(format!("seed.{ext}"));
        image::RgbImage::from_fn(61, 43, |x, y| image::Rgb([x as u8 * 4, y as u8 * 5, 90]))
            .save(&path)
            .unwrap();
        seeds.push((ext.to_owned(), fs::read(&path).unwrap()));
        if matches!(ext, "png" | "jpg" | "webp") {
            metadata::write(&path, &words).unwrap();
            metadata::write_mark(&path, Some(Mark::Favorite)).unwrap();
            seeds.push((ext.to_owned(), fs::read(&path).unwrap()));
        }
    }
    let made = crate::rare::tests::palette_tiff(true, 61, |i| [i as u16 * 257; 3]);
    seeds.push(("tif".to_owned(), made));
    let png = crate::rare::tests::png(48, [200, 90, 30]);
    let made = crate::rare::tests::icon(&[(48, 32, png)]);
    seeds.push(("ico".to_owned(), made));
    let part = |x, flags| (x, 2, 4, [90, 30, 200, 130], flags);
    let made = crate::webp_animation::tests::animation(&[part(0, 1), part(4, 0), part(2, 3)]);
    seeds.push(("webp".to_owned(), made));
    let made = crate::webp_animation::tests::LOSSY_WEBP.to_vec();
    seeds.push(("webp".to_owned(), made));
    for fixture in [
        "tests/fixtures/iptc-keywords.jpg",
        "docs/test-images/gradient.png",
    ] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(fixture);
        if let Ok(data) = fs::read(&path) {
            let ext = path.extension().unwrap().to_str().unwrap().to_owned();
            seeds.push((ext, data));
        }
    }
    // More of them, of any kind: the images in this folder.
    let more = std::env::var("NOIRVIEW_FUZZ_IMAGES").ok();
    for entry in more.into_iter().flat_map(|dir| fs::read_dir(dir).unwrap()) {
        let path = entry.unwrap().path();
        let ext = path.extension().unwrap().to_str().unwrap().to_owned();
        seeds.push((ext, fs::read(&path).unwrap()));
    }
    seeds
}
fn timed<T>(what: &str, seed: u64, path: &Path, run: impl FnOnce() -> T) -> T {
    let since = Instant::now();
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
    let keep = || {
        let to = std::env::temp_dir().join(format!(
            "noirview-fuzz-{seed}.{}",
            path.extension().unwrap().to_str().unwrap()
        ));
        let _ = fs::copy(path, &to);
        to
    };
    let took = since.elapsed();
    // (A damaged header can say 8 x 16 777 000 pixels: a few seconds.)
    if took > Duration::from_secs(12) {
        panic!("{what}: {took:?} for {}", keep().display());
    }
    match result {
        Ok(value) => value,
        Err(_) => panic!("{what}: panicked for {}", keep().display()),
    }
}
#[test]
#[ignore = "random input, by hand"]
fn damaged_images_neither_crash_nor_hang_and_are_not_made_worse() {
    let dir = tempfile::tempdir().unwrap();
    let seeds = seeds(dir.path());
    let settings = crate::model::Settings::default();
    let start = seed();
    let end = Instant::now() + seconds();
    let threads: Vec<_> = (0..3u64)
        .map(|thread| {
            let (seeds, settings) = (seeds.clone(), settings.clone());
            let dir = dir.path().join(thread.to_string());
            std::thread::spawn(move || {
                fs::create_dir_all(&dir).unwrap();
                let cache = std::sync::Arc::new(crate::thumbnail_cache::ThumbnailCache::new(
                    Some(dir.join("cache")),
                    64,
                ));
                let (mut n, mut written, mut readable) = (0u64, 0u64, 0u64);
                while Instant::now() < end {
                    let seed = start
                        .wrapping_add(n)
                        .wrapping_add(thread.wrapping_mul(1 << 40));
                    n += 1;
                    let mut rng = StdRng::seed_from_u64(seed);
                    let (ext, data) = &seeds[rng.gen_range(0..seeds.len())];
                    let mut data = data.clone();
                    damage(&mut data, &mut rng);
                    let path: PathBuf = dir.join(format!("{n}.{ext}"));
                    fs::write(&path, &data).unwrap();
                    if rng.gen_ratio(1, 6) {
                        // A damaged `.xmp` beside it.
                        let mut xmp = b"<x:xmpmeta xmlns:x='adobe:ns:meta/'><rdf:RDF xmlns:rdf='http://www.w3.org/1999/02/22-rdf-syntax-ns#'><rdf:Description rdf:about='' xmlns:dc='http://purl.org/dc/elements/1.1/' xmlns:xmp='http://ns.adobe.com/xap/1.0/' xmp:Rating='4'><dc:subject><rdf:Bag><rdf:li>sky</rdf:li></rdf:Bag></dc:subject></rdf:Description></rdf:RDF></x:xmpmeta>".to_vec();
                        damage(&mut xmp, &mut rng);
                        fs::write(metadata::sidecar(&path), xmp).unwrap();
                    }
                    let before = timed("read", seed, &path, || metadata::read_all(&path));
                    readable += u64::from(before.is_ok());
                    timed("prompt", seed, &path, || {
                        let _ = crate::comfy::read(&path);
                        let _ = crate::comfy::raw_metadata(&path);
                    });
                    timed("animation", seed, &path, || {
                        let stop = AtomicBool::new(false);
                        let _ = crate::animation::decode_frames(
                            &path,
                            1 << 26,
                            true,
                            &stop,
                            |_, _| true,
                        );
                    });
                    timed("decode", seed, &path, || {
                        crate::imaging::generate_cached(&cache, None, &path, &settings)
                    });
                    let mark = [None, Some(Mark::Favorite), Some(Mark::Elite)]
                        [rng.gen_range(0..3)];
                    let beside = fs::read(metadata::sidecar(&path)).ok();
                    match timed("mark", seed, &path, || metadata::write_mark(&path, mark)) {
                        Ok((now, wrote)) if wrote != metadata::Wrote::Nothing => {
                            written += 1;
                            assert_eq!(now.rating, Some(mark.map_or(0, Mark::rating)));
                            let read = metadata::read_all(&path).unwrap();
                            assert_eq!(read, now, "{seed}");
                            assert_eq!(read.tags, before.unwrap().tags, "{seed}");
                            // The picture is as it was.
                            let written = fs::read(&path).unwrap();
                            let picture = |data| {
                                let read = || Ok(image::load_from_memory(data)?);
                                crate::failures::guarded(read).ok()
                            };
                            if picture(&data) != picture(&written) {
                                fs::write(std::env::temp_dir().join("noirview-was"), &data)
                                    .unwrap();
                                panic!("{seed}: another picture in {ext}");
                            }
                        }
                        result => {
                            assert_eq!(fs::read(&path).unwrap(), data, "{seed}: {result:?}");
                            assert_eq!(fs::read(metadata::sidecar(&path)).ok(), beside);
                        }
                    }
                    let words = BTreeSet::from(["one".to_string()]);
                    let now = fs::read(&path).unwrap();
                    match timed("keywords", seed, &path, || metadata::write(&path, &words)) {
                        Ok(_) => {
                            assert_eq!(metadata::read(&path).unwrap(), words, "{seed}")
                        }
                        Err(_) => assert_eq!(fs::read(&path).unwrap(), now, "{seed}"),
                    }
                    let _ = fs::remove_file(metadata::sidecar(&path));
                    fs::remove_file(&path).unwrap();
                }
                (n, readable, written)
            })
        })
        .collect();
    for thread in threads {
        println!("(files, readable, marked) {:?}", thread.join().unwrap());
    }
    println!("first seed {start}");
}
