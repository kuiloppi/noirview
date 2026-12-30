//! Watched folders changed at random while the watcher works, sleeps or is
//! closed: in the end every image there has its thumbnail, first view and
//! keywords, made of what is in it now.
//! `NOIRVIEW_FUZZ_SECONDS=60 cargo test watch::random -- --ignored`.
//! `NOIRVIEW_FUZZ_JOURNAL=service`: with the change journal, whose service is
//! installed (Windows); `made`: with one made here (Windows, Wine), which goes
//! away and begins anew at times.
use super::{
    journal::{HybridSource, JournalClient, PipeJournal},
    source::DirectorySource,
    Handle, Setup,
};
use crate::{
    keyword_index::{Fingerprint, KeywordIndex},
    model::{LoadingMode, Settings, WatchedFolder},
    thumbnail_cache::{Kind, ThumbnailCache},
    usn::protocol::{Change, Journal, Request, Response},
};
use anyhow::{bail, Result};
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant, SystemTime},
};

const FOLDERS: [&str; 7] = ["sub", "v1.2", "ä b", "album.jpg", "2026", "x'y", "日本"];
const WORDS: [&str; 4] = ["sea", "night sky", "ä", "x"];

/// All folders and images below those of `at` that are there.
fn found(at: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    let (mut folders, mut images) = (vec![], vec![]);
    let mut open: Vec<_> = (["photos", "single", "elsewhere"].iter())
        .map(|name| at.join(name))
        .filter(|p| p.is_dir())
        .collect();
    while let Some(folder) = open.pop() {
        for entry in std::fs::read_dir(&folder).into_iter().flatten() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                open.push(path);
            } else if crate::model::supported(&path) {
                images.push(path);
            }
        }
        folders.push(folder);
    }
    folders.sort();
    images.sort();
    (folders, images)
}
/// A change journal kept by looking at the files each time it is asked.
#[derive(Default)]
struct Made {
    id: u64,
    known: BTreeMap<PathBuf, Option<(u64, SystemTime, SystemTime)>>,
    changes: Vec<Change>,
    down: bool,
}
impl Made {
    fn look(&mut self, at: &Path) {
        let mut now = BTreeMap::new();
        for folder in found(at).0 {
            for entry in std::fs::read_dir(&folder).into_iter().flatten().flatten() {
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if let (false, Ok(modified), Ok(created)) =
                    (meta.is_dir(), meta.modified(), meta.created())
                {
                    now.insert(entry.path(), Some((meta.len(), modified, created)));
                }
            }
            now.insert(folder, None);
        }
        let mut tell = |path: &Path, dir, removed| {
            self.changes.push(Change {
                path: path.to_string_lossy().into_owned(),
                reasons: if removed { 0x200 } else { 0x8000_0100 },
                dir,
                removed,
            })
        };
        for (path, was) in &self.known {
            if now.get(path).is_none_or(|is| is.is_none() != was.is_none()) {
                tell(path, was.is_none(), true);
            }
        }
        for (path, is) in &now {
            if self.known.get(path) != Some(is) {
                tell(path, is.is_none(), false);
            }
        }
        self.known = now;
    }
}
#[derive(Clone)]
struct MadeJournal(PathBuf, Arc<Mutex<Made>>);
impl JournalClient for MadeJournal {
    fn journal(&self, volume: &str) -> Result<Journal> {
        let mut made = self.1.lock().unwrap();
        if made.down {
            bail!("not reachable");
        }
        made.look(&self.0);
        Ok(Journal {
            volume: volume.into(),
            journal_id: made.id,
            next_usn: made.changes.len() as i64,
            ..Default::default()
        })
    }
    fn read(&self, request: &Request) -> Result<Response> {
        let next_usn = self.journal("")?.next_usn;
        let Request::Read {
            journal_id,
            from_usn,
            roots,
            ..
        } = request
        else {
            bail!("unexpected");
        };
        let made = self.1.lock().unwrap();
        let reset = *journal_id != made.id;
        let from = if reset { next_usn } else { *from_usn };
        let within = |c: &&Change| {
            (roots.iter()).any(|r| Path::new(&c.path).starts_with(r) && c.path.len() > r.len())
        };
        Ok(Response::Read {
            next_usn,
            changes: (made.changes[from as usize..].iter())
                .filter(within)
                .cloned()
                .collect(),
            more: false,
            reset,
        })
    }
}

struct World {
    _dir: tempfile::TempDir,
    /// Its path, by the names Windows itself uses.
    at: PathBuf,
    /// (None: `NOIRVIEW_FUZZ_JOURNAL` does not ask for one.)
    journal: Option<Option<MadeJournal>>,
    rng: StdRng,
    settings: Settings,
    cache: Arc<ThumbnailCache>,
    proxies: Arc<ThumbnailCache>,
    index: KeywordIndex,
    handle: Option<Handle>,
    /// Written in place while nobody watched: only a full check sees it.
    unseen: bool,
    made: u32,
    steps: Vec<String>,
}
impl World {
    fn new(seed: u64) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let base = crate::model::real_path(dir.path());
        let at = |name: &str| base.join(name);
        for name in ["photos/sub", "single/below", "elsewhere"] {
            std::fs::create_dir_all(at(name)).unwrap();
        }
        let folder = |name: &str, subfolders| WatchedFolder {
            path: at(name),
            subfolders,
            ..Default::default()
        };
        let settings = Settings {
            watched_folders: vec![folder("photos", true), folder("single", false)],
            loading_mode: LoadingMode::Aggressive,
            first_views_for_all: true,
            ..Default::default()
        };
        let journal = std::env::var("NOIRVIEW_FUZZ_JOURNAL").ok().map(|kind| {
            if !cfg!(windows) {
                panic!("a journal is of a Windows drive");
            }
            (kind != "service").then(|| MadeJournal(base.clone(), Default::default()))
        });
        let cache = |name: &str| Arc::new(ThumbnailCache::new(Some(at(name)), 64));
        Self {
            cache: cache("thumbs"),
            proxies: cache("proxies"),
            index: KeywordIndex::open(&at("data/keyword-index.sqlite3")).unwrap(),
            rng: StdRng::seed_from_u64(seed),
            settings,
            handle: None,
            unseen: false,
            made: 0,
            steps: vec![],
            journal,
            _dir: dir,
            at: base,
        }
    }
    fn start(&mut self) {
        let folders = self.settings.watched_folders.clone();
        let setup = Setup {
            folders: folders.clone(),
            settings: self.settings.clone(),
            cache: self.cache.clone(),
            proxies: Some(self.proxies.clone()),
            keyword_db: Some(self.at.join("data/keyword-index.sqlite3")),
            state_db: self.at.join("data/watch-state.sqlite3"),
            owner: "test",
            gate: Arc::new(|| true),
            stop_requested: Arc::new(|| false),
        };
        let settle = Duration::from_millis(60);
        let directory = DirectorySource::with_settle(&folders, settle);
        self.handle = Some(match &self.journal {
            Some(made) => {
                let client: Box<dyn JournalClient> = match made {
                    Some(made) => Box::new(made.clone()),
                    None => Box::new(PipeJournal),
                };
                let lag = Duration::from_millis(100);
                let source = HybridSource::with(&folders, directory, client, lag);
                Handle::start(setup, Box::new(source)).unwrap()
            }
            None => Handle::start(setup, Box::new(directory)).unwrap(),
        });
        if std::mem::take(&mut self.unseen) {
            self.handle.as_ref().unwrap().check_now();
        }
    }
    fn note(&mut self, step: String) {
        self.steps
            .push(step.replace(&*self.at.to_string_lossy(), "~"));
    }
    fn folder(&mut self) -> PathBuf {
        let folders = found(&self.at).0;
        folders.choose(&mut self.rng).unwrap().clone()
    }
    fn image(&mut self) -> Option<PathBuf> {
        found(&self.at).1.choose(&mut self.rng).cloned()
    }
    /// Few names, so that images come in the place of others.
    fn name(&mut self) -> PathBuf {
        let n = self.rng.gen_range(0..14);
        let extension = ["png", "jpg", "bmp", "PNG"][self.rng.gen_range(0..4)];
        self.folder().join(format!("i{n}.{extension}"))
    }
    /// An image of one colour, no two alike; some large enough to need a
    /// first view.
    fn bytes(&mut self, path: &Path) -> Vec<u8> {
        self.made += 1;
        let n = self.made;
        // (Two of the same size made at the same tick of Windows' clock could
        // not be told from each other.)
        if cfg!(windows) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let colour = image::Rgb([n % 8, n / 8 % 8, n / 64 % 8].map(|c| (c * 32 + 16) as u8));
        let (w, h) = if self.rng.gen_ratio(1, 4) {
            (700, 520)
        } else {
            (64, 48)
        };
        let format = image::ImageFormat::from_path(path).unwrap();
        let mut out = std::io::Cursor::new(vec![]);
        (image::RgbImage::from_pixel(w, h, colour).write_to(&mut out, format)).unwrap();
        out.into_inner()
    }
    fn words(&mut self) -> BTreeSet<String> {
        let n = self.rng.gen_range(0..3);
        let words = WORDS.choose_multiple(&mut self.rng, n);
        words.map(|w| w.to_string()).collect()
    }
    /// One change at random; none if Windows does not let it be made just now
    /// (the watcher has the file open).
    fn change(&mut self) -> Option<String> {
        use std::fs::{rename, write};
        let top = |world: &Self, folder: &Path| folder.parent() == Some(&*world.at);
        match self.rng.gen_range(0..100) {
            0..=24 => {
                let path = self.name();
                let bytes = self.bytes(&path);
                let there = path.exists();
                self.unseen |= there && self.handle.is_none() && self.journal.is_none();
                if self.rng.gen() {
                    // Written slowly.
                    let mut file = std::fs::File::create(&path).ok()?;
                    let half = bytes.len() / 2;
                    use std::io::Write;
                    file.write_all(&bytes[..half]).unwrap();
                    std::thread::sleep(Duration::from_millis(self.rng.gen_range(0..150)));
                    file.write_all(&bytes[half..]).unwrap();
                } else {
                    write(&path, &bytes).ok()?;
                }
                Some(format!("written {path:?}"))
            }
            25..=34 => {
                let path = self.name();
                let bytes = self.bytes(&path);
                let new = path.with_extension("new");
                write(&new, bytes).unwrap();
                if rename(&new, &path).is_err() {
                    std::fs::remove_file(&new).unwrap();
                    return None;
                }
                Some(format!("put in place {path:?}"))
            }
            35..=49 => {
                let (path, words) = (self.image()?, self.words());
                let done = crate::metadata::write(&path, &words).is_ok();
                Some(format!("words {words:?} to {path:?}: {done}"))
            }
            50..=64 => {
                let from = self.image()?;
                let to = self.name().with_extension(from.extension()?);
                rename(&from, &to).ok()?;
                Some(format!("renamed {from:?} to {to:?}"))
            }
            65..=69 => {
                let (a, b) = (self.image()?, self.image()?);
                let aside = a.with_extension("aside");
                if a == b || a.extension() != b.extension() {
                    return None;
                }
                rename(&a, &aside).ok()?;
                let swapped = rename(&b, &a).is_ok();
                rename(&aside, if swapped { &b } else { &a }).unwrap();
                swapped.then(|| format!("swapped {a:?} {b:?}"))
            }
            70..=75 => {
                let path = self.image()?;
                std::fs::remove_file(&path).ok()?;
                Some(format!("deleted {path:?}"))
            }
            76..=80 => {
                let path = self.folder().join(FOLDERS.choose(&mut self.rng)?);
                std::fs::create_dir_all(&path).unwrap();
                Some(format!("folder {path:?}"))
            }
            81..=87 => {
                let from = self.folder();
                let to = self.folder().join(FOLDERS.choose(&mut self.rng)?);
                if top(self, &from) || to.exists() || to.starts_with(&from) {
                    return None;
                }
                rename(&from, &to).ok()?;
                Some(format!("folder {from:?} to {to:?}"))
            }
            88..=89 => {
                let path = self.folder();
                if top(self, &path) {
                    return None;
                }
                let done = std::fs::remove_dir_all(&path).is_ok();
                Some(format!("folder {path:?} deleted: {done}"))
            }
            90..=91 => {
                // Away for a while, as a drive.
                let path = self.at.join("photos");
                let away = self.at.join("away");
                rename(&path, &away).ok()?;
                std::thread::sleep(Duration::from_millis(self.rng.gen_range(0..400)));
                let end = Instant::now() + Duration::from_secs(10);
                while rename(&away, &path).is_err() {
                    assert!(Instant::now() < end, "cannot come back");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Some("away and back".into())
            }
            92 => {
                // The service stops or answers again; its journal begins anew.
                let made = self.journal.as_ref()?.as_ref()?;
                let mut made = made.1.lock().unwrap();
                if self.rng.gen_ratio(1, 4) {
                    made.id += 1;
                    made.changes.clear();
                    return Some("another journal".into());
                }
                made.down ^= true;
                Some(format!("journal away: {}", made.down))
            }
            93 => {
                self.handle.as_ref()?.check_now();
                Some("check now".into())
            }
            _ => {
                if let Some(handle) = self.handle.take() {
                    handle.stop();
                    return Some("stopped".into());
                }
                self.start();
                Some("started".into())
            }
        }
    }
    fn step(&mut self) {
        if let Some(done) = self.change() {
            self.note(done);
        }
        if self.rng.gen_ratio(1, 4) {
            std::thread::sleep(Duration::from_millis(self.rng.gen_range(0..250)));
        }
    }
    /// What is not as it should be.
    fn wrong(&self) -> Vec<String> {
        let mut wrong = vec![];
        let watched = |p: &Path| self.settings.watched_folders.iter().any(|w| w.covers(p));
        for path in found(&self.at).1.iter().filter(|p| watched(p)) {
            let Ok(image) = image::open(path).map(|i| i.to_rgb8()) else {
                wrong.push(format!("not an image: {path:?}"));
                continue;
            };
            let (size, is) = (image.dimensions(), image.get_pixel(3, 3).0);
            let near = |a: &[u8]| (0..3).all(|i| a[i].abs_diff(is[i]) < 8);
            let kinds = [
                ("thumbnail", Kind::Thumbnail, &self.cache, true),
                ("first view", Kind::Proxy, &self.proxies, size.0 > 512),
            ];
            for (name, kind, cache, needed) in kinds {
                let token = cache.token(path, kind).filter(|_| needed);
                let Some(token) = token else { continue };
                match cache.load(&token, |_| true) {
                    Ok(Some((made, of))) => {
                        let pixel = made.get_pixel(3, 3).0;
                        if !near(&pixel) || of != [size.0, size.1] {
                            wrong.push(format!("{name} of another: {path:?} {pixel:?} {is:?}"));
                        }
                    }
                    other => {
                        let what = other.map(|_| ()).err();
                        wrong.push(format!("no {name}: {path:?} {what:?}"));
                    }
                }
            }
            let words = crate::metadata::read(path).unwrap();
            let stamp = Fingerprint::capture(path).unwrap();
            let known = self.index.get_any(path, &stamp).unwrap();
            let known = known.map(|row| row.tags.iter().map(|t| t.to_string()).collect());
            if known.as_ref() != Some(&words) {
                wrong.push(format!("words of {path:?}: {words:?}, known {known:?}"));
            }
        }
        wrong
    }
    /// In time all is as it should be, and nothing is left to do.
    fn check(&mut self) -> Result<(), String> {
        if self.handle.is_none() {
            self.start();
            self.note("started".into());
        }
        if let Some(Some(made)) = &self.journal {
            made.1.lock().unwrap().down = false;
        }
        // (Wine tells nothing of what is written in folders that were there
        // before the watching began. The journal does.)
        if self.journal.is_none() && crate::model::under_wine() {
            self.handle.as_ref().unwrap().check_now();
            std::thread::sleep(Duration::from_millis(200));
        }
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            std::thread::sleep(Duration::from_millis(80));
            let status = self.handle.as_ref().unwrap().status();
            let still = status.state == "watching" && status.queue + status.folders_waiting == 0;
            let wrong = if still { self.wrong() } else { vec![] };
            if still && wrong.is_empty() {
                break;
            }
            if Instant::now() > end {
                return Err(format!("{wrong:#?}\n{status:?}"));
            }
        }
        Ok(())
    }
    /// Closed and opened again with nothing changed: nothing is made twice.
    /// (The words of an image put in place of a listed one are read once
    /// more as its folder is listed: only then is its creation time known.)
    fn again(&mut self) -> Result<u64, String> {
        std::thread::sleep(Duration::from_millis(300));
        self.check()?;
        let mut read = 0;
        for time in 0..2 {
            self.handle.take().unwrap().stop();
            self.start();
            self.note("opened again".into());
            self.check()?;
            let s = self.handle.as_ref().unwrap().status();
            if (s.thumbnails, s.first_views) != (0, 0) || (time == 1 && s.keywords > 0) {
                return Err(format!("made again: {s:?}"));
            }
            read += s.keywords;
        }
        Ok(read)
    }
}

#[test]
#[ignore = "random use; run by hand"]
fn watched_folders_changed_at_random() {
    let number = |name: &str| std::env::var(name).ok().and_then(|v| v.parse::<u64>().ok());
    let seconds = number("NOIRVIEW_FUZZ_SECONDS").unwrap_or(10);
    let first = number("NOIRVIEW_FUZZ_SEED").unwrap_or_else(rand::random);
    let end = Instant::now() + Duration::from_secs(seconds);
    let mut said = BTreeMap::<&str, u64>::new();
    let mut round = 0;
    while Instant::now() < end {
        let seed = first.wrapping_add(round);
        round += 1;
        let mut w = World::new(seed);
        for _ in 0..w.rng.gen_range(3..8) {
            for _ in 0..w.rng.gen_range(1..25) {
                w.step();
            }
            let result = w.check().and_then(|()| {
                if w.rng.gen_ratio(1, 3) {
                    *said.entry("opened again").or_default() += 1;
                    *said.entry("words read again").or_default() += w.again()?;
                }
                Ok(())
            });
            if let Err(wrong) = result {
                for step in &w.steps {
                    println!("{step}");
                }
                panic!("seed {seed}: {wrong}");
            }
        }
    }
    println!("{round} rounds {said:?}");
}
