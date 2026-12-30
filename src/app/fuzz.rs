//! The whole window used at random: clicks on what is on screen, keys and the
//! wheel, with files changed from outside meanwhile. At every pause what
//! NoirView shows is compared with what is on the disk. Run by hand:
//! `NOIRVIEW_FUZZ_SECONDS=60 cargo test random_use -- --ignored --nocapture`.
use super::*;
use rand::{rngs::StdRng, seq::SliceRandom, Rng, SeedableRng};
use std::collections::BTreeMap;
use std::time::SystemTime;

const SCREEN: Vec2 = Vec2::new(1280., 820.);
/// Sizes the window is given meanwhile; the second is its smallest.
/// The smallest: a whole small display with everything shown large.
const SCREENS: [Vec2; 5] = [
    SCREEN,
    Vec2::new(480., 270.),
    Vec2::new(800., 540.),
    Vec2::new(960., 1040.),
    Vec2::new(1920., 1000.),
];
/// Not clicked: dialogs of the system, other programs, the end of the test.
const LEFT_ALONE: [&str; 3] = ["Settings", "Close NoirView", "Reset"];

/// Answers to a question, clicked more often than other texts.
const ANSWERS: [&str; 12] = [
    "Move", "Remove", "Restore", "Delete", "OK", "Undo", "Cancel", "Rename", "Skip", "Rescan",
    "Rebuild", "Create",
];
/// Buttons that do something to the images chosen.
const WANTED: [&str; 14] = [
    "★ Elite",
    "♥ Favorite",
    "Remove ♥/★",
    "Save keywords",
    "Fav./Elite",
    "Remove from images",
    "Additional",
    "sky",
    "sea",
    "w1",
    "Random",
    "Shuffle",
    "Add to",
    "Move this",
];

/// The names of what floats (their ids).
const FLOATING: [&str; 17] = [
    "toolbar",
    "grid_icon_bar",
    "group_bar",
    "action_panel",
    "locked_tags",
    "busy",
    "toast",
    "big_toast",
    "center_notice",
    "round_message",
    "confirmation",
    "Settings",
    "Image information",
    "Welcome to NoirView",
    "Prompt and seed",
    "Move history",
    "Recently viewed",
];

struct World {
    dir: tempfile::TempDir,
    ctx: egui::Context,
    v: Viewer,
    frame: eframe::Frame,
    screen: Vec2,
    /// The display's scale: another one when the window goes to a display
    /// of another kind.
    scale: f32,
    /// How long the frames took, in milliseconds.
    took: Vec<u32>,
    /// What floats partly outside the window, for how many frames.
    outside: HashMap<Id, u32>,
    rng: StdRng,
    began: Instant,
    /// Texts on screen and where.
    texts: Vec<(Pos2, String)>,
    log: std::collections::VecDeque<String>,
    /// Every image made, by its colour; false: deleted from outside.
    made: std::collections::BTreeMap<u32, bool>,
    /// The next one is written little by little.
    slowly: bool,
    /// Every second seed: names hard to handle.
    odd_names: bool,
    long_names: bool,
    /// Those made in the place of another.
    replacing: BTreeSet<u32>,
    /// A backup was restored: its marks go by the place, also to an image
    /// made there since (in the library only).
    restored: bool,
    /// The marks when a backup was asked for that keeps them.
    keeps: Option<Vec<(PathBuf, crate::ratings::Mark)>>,
    /// Deleted from outside while images were being moved: perhaps after it
    /// was copied (then the copy is the image).
    either: BTreeSet<u32>,
    /// Renamed by another program while images were moved: a move copies and
    /// then removes, so both can stay if it comes in between.
    twice: BTreeSet<u32>,
    errors: std::collections::BTreeMap<String, usize>,
    seen: std::collections::BTreeMap<PathBuf, String>,
    /// Its own files are broken each time it is closed.
    damage: bool,
    /// The stored thumbnails were among them: one can have wrong colours
    /// since (it opens, and nothing tells).
    spoiled: bool,
    /// The library was among them: a letter of a stored path or a mark can
    /// have changed without anyone being able to tell.
    rotted: bool,
    /// The window is asked to close in the next frame.
    close: bool,
    /// An image dropped on the window in the next frame.
    dropped: Option<PathBuf>,
    /// The last sorting asked for, and when the frame before it ended: files
    /// not touched since have the dates and sizes it saw.
    sorted: (u64, SystemTime),
    frame_ended: SystemTime,
    /// The notices shown.
    said: std::collections::BTreeMap<String, usize>,
    told: Option<Instant>,
    /// Saving marks was cancelled: they are in the library only.
    cancelled: bool,
    cancels: u64,
    /// What is open, as last told.
    open: String,
    /// The middle pixel of every texture, and the pictures of the last frame.
    pixels: std::collections::HashMap<egui::TextureId, [u8; 3]>,
    pictures: Vec<(Rect, egui::TextureId)>,
    settings: bool,
    /// Other windows are open: one of them can have the library.
    shared: bool,
    /// `NOIRVIEW_FUZZ_FULL=1`, with `TMPDIR` on a small disk of its own: a
    /// file that takes all the room left now and then.
    ballast: Option<PathBuf>,
    /// What a step found wrong: told by the next check.
    failed: Option<String>,
}
/// Names that are hard for one part of the program or another.
fn odd_name(id: u32, ext: &str) -> String {
    let i = format!("i{id:04}");
    match id % 14 {
        0 => format!("{i} #1 100%25.{ext}"),
        1 => format!("{i} \u{e4}\u{f6} e\u{301}.{ext}"),
        2 => format!("{i} \u{1f600}\u{200d}\u{65e5}\u{672c}.{ext}"),
        3 => format!("{i}{}.{ext}", "x".repeat(230)),
        4 => format!("{i}.{}", ext.to_uppercase()),
        5 => format!("{i}.jpg.{ext}"),
        6 => format!("{i}..{ext}"),
        7 => format!(".{i}.{ext}"),
        8 => format!("{i} 'a' & b;$(c) [d]{{e}}.{ext}"),
        9 => format!("{i} \u{5e9}\u{5dc}\u{5d5}\u{5dd}.{ext}"),
        10 => format!("{i} .{ext}"),
        11 => format!("{i} (2).{ext}"),
        12 => format!(".tmp{i}.{ext}"),
        _ => format!("{i}.{ext}"),
    }
}
/// As other programs do: Windows refuses a file that is being read, for a
/// moment.
fn patiently<T>(mut work: impl FnMut() -> std::io::Result<T>) -> T {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        match work() {
            Ok(done) => return done,
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) && Instant::now() < end => {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => panic!("{e}"),
        }
    }
}
fn colour(id: u32) -> image::Rgb<u8> {
    let [_, r, g, b] = (id * 2654435 % (1 << 24)).to_be_bytes();
    image::Rgb([r, g, b])
}
fn pictures(shape: &egui::Shape, out: &mut Vec<(Rect, egui::TextureId)>) {
    match shape {
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| pictures(s, out)),
        egui::Shape::Rect(r) => {
            if let Some(brush) = &r.brush {
                out.push((r.rect, brush.fill_texture_id));
            }
        }
        egui::Shape::Mesh(m) if m.texture_id != Default::default() => {
            out.push((m.calc_bounds(), m.texture_id));
        }
        _ => {}
    }
}
fn collect(shape: &egui::Shape, clip: Rect, out: &mut Vec<(Pos2, String)>) {
    match shape {
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, clip, out)),
        egui::Shape::Text(t) => {
            let at = Rect::from_min_size(t.pos, t.galley.size()).center();
            if clip.contains(at) {
                out.push((at, t.galley.text().to_owned()));
            }
        }
        _ => {}
    }
}
/// In a damaged image, before its number.
const BROKEN: &[u8] = b"image cut or spoiled, number ";
/// One in thirteen images is damaged: listed, marked and moved as any.
fn is_broken(id: u32) -> bool {
    id % 13 == 5
}
/// Cut, or spoiled in the middle.
fn break_image(id: u32, data: &mut Vec<u8>) {
    let half = data.len() / 2;
    match id / 13 % 4 {
        0 => data.truncate(half),
        1 => data.truncate(12),
        2 => data[half..].fill(0),
        _ => (data[half / 2..].iter_mut().enumerate()).for_each(|(i, b)| *b ^= (i * 37) as u8),
    }
    data.extend_from_slice(BROKEN);
    data.extend_from_slice(&id.to_le_bytes());
}
/// Whether a file made here is an image by its name.
fn image_name(path: &Path) -> bool {
    let name = path.to_string_lossy().to_ascii_lowercase();
    let image = |e| name.contains(e);
    // (A long path's `.jpeg` is `.JPE` and its `.webp` `.WEB` in the Recycle Bin
    // of Windows.)
    [".png", ".web", ".bmp", ".jpg", ".jpe"].iter().any(image) && !name.contains(".xmp")
}
impl World {
    fn new(seed: u64, settings: bool) -> Self {
        Self::begun(seed, settings, None)
    }
    /// `older`: with what an earlier version left (`kept`), opened as at any
    /// start. Its folder is where it was: the library has whole paths.
    fn begun(seed: u64, settings: bool, older: Option<&serde_json::Value>) -> Self {
        // Every fourth seed: paths longer than the 260 letters that Windows
        // takes as they are.
        let long_names = seed % 4 == 1;
        let prefix = if long_names {
            "l".repeat(120)
        } else {
            ".tmp".into()
        };
        // (By its full name, as NoirView names it: "RUNNER~1" elsewhere.)
        let temp = crate::model::real_path(&std::env::temp_dir());
        let dir = match older {
            None => (tempfile::Builder::new().prefix(&prefix)).tempdir_in(temp),
            Some(kept) => {
                let there = PathBuf::from(kept["dir"].as_str().unwrap());
                let (folder, name) = (there.parent().unwrap(), there.file_name().unwrap());
                let aside = folder.join("aside");
                std::fs::rename(&there, &aside).unwrap();
                let dir = (tempfile::Builder::new().prefix(name))
                    .rand_bytes(0)
                    .tempdir_in(folder);
                for entry in std::fs::read_dir(&aside).unwrap().flatten() {
                    std::fs::rename(entry.path(), there.join(entry.file_name())).unwrap();
                }
                std::fs::remove_dir(aside).unwrap();
                dir
            }
        }
        .unwrap();
        for folder in ["photos/sub", "other", "dest", "data"] {
            std::fs::create_dir_all(dir.path().join(folder)).unwrap();
        }
        // The Recycle Bin of these images.
        std::env::set_var("XDG_DATA_HOME", dir.path().join("home"));
        let ctx = egui::Context::default();
        let (data, exe) = (dir.path().join("data"), dir.path().to_path_buf());
        let dest = dir.path().join("dest");
        let mut rng = StdRng::seed_from_u64(seed);
        let (recursive, confirm) = (rng.gen(), rng.gen());
        // Watched too, by this process: thumbnails, first views and keywords
        // are made while everything else goes on.
        std::env::set_var("NOIRVIEW_WATCH_CONTROL", dir.path().join("control"));
        let watched = if rng.gen_ratio(1, 2) {
            ["photos", "other"][..rng.gen_range(1..3)]
                .iter()
                .map(|folder| crate::model::WatchedFolder {
                    path: dir.path().join(folder),
                    subfolders: rng.gen(),
                    thumbnail_mb: 64,
                    first_view_mb: 64,
                    remove_oldest: rng.gen(),
                })
                .collect()
        } else {
            vec![]
        };
        let first_views = rng.gen();
        use crate::model::Order::{Random, Sequential, Shuffle};
        let orders = [Sequential, Random, Shuffle];
        let order = orders[rng.gen_range(0..3)];
        let pages = [Sequential, Sequential, Random, Shuffle][rng.gen_range(0..4)];
        let from_older = older.is_some();
        let startup = Startup::with_reader(
            move || {
                if from_older {
                    let store = crate::storage::Store {
                        path: data.join("library.json"),
                        exe_dir: exe,
                    };
                    return Loaded {
                        library: store.load().map_err(|e| format!("{e:#}")),
                        store: Some(store),
                    };
                }
                let mut library = Library::default();
                library.settings.recursive = recursive;
                library.settings.order = order;
                library.settings.grid_page_order = pages;
                library.settings.confirm_delete = confirm;
                library.settings.confirm_restore = confirm;
                library.settings.destination = dest;
                library.settings.watch_folders = !watched.is_empty();
                library.settings.watched_folders = watched;
                library.settings.watch_while_active = true;
                if first_views {
                    library.settings.loading_mode = crate::model::LoadingMode::Aggressive;
                }
                library.create_manual_tag("sky".into());
                library.create_manual_tag("sea".into());
                Loaded {
                    store: Some(crate::storage::Store {
                        path: data.join("library.json"),
                        exe_dir: exe,
                    }),
                    library: Ok(library),
                }
            },
            || {},
        );
        // Two seeds of three: the view is built over many frames, as that of a
        // very long list.
        let slow = !seed.is_multiple_of(3) && many().is_none();
        crate::model::view_build::TEST_FILTER_STEP.set(if slow { 4 } else { 256 });
        crate::model::view_build::TEST_FRAME_STEPS.set(slow.then_some(5));
        let photos = dir.path().join("photos");
        let given = older.is_none().then_some(photos);
        let mut v = Viewer::bootstrap(ctx.clone(), "test GPU".into(), given, startup);
        // One seed of five: the images are read slowly, as over a network.
        if seed.is_multiple_of(5) {
            let ctx = ctx.clone();
            v.folders = crate::folder::FolderLoader::new(move || {
                crate::identity::CAPTURE_TIME.set(Duration::from_millis(25));
                ctx.request_repaint();
            });
        }
        // The system's file dialogs stay shut.
        v.picking.store(true, Ordering::SeqCst);
        let mut w = Self {
            dir,
            ctx,
            v,
            frame: eframe::Frame::_new_kittest(),
            screen: SCREEN,
            scale: 1.,
            ballast: std::env::var_os("NOIRVIEW_FUZZ_FULL")
                .map(|_| std::env::temp_dir().join("ballast")),
            failed: None,
            took: vec![],
            outside: Default::default(),
            rng,
            began: Instant::now(),
            texts: vec![],
            log: Default::default(),
            made: Default::default(),
            slowly: false,
            odd_names: !seed.is_multiple_of(2),
            long_names,
            replacing: Default::default(),
            restored: false,
            keeps: None,
            either: Default::default(),
            twice: Default::default(),
            errors: Default::default(),
            seen: Default::default(),
            said: Default::default(),
            told: None,
            cancelled: false,
            cancels: 0,
            open: String::new(),
            pixels: Default::default(),
            pictures: vec![],
            close: false,
            dropped: None,
            sorted: (u64::MAX, SystemTime::now()),
            frame_ended: SystemTime::now(),
            damage: false,
            spoiled: false,
            rotted: false,
            settings,
            shared: false,
        };
        if let Some(kept) = older {
            let part = |name: &str| kept[name].clone();
            w.made = serde_json::from_value(part("made")).unwrap();
            w.replacing = serde_json::from_value(part("replacing")).unwrap();
            w.either = serde_json::from_value(part("either")).unwrap();
            w.restored = part("restored") == true;
            w.cancelled = part("cancelled") == true;
            return w;
        }
        for i in 0..40 {
            w.make(if i < 28 { "photos" } else { "other" });
        }
        let mut small = std::io::Cursor::new(vec![]);
        (image::RgbImage::new(4, 4).write_to(&mut small, image::ImageFormat::Png)).unwrap();
        for i in 0..many().unwrap_or(0) {
            let path = w.dir.path().join(format!("photos/m{i:06}.png"));
            std::fs::write(path, small.get_ref()).unwrap();
        }
        w
    }
    /// Closed, and left as it is for a later version (`begun`).
    fn kept(mut self, seed: u64, to: &Path) {
        self.restart().and_then(|()| self.check()).unwrap();
        let v = &self.v;
        let kept = serde_json::json!({
            "dir": self.dir.path(), "seed": seed, "marks": marks_of(&v.lib),
            "settings": v.lib.settings, "folder": v.folder, "library": v.library,
            "tags": v.lib.tags, "made": self.made,
            "replacing": self.replacing, "either": self.either,
            "restored": self.restored, "cancelled": self.cancelled,
        });
        let to = to.join(format!("{seed}.json"));
        std::fs::write(to, serde_json::to_vec(&kept).unwrap()).unwrap();
        std::mem::forget(self);
    }
    /// All that the earlier version left is there.
    fn is_as_kept(&mut self, kept: &serde_json::Value) -> Result<(), String> {
        let end = Instant::now() + Duration::from_secs(30);
        while self.v.startup.is_some()
            || self.v.pending_open.is_some()
            || self.v.view_pending
            || self.v.loading
        {
            self.run(vec![]);
            std::thread::sleep(Duration::from_millis(3));
            if Instant::now() > end {
                return Err("never started with what is there".into());
            }
        }
        let v = &self.v;
        let now = serde_json::json!({
            "marks": marks_of(&v.lib), "folder": v.folder, "library": v.library,
            "tags": v.lib.tags,
        });
        for (name, now) in now.as_object().unwrap() {
            if *now != kept[name] {
                return Err(format!("{name} was {}, now {now}", kept[name]));
            }
        }
        let now = serde_json::to_value(&v.lib.settings).unwrap();
        for (name, was) in kept["settings"].as_object().unwrap() {
            let is = now.get(name);
            if name != "cache_mb" && !is.is_some_and(|is| crate::model::same_value(is, was)) {
                return Err(format!("{name} was {was}, now {is:?}"));
            }
        }
        self.check()
    }
    /// One of the files NoirView keeps for itself, broken while it is closed.
    fn damage_own_files(&mut self) {
        let (mut files, mut open) = (vec![], vec![]);
        let mut folders = vec![self.dir.path().join("data")];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.to_string_lossy().ends_with("-shm") {
                    // Memory shared by those who have the database open: a
                    // thread of the window just closed.
                    open.push(path);
                } else {
                    files.push(path);
                }
            }
        }
        if !open.is_empty() {
            *self.said.entry("(still open)".into()).or_default() += 1;
            println!("still open: {open:?}");
        }
        files.sort();
        let Some(path) = files.choose(&mut self.rng) else {
            return;
        };
        // (Windows lets no one read a file that another has locked.)
        let Ok(mut data) = std::fs::read(path) else {
            return;
        };
        let name = path.strip_prefix(self.dir.path()).unwrap().to_path_buf();
        for _ in 0..self.rng.gen_range(1..6) {
            crate::fuzz::damage(&mut data, &mut self.rng);
        }
        if std::fs::write(path, data).is_err() {
            return;
        }
        self.note(format!("damaged {name:?}"));
        self.spoiled |= name.to_string_lossy().contains("thumbnails");
        self.rotted |= name.to_string_lossy().contains("library.sqlite3");
        let kind: String = (name.to_string_lossy().chars())
            .filter(|c| !c.is_ascii_digit())
            .collect();
        *self.said.entry(format!("(damaged {kind})")).or_default() += 1;
    }
    /// Every marked image whose file is known has the file's own record too:
    /// by it the mark is found after a rename.
    fn saved_marks_are_whole(&self) -> Result<(), String> {
        let library = self.dir.path().join("data/library.sqlite3");
        if !library.exists() {
            // Closed before it was read for the first time.
            return Ok(());
        }
        let lacking = (|| -> rusqlite::Result<Vec<String>> {
            let c = rusqlite::Connection::open(library)?;
            let mut q = c.prepare(
                "SELECT i.path FROM images i JOIN image_identity fi ON fi.image_id=i.id
                WHERE (i.favorite=1 OR i.elite=1)
                AND NOT EXISTS(SELECT 1 FROM file_marks m WHERE m.identity=fi.identity)",
            )?;
            let rows = q.query_map([], |r| r.get(0))?.collect();
            rows
        })()
        .map_err(|e| format!("the library: {e}"))?;
        if lacking.is_empty() {
            Ok(())
        } else {
            Err(format!("marked without a record of the file: {lacking:?}"))
        }
    }
    /// NoirView closed in the middle of it all, and started again.
    fn restart(&mut self) -> Result<(), String> {
        self.note("closed".into());
        // Would start the test program as the background watcher.
        self.v.lib.settings.watch_background = false;
        let end = Instant::now() + Duration::from_secs(30);
        let mut asked = Instant::now() - Duration::from_secs(9);
        while !self.v.close_allowed {
            if let Some(Dialog::CloseFailed { message, .. }) = &self.v.dialog {
                if self.ballast.as_ref().is_some_and(|b| b.exists()) {
                    // As "Try again" does.
                    let text = format!("(closing on a full disk: {message})");
                    *self.said.entry(text).or_default() += 1;
                    self.make_room();
                    self.v.dialog = None;
                    continue;
                }
                return Err(format!("cannot close: {message}"));
            }
            if Instant::now() > end {
                return Err(format!(
                    "never closed: busy {} saving {:?} closing {}",
                    self.v.busy, self.v.tag_saving, self.v.closing
                ));
            }
            // Again, should a move have been under way.
            if !self.v.closing && asked.elapsed() > Duration::from_millis(300) {
                asked = Instant::now();
                self.close = true;
                if let Some(control) = &self.v.move_control {
                    control.paused.store(false, Ordering::SeqCst);
                }
                if self.v.tag_control.paused.load(Ordering::SeqCst) {
                    self.v.pause_tag_saving(false);
                }
            }
            self.run(vec![]);
            std::thread::sleep(Duration::from_millis(3));
        }
        eframe::App::on_exit(&mut self.v, None);
        // (Closed before the library was read: nothing changed or saved.)
        let unread = self.v.store.is_none();
        // Closed with the Move grid open: the grid's usual settings back.
        let mut before = self.v.lib.settings.clone();
        before.leave_move_grid_settings();
        let before = serde_json::to_value(&before).unwrap();
        let mut folder = self.v.folder.clone();
        // Started with an image, one just come to its folder now and then.
        let mut image = None;
        if !self.damage && self.rng.gen_ratio(1, 3) {
            image = if self.rng.gen() {
                let to = ["photos", "other", "photos/sub"][self.rng.gen_range(0..3)];
                let new = self.made.len() as u32 + 1;
                let to = self.dir.path().join(to).join(format!("new {new}.png"));
                self.make_at(new, &to);
                Some(to)
            } else {
                self.some_image()
            };
            if image.is_some() {
                folder = image.clone();
            }
        }
        // Or with nothing: what was open last opens again.
        let v = &self.v;
        let last = (v.folder.clone(), v.library.clone(), v.current.clone());
        // (Closed before the folder of a library just restored was open.)
        let other = v.pending_open.is_some() && v.lib.last_folder != v.folder;
        let plain = !self.damage && !other && image.is_none() && self.rng.gen();
        if plain {
            folder = None;
        }
        if last.0.is_none() && last.1.is_none() && !other {
            // (Closed before the first one was open.)
            folder = folder.or(Some(self.dir.path().join("photos")));
        }
        if self.damage {
            // (A list of folders is known by the library alone.)
            folder = folder.or(last.1.iter().flatten().next().map(|(f, _)| f.clone()));
            // (Closed before the first one was open.)
            folder = folder.or(Some(self.dir.path().join("photos")));
            self.damage_own_files();
        } else {
            self.saved_marks_are_whole()?;
        }
        let store = crate::storage::Store {
            path: self.dir.path().join("data/library.json"),
            exe_dir: self.dir.path().to_path_buf(),
        };
        let startup = Startup::with_reader(
            move || Loaded {
                library: store.load().map_err(|e| format!("{e:#}")),
                store: Some(store),
            },
            || {},
        );
        self.make_room();
        crate::keyword_index::check_again();
        self.ctx = egui::Context::default();
        self.v = Viewer::bootstrap(self.ctx.clone(), "test GPU".into(), folder, startup);
        self.sorted.0 = u64::MAX;
        self.v.picking.store(true, Ordering::SeqCst);
        self.texts.clear();
        self.note("started again".into());
        while self.v.startup.is_some() {
            if Instant::now() > end {
                return Err("never started".into());
            }
            self.run(vec![]);
            std::thread::sleep(Duration::from_millis(3));
        }
        if self.damage {
            self.note(format!("library read: {}", self.v.persist_allowed));
            if !self.v.persist_allowed && self.rng.gen_ratio(3, 4) {
                self.run(vec![]);
                self.run(vec![]);
                if !self.click_one_of(&["Start a new library"]) {
                    return Err(format!("nothing to choose: {:?}", self.texts));
                }
                // The marks of the last backup come back, by path.
                self.restored = true;
                while !self.v.persist_allowed {
                    if Instant::now() > end {
                        return Err("no new library".into());
                    }
                    self.run(vec![]);
                    std::thread::sleep(Duration::from_millis(3));
                }
            }
            let read = if self.v.persist_allowed {
                "read"
            } else {
                "not read"
            };
            *self.said.entry(format!("(library {read})")).or_default() += 1;
            return Ok(());
        }
        let after = serde_json::to_value(&self.v.lib.settings).unwrap();
        let custom = self.v.lib.settings.memory_use() == crate::model::MemoryUse::Custom;
        for (name, value) in before.as_object().unwrap() {
            // Counted from the computer's memory, once a second.
            if (name == "cache_mb" && !custom) || unread {
                continue;
            }
            let now = after.get(name);
            if !now.is_some_and(|now| crate::model::same_value(now, value)) {
                return Err(format!("{name} was {value}, now {:?}", after.get(name)));
            }
        }
        if let Some(image) = image {
            self.note(format!("started with {}", image.display()));
            self.is_shown(&image, "given at the start")?;
        } else if plain {
            self.note("started with nothing given".into());
            while self.v.pending_open.is_some() || self.v.view_pending || self.v.loading {
                self.run(vec![]);
                std::thread::sleep(Duration::from_millis(3));
                if Instant::now() > end {
                    return Err("started again: the folder never read".into());
                }
            }
            let v = &self.v;
            let deep = v.lib.settings.recursive;
            let same = match &last {
                (_, Some(roots), _) => v.library.as_ref() == Some(roots),
                // (An image in a subfolder that is not read any more opens
                // its own.)
                (Some(folder), _, Some(image))
                    if !crate::folder::in_roots(&[(folder.clone(), deep)], image) =>
                {
                    true
                }
                (folder, ..) => v.folder == *folder,
            };
            if !same || (last.2.as_ref().is_some_and(|p| p.is_file()) && v.current != last.2) {
                return Err(format!(
                    "open was {last:?}, after a start {:?} {:?} {:?}",
                    v.folder, v.library, v.current
                ));
            }
            *self.said.entry("(started plainly)".into()).or_default() += 1;
        }
        Ok(())
    }
    fn fill_the_disk(&mut self) {
        use std::io::Write;
        let Some(path) = self.ballast.clone() else {
            return;
        };
        self.note("the disk is full".into());
        // What fails to be saved in the images is in the library only.
        self.cancelled = true;
        let mut file = std::fs::File::create(path).unwrap();
        for size in [1 << 16, 1 << 9, 1] {
            let block = vec![0; size];
            while file.write_all(&block).is_ok() {}
        }
    }
    fn make_room(&mut self) {
        if self.ballast.as_ref().is_some_and(|b| b.exists()) {
            std::fs::remove_file(self.ballast.as_ref().unwrap()).unwrap();
            self.note("room on the disk".into());
        }
    }
    fn note(&mut self, text: String) {
        crate::fuzz::doing(Some(&text));
        self.log.push_back(text);
    }
    fn make(&mut self, folder: &str) {
        let id = self.made.len() as u32 + 1;
        let ext = ["png", "webp", "bmp", "jpg", "jpeg"][id as usize % 5];
        let name = match self.odd_names {
            true => odd_name(id, ext),
            false => format!("i{id:04}.{ext}"),
        };
        // (One name is as long as a name can be already.)
        let name = if self.long_names && name.len() < 100 {
            "long ".repeat(24) + &name
        } else {
            name
        };
        let path = self.dir.path().join(folder).join(name);
        self.make_at(id, &path);
    }
    fn make_at(&mut self, id: u32, path: &Path) {
        let ext = path.extension().unwrap().to_str().unwrap();
        let ext = ext.to_ascii_lowercase();
        let side = 40 + id % 30;
        self.make_room();
        // Written whole, as a copy ends.
        let part = self.dir.path().join(format!("part.{ext}"));
        let image = image::RgbImage::from_pixel(side, 33, colour(id));
        if id.is_multiple_of(11) {
            // Named as another format than it is.
            let inside = if ext == "png" {
                image::ImageFormat::WebP
            } else {
                image::ImageFormat::Png
            };
            image.save_with_format(&part, inside).unwrap();
        } else if ext.starts_with('j') {
            let file = std::fs::File::create(&part).unwrap();
            image::codecs::jpeg::JpegEncoder::new_with_quality(file, 100)
                .encode_image(&image)
                .unwrap();
        } else {
            image.save(&part).unwrap();
        }
        if is_broken(id) {
            let mut data = std::fs::read(&part).unwrap();
            break_image(id, &mut data);
            std::fs::write(&part, data).unwrap();
        }
        if id.is_multiple_of(7) && !path.exists() {
            // From a program that keeps keywords beside the image.
            let words = BTreeSet::from([format!("beside{}", id % 3)]);
            std::fs::write(metadata::sidecar(path), metadata::packet(&words)).unwrap();
        }
        if std::mem::take(&mut self.slowly) {
            // Written at its place, as image generators do: seen half done.
            use std::io::Write;
            let data = std::fs::read(&part).unwrap();
            std::fs::remove_file(&part).unwrap();
            let (first, rest) = data.split_at(self.rng.gen_range(0..data.len()));
            let mut file = patiently(|| std::fs::File::create(path));
            file.write_all(first).unwrap();
            for _ in 0..self.rng.gen_range(0..40) {
                self.run(vec![]);
                std::thread::sleep(Duration::from_millis(4));
            }
            file.write_all(rest).unwrap();
        } else {
            patiently(|| std::fs::rename(&part, path));
        }
        self.made.insert(id, true);
    }
    /// Bars, windows and notices are to stay in the window, also when its
    /// size changes: those that do not are told of at the end.
    fn look_for_strays(&mut self) {
        // (`NOIRVIEW_FUZZ_MARGIN=-150` to see that it finds them.)
        let margin = std::env::var("NOIRVIEW_FUZZ_MARGIN").ok();
        let margin = margin.and_then(|m| m.parse().ok()).unwrap_or(1.5);
        let window = Rect::from_min_size(Pos2::ZERO, self.screen).expand(margin);
        let floating: Vec<(Id, Rect)> = self.ctx.memory(|m| {
            let layers = m.areas().visible_layer_ids().into_iter();
            layers
                .filter(|l| l.order != egui::Order::Background)
                .filter_map(|l| Some((l.id, m.area_rect(l.id)?)))
                .collect()
        });
        let mut outside = HashMap::new();
        for (id, rect) in floating {
            let known = FLOATING.iter().find(|name| Id::new(**name) == id);
            if self.screen != SCREEN {
                let name = known.unwrap_or(&"others");
                let seen = format!("(in other window sizes: {name})");
                *self.said.entry(seen).or_default() += 1;
            }
            if window.contains_rect(rect) {
                continue;
            }
            // The first frames are for measuring.
            let frames = self.outside.get(&id).unwrap_or(&0) + 1;
            outside.insert(id, frames);
            if frames == 6 {
                let name = known.map_or_else(|| format!("{id:?}"), |n| n.to_string());
                let (w, h) = (self.screen.x, self.screen.y);
                let kind = format!("(outside the {w} x {h} window: {name})");
                self.note(format!("{kind} at {rect:?}"));
                if !self.said.contains_key(&kind) {
                    println!("{kind} at {rect:?}, step {}", self.log.len());
                }
                *self.said.entry(kind).or_default() += 1;
            }
        }
        self.outside = outside;
    }
    fn run(&mut self, events: Vec<egui::Event>) {
        crate::fuzz::doing(None);
        let mut raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
            time: Some(self.began.elapsed().as_secs_f64()),
            focused: true,
            events,
            ..Default::default()
        };
        raw.dropped_files = (self.dropped.take().into_iter())
            .map(|path| egui::DroppedFile {
                path: Some(path),
                ..Default::default()
            })
            .collect();
        let window = raw.viewports.entry(raw.viewport_id).or_default();
        window.native_pixels_per_point = Some(self.scale);
        if std::mem::take(&mut self.close) {
            window.events.push(egui::ViewportEvent::Close);
        }
        if self.v.slideshow {
            *self.said.entry("(slideshow frame)".into()).or_default() += 1;
            if self.rng.gen_ratio(1, 3) {
                // The next slide is due.
                self.v.last_slide -= Duration::from_secs(200);
            }
        }
        let shown = (self.v.slideshow, self.v.current.clone());
        eframe::App::raw_input_hook(&mut self.v, &self.ctx, &mut raw);
        let (v, frame) = (&mut self.v, &mut self.frame);
        let (began, at) = (Instant::now(), SystemTime::now());
        let out = self.ctx.run(raw, |ctx| eframe::App::update(v, ctx, frame));
        // With a drive made slow from outside: the window must not wait for it.
        static LONGEST: std::sync::LazyLock<Option<u128>> =
            std::sync::LazyLock::new(|| std::env::var("NOIRVIEW_FUZZ_FRAME").ok()?.parse().ok());
        let took = began.elapsed().as_millis();
        self.took.push(took as u32);
        if LONGEST.is_some_and(|longest| took > longest) {
            let at = at.duration_since(SystemTime::UNIX_EPOCH).unwrap();
            let step = self.log.back();
            println!(
                "frame of {took} ms at {:.3} after {step:?}",
                at.as_secs_f64()
            );
        }
        if shown.0 && self.v.slideshow && shown.1 != self.v.current {
            *self.said.entry("(slide changed)".into()).or_default() += 1;
        }
        if self.sorted.0 != self.v.sort_request {
            self.sorted = (self.v.sort_request, self.frame_ended);
        }
        self.frame_ended = SystemTime::now();
        self.trace();
        self.look_for_strays();
        let cancels = self.v.tag_control.cancel.load(Ordering::SeqCst);
        self.cancelled |= cancels > 0 && cancels != self.cancels;
        self.cancels = cancels;
        self.texts.clear();
        self.pictures.clear();
        for s in &out.shapes {
            collect(&s.shape, s.clip_rect, &mut self.texts);
            pictures(&s.shape, &mut self.pictures);
        }
        for (id, delta) in &out.textures_delta.set {
            if let (egui::ImageData::Color(image), None) = (&delta.image, delta.pos) {
                let [w, h] = image.size;
                let [r, g, b, _] = image.pixels[h / 2 * w + w / 2].to_array();
                self.pixels.insert(*id, [r, g, b]);
            }
        }
        for id in &out.textures_delta.free {
            self.pixels.remove(id);
        }
        if !self.settings {
            self.v.settings = false;
        }
        // Marks made meanwhile are in the library only.
        self.cancelled |= !self.v.lib.settings.marks_in_images;
        if let Some((text, at)) = self.v.toast.as_ref().filter(|t| self.told != Some(t.1)) {
            self.told = Some(*at);
            // Without numbers: what was done, how many times.
            let root = self.dir.path().display().to_string();
            let text = text.replace(&root, "");
            let kind = text.chars().filter(|c| !c.is_ascii_digit()).collect();
            // (One that is not there is not told of as a failure.)
            let gone = ["No such file", "cannot find the file"];
            assert!(
                !text.contains("in NoirView only") || !gone.iter().any(|g| text.contains(g)),
                "{text}"
            );
            // A mark from a backup went after its renamed image: in the
            // library only, until "Save the marks made so far".
            self.cancelled |= text.starts_with("Preserved marks for");
            if text.starts_with("Backup restored") {
                self.restored = true;
                for (path, mark) in self.keeps.take().into_iter().flatten() {
                    let now = self.v.lib.mark(&path);
                    if now != Some(mark) {
                        let name = path.file_name().unwrap().to_string_lossy();
                        let last = self.log.len().saturating_sub(60);
                        for (n, line) in self.log.iter().enumerate() {
                            if n >= last || line.contains(&*name) {
                                println!("  {n} {line}");
                            }
                        }
                    }
                    assert_eq!(now, Some(mark), "{path:?} after a restored backup");
                }
            }
            *self.said.entry(kind).or_default() += 1;
        }
        if let Some(Dialog::Error(e)) = &self.v.dialog {
            let root = self.dir.path().display().to_string();
            let last: Vec<_> = self.log.iter().rev().take(4).cloned().collect();
            let said = format!("{}\n    after {last:?}", e.replace(&root, ""));
            *self.errors.entry(said).or_default() += 1;
            self.v.dialog = None;
        }
    }
    /// Every change of an image's mark, of the one known to be in the file
    /// and of its keywords.
    fn trace(&mut self) {
        let root = self.dir.path().display().to_string() + "/";
        for what in crate::fuzz::traced() {
            // A line per image, to be found by its name.
            for part in what.split("), (") {
                self.log
                    .push_back(format!("    {}", part.replace(&root, "")));
            }
        }
        let v = &self.v;
        let open = format!(
            "{:?} subfolders {} watched {:?} images {} loading {} opening {:?}",
            v.folder,
            v.folder_deep,
            v.library,
            v.files.len(),
            v.loading,
            v.pending_open
        );
        if open != self.open {
            self.log
                .push_back(format!("    list {}", open.replace(&root, "")));
            self.open = open;
        }
        let lib = &self.v.lib;
        let paths: BTreeSet<_> = (lib.photos.keys().cloned())
            .chain(lib.ratings.iter().map(|(p, _)| p.clone()))
            .chain(self.seen.keys().cloned())
            .collect();
        for path in paths {
            let tags = lib
                .photos
                .get(&path)
                .map(|m| m.tags.iter().collect::<Vec<_>>().join(" "));
            let now = format!(
                "{:?} known {:?} words {:?} waiting {:?}",
                lib.mark(&path),
                lib.ratings.get(&path),
                tags.unwrap_or_default(),
                self.v.mark_pending.get(&path)
            );
            if self.seen.get(&path) != Some(&now) {
                let file = metadata::read_all(&path).map(|f| f.rating).ok();
                let name = path.strip_prefix(self.dir.path()).unwrap_or(&path);
                self.log
                    .push_back(format!("    {name:?}: {now}; file {file:?}"));
                self.seen.insert(path, now);
            }
        }
    }
    fn click(&mut self, at: Pos2, button: egui::PointerButton, hold: bool) {
        self.run(vec![egui::Event::PointerMoved(at)]);
        for pressed in [true, false] {
            self.run(vec![egui::Event::PointerButton {
                pos: at,
                button,
                pressed,
                modifiers: Default::default(),
            }]);
            if hold && pressed {
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(60));
                    self.run(vec![]);
                }
            }
        }
        self.run(vec![]);
    }
    fn key(&mut self, key: egui::Key, modifiers: egui::Modifiers) {
        for pressed in [true, false] {
            self.run(vec![egui::Event::Key {
                key,
                physical_key: None,
                pressed,
                repeat: false,
                modifiers,
            }]);
        }
    }
    fn images(&self, folder: &Path, deep: bool) -> Vec<PathBuf> {
        let mut found = vec![];
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if path.is_dir() {
                if deep {
                    found.extend(self.images(&path, deep));
                }
            } else if image_name(&path)
                && !path.starts_with(self.dir.path().join("home/Trash/info"))
            {
                found.push(path);
            }
        }
        found.sort();
        found
    }
    fn some_image(&mut self) -> Option<PathBuf> {
        let folder = self
            .dir
            .path()
            .join(["photos", "other"][self.rng.gen_range(0..2)]);
        self.images(&folder, true).choose(&mut self.rng).cloned()
    }
    /// Clicks a text that begins with one of `starts`.
    fn click_one_of(&mut self, starts: &[&str]) -> bool {
        let texts: Vec<_> = (self.texts.iter())
            .filter(|(_, t)| starts.iter().any(|n| t.starts_with(n)))
            .cloned()
            .collect();
        let Some((at, text)) = texts.choose(&mut self.rng) else {
            return false;
        };
        self.note(format!("choose {text:?}"));
        self.click(*at, egui::PointerButton::Primary, false);
        true
    }
    /// Any of the switches and choices of the settings the other way: most of
    /// what they bring is off at first.
    fn turn_settings_about(&mut self) {
        // (Another program is not started, nor a service.)
        const LEFT: [&str; 3] = ["watch_background", "usn_autostart", "backup_exit"];
        let corners = ["top_left", "top_right", "bottom_left", "bottom_right"];
        let shows = ["always", "button", "itself"];
        let choices: [(&str, &[&str]); 8] = [
            ("favorite_style", &["buttons", "text", "icon"]),
            ("round_notice_place", &["center", "top", "bottom", "corner"]),
            ("preview_close_move_dir", &["any", "left", "right", "up"]),
            ("move_x_corner", &corners),
            ("move_mark_corner", &corners),
            (
                "grid_position_bar_side",
                &["left", "right", "top", "bottom"],
            ),
            ("delete_small_show", &shows),
            ("move_small_show", &shows),
        ];
        let mut settings = serde_json::to_value(&self.v.lib.settings).unwrap();
        for (name, value) in settings.as_object_mut().unwrap() {
            if LEFT.contains(&name.as_str()) || !self.rng.gen_ratio(1, 3) {
                continue;
            }
            if let Some(on) = value.as_bool() {
                *value = (!on).into();
            } else if let Some((_, all)) = choices.iter().find(|(n, _)| n == name) {
                *value = (*all.choose(&mut self.rng).unwrap()).into();
            } else if name == "thumbnail_count" || name == "move_grid_count" {
                *value = [1, 2, 4, 9, 30][self.rng.gen_range(0..5)].into();
            } else if name == "grid_position_bar_pages" {
                *value = 2.into();
            } else if name == "preview_close_move_px" {
                *value = 40.into();
            } else {
                continue;
            }
            let line = format!("setting {name}: {value}");
            self.log.push_back(line);
        }
        self.v.lib.settings = serde_json::from_value(settings).unwrap();
        self.v.changed();
        self.v.rebuild();
    }
    /// Whatever can be clicked or dragged on screen (of the area `only`),
    /// also what has no text: icons, sliders, tiles, handles.
    fn step_on_a_control(&mut self, only: Option<&str>) {
        let screen = Rect::from_min_size(Pos2::ZERO, self.screen);
        let only = only.map(egui::Id::new);
        let controls: Vec<_> = self.ctx.viewport(|v| {
            let widgets = &v.prev_pass.widgets;
            let layers = widgets
                .layers()
                .filter(|(l, _)| only.is_none_or(|id| l.id == id));
            (layers.flat_map(|(_, all)| all))
                .filter(|w| w.enabled && w.interact_rect.is_positive())
                .filter(|w| w.sense.senses_click() || w.sense.senses_drag())
                .filter(|w| screen.contains(w.interact_rect.center()))
                .map(|w| {
                    let label = widgets.info(w.id).and_then(|i| i.label.clone());
                    (w.interact_rect, w.sense, label.unwrap_or_default())
                })
                .filter(|(.., label)| !LEFT_ALONE.iter().any(|n| label.contains(n)))
                .collect()
        });
        let Some((rect, sense, label)) = controls.choose(&mut self.rng).cloned() else {
            return;
        };
        let x = self.rng.gen_range(0.1..0.9);
        let at = Pos2::new(rect.left() + rect.width() * x, rect.center().y);
        let what = self.rng.gen_range(0..12);
        let how = match what {
            0..=2 if sense.senses_drag() => "drag",
            3 => "hover",
            4 => "hold",
            5 => "right click",
            _ => "click",
        };
        self.note(format!("control {how} {label:?} {rect:?}"));
        match how {
            "drag" => {
                let to = Pos2::new(
                    self.rng.gen_range(0. ..screen.width()),
                    self.rng.gen_range(0. ..screen.height()),
                );
                self.drag(at, to);
            }
            "hover" => {
                self.run(vec![egui::Event::PointerMoved(at)]);
                for _ in 0..8 {
                    std::thread::sleep(Duration::from_millis(60));
                    self.run(vec![]);
                }
            }
            "right click" => self.click(at, egui::PointerButton::Secondary, false),
            _ => self.click(at, egui::PointerButton::Primary, how == "hold"),
        }
    }
    /// Some of the images are write-protected, and used as any: nothing can
    /// be written into them, but they are moved and deleted.
    fn step_with_protected_images(&mut self) {
        let v = &self.v;
        if v.busy || v.view_pending || v.tag_saving.is_some() || v.dialog.is_some() {
            return;
        }
        let shown: Vec<_> = v.visible.iter().map(|p| p.to_path_buf()).collect();
        let n = self.rng.gen_range(1..5);
        let some: Vec<_> = shown.choose_multiple(&mut self.rng, n).cloned().collect();
        if some.is_empty() {
            return;
        }
        let what = self.rng.gen_range(0..5);
        let names: Vec<_> = some.iter().map(|p| p.file_name().unwrap()).collect();
        self.note(format!(
            "protected, {what} (mark, off, words, move, delete) {names:?}"
        ));
        for path in &some {
            for path in [path.clone(), metadata::sidecar(path)] {
                // (Not all of them, now and then.)
                if self.rng.gen_ratio(5, 6) {
                    protect(&path, true);
                }
            }
        }
        match what {
            0 => {
                let elite = self.rng.gen();
                self.v.mark_paths(&some, elite, true);
            }
            1 => self.v.remove_marks(&some),
            2 => {
                let words = BTreeSet::from(["sky".to_owned()]);
                let entries = some.iter().map(|p| (p.clone(), words.clone())).collect();
                self.v.queue_tag_job(entries, TagChange::Add, false);
            }
            3 => {
                self.v.grid = true;
                self.v.grid_viewer = None;
                self.v.move_mode = true;
                self.v.tag_mode = false;
                self.v.move_selection = some.into_iter().collect();
                self.v.move_clicked();
                self.run(vec![]);
                self.click_one_of(&["Move"]);
            }
            _ => self.v.delete(some),
        }
        let end = Instant::now() + Duration::from_secs(10);
        self.run(vec![]);
        while (self.v.busy || self.v.tag_saving.is_some()) && Instant::now() < end {
            self.run(vec![]);
            std::thread::sleep(Duration::from_millis(3));
        }
        self.unprotect();
    }
    /// As one would who wants the marks in the images too.
    fn unprotect(&mut self) {
        for path in self.images(self.dir.path(), true) {
            // (Of a BMP, the keyword file is what is written.)
            for path in [metadata::sidecar(&path), path] {
                self.cancelled |= protect(&path, false);
            }
        }
    }
    fn drag(&mut self, from: Pos2, to: Pos2) {
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.run(vec![egui::Event::PointerMoved(from)]);
        self.run(vec![button(from, true)]);
        self.run(vec![egui::Event::PointerMoved(from.lerp(to, 0.5))]);
        self.run(vec![egui::Event::PointerMoved(to)]);
        self.run(vec![button(to, false)]);
    }
    /// Any control of any page of the settings.
    fn step_in_settings(&mut self) {
        if !self.v.settings || self.rng.gen_ratio(1, 12) {
            self.v.settings = true;
            self.v.settings_tab = self.rng.gen_range(0..SETTINGS_PAGES.len());
            self.note(format!("settings: {}", SETTINGS_PAGES[self.v.settings_tab]));
            self.run(vec![]);
            self.run(vec![]);
        }
        match self.rng.gen_range(0..30) {
            20..=29 => self.step_on_a_control(Some("Settings")),
            0..=8 => {
                // Not the window beneath: its texts are clicked elsewhere.
                if let Some((at, text)) = self.texts.choose(&mut self.rng).cloned() {
                    self.note(format!("settings click {text:?}"));
                    self.click(at, egui::PointerButton::Primary, false);
                }
            }
            9..=13 => {
                let at = Pos2::new(
                    self.rng.gen_range(300. ..1100.),
                    self.rng.gen_range(80. ..740.),
                );
                self.note(format!("settings click {at:?}"));
                self.click(at, egui::PointerButton::Primary, false);
            }
            14..=15 => {
                // A slider or a number dragged.
                let from = Pos2::new(
                    self.rng.gen_range(300. ..1100.),
                    self.rng.gen_range(80. ..740.),
                );
                let to = from + Vec2::new(self.rng.gen_range(-300. ..300.), 0.);
                self.note(format!("settings drag {from:?} {to:?}"));
                self.drag(from, to);
            }
            16 => {
                let texts = ["0", "12", "-5", "99999999999", "1e9", "abc", "ä;,", "*", ""];
                let text = texts.choose(&mut self.rng).unwrap().to_string();
                self.note(format!("settings text {text:?}"));
                self.run(vec![egui::Event::Text(text)]);
                self.key(egui::Key::Enter, Default::default());
            }
            17..=18 => {
                let y = self.rng.gen_range(-8. ..8.);
                self.note(format!("settings wheel {y:.0}"));
                self.run(vec![
                    egui::Event::PointerMoved(Pos2::new(700., 400.)),
                    egui::Event::MouseWheel {
                        unit: egui::MouseWheelUnit::Line,
                        delta: Vec2::new(0., y),
                        modifiers: Default::default(),
                    },
                ]);
            }
            _ => {
                let keys = [egui::Key::Tab, egui::Key::Escape, egui::Key::Enter];
                let key = *keys.choose(&mut self.rng).unwrap();
                self.note(format!("settings key {key:?}"));
                self.key(key, Default::default());
            }
        }
    }
    fn step(&mut self) {
        if self.v.dialog.is_some() && self.rng.gen_ratio(9, 10) && self.click_one_of(&ANSWERS) {
            return;
        }
        if self.settings && self.rng.gen_ratio(6, 10) {
            self.step_in_settings();
            return;
        }
        match self.rng.gen_range(0..100) {
            0..=17 if self.v.grid && self.v.grid_viewer.is_none() => {
                for _ in 0..self.rng.gen_range(1..8) {
                    if let Some((tile, path)) = self.v.grid_tiles.choose(&mut self.rng).cloned() {
                        let name = path.file_name().unwrap().to_owned();
                        self.note(format!("tile {name:?}"));
                        self.click(tile.center(), egui::PointerButton::Primary, false);
                    }
                }
                return;
            }
            18..=42 => {
                if self.click_one_of(&WANTED) {
                    return;
                }
            }
            44 if self.rng.gen_ratio(1, 2) => {
                self.screen = *SCREENS.choose(&mut self.rng).unwrap();
                self.scale = [1., 1.25, 1.5, 2.][self.rng.gen_range(0..4)];
                self.note(format!("window {:?} at {}", self.screen, self.scale));
                self.run(vec![]);
                return;
            }
            43..=45 => {
                self.note("Move".into());
                self.v.move_clicked();
                self.run(vec![]);
                return;
            }
            46..=47 => {
                self.note("Move mode".into());
                self.v.toggle_move_mode();
                self.run(vec![]);
                return;
            }
            48..=49 => {
                let paths = self.v.delete_key_targets();
                self.note(format!("Delete {} images", paths.len()));
                self.v.request_delete(paths);
                self.run(vec![]);
                return;
            }
            50 => {
                let to = ["dest", "other", "photos", "photos/sub"][self.rng.gen_range(0..4)];
                self.note(format!("moves go to {to}"));
                self.v.lib.settings.destination = self.dir.path().join(to);
                return;
            }
            51 => {
                self.note("Select all shown".into());
                self.v.select_all_shown();
                self.run(vec![]);
                return;
            }
            52..=57 => {
                let shown: Vec<_> = self.v.visible.iter().map(|p| p.to_path_buf()).collect();
                let n = self.rng.gen_range(1..14);
                let some: Vec<_> = shown.choose_multiple(&mut self.rng, n).cloned().collect();
                let names: Vec<_> = some.iter().map(|p| p.file_name().unwrap()).collect();
                let what = self.rng.gen_range(0..6);
                self.note(format!(
                    "{what} (mark, elite, off, words, no words, move) {names:?}"
                ));
                let words = BTreeSet::from([["sky", "sea", "w1"][self.rng.gen_range(0..3)].into()]);
                if self.v.busy || self.v.view_pending || some.is_empty() {
                    return;
                }
                match what {
                    0 => self.v.mark_paths(&some, false, true),
                    1 => self.v.mark_paths(&some, true, true),
                    2 => self.v.remove_marks(&some),
                    3 => {
                        let entries = some.iter().map(|p| (p.clone(), words.clone())).collect();
                        self.v.queue_tag_job(entries, TagChange::Add, false);
                    }
                    4 => self.v.remove_keywords(some, words),
                    _ => {
                        // Marked, then moved at once.
                        let elite = self.rng.gen();
                        self.v.mark_paths(&some, elite, true);
                        self.v.grid = true;
                        self.v.grid_viewer = None;
                        self.v.move_mode = true;
                        self.v.tag_mode = false;
                        self.v.move_selection = some.into_iter().collect();
                        self.v.move_clicked();
                        self.run(vec![]);
                        self.click_one_of(&["Move"]);
                    }
                }
                self.run(vec![]);
                return;
            }
            58 if self.v.tag_saving.is_some() && self.rng.gen_ratio(1, 3) => {
                self.note("saving cancelled".into());
                self.v.cancel_tag_saving();
                return;
            }
            58 => {
                let pause = !self.v.tag_control.paused.load(Ordering::SeqCst);
                self.note(format!("saving paused: {pause}"));
                self.v.pause_tag_saving(pause);
                return;
            }
            60..=61 => {
                let mut filter = crate::model::Filter::default();
                match self.rng.gen_range(0..6) {
                    0 | 1 => filter.favorite = true,
                    2 => filter.elite = true,
                    3 => {
                        let word = ["sky", "sea", "w1", "w2"][self.rng.gen_range(0..4)];
                        filter.tags.insert(word.into());
                        filter.mode = [FilterMode::All, FilterMode::Any, FilterMode::Exclude]
                            [self.rng.gen_range(0..3)];
                    }
                    _ => {}
                }
                self.note(format!(
                    "filter {:?} {} favorite {} elite {}",
                    filter.tags, filter.mode as u8, filter.favorite, filter.elite
                ));
                self.v.filter = filter;
                self.v.rebuild();
                self.run(vec![]);
                return;
            }
            62 => {
                use crate::sorting::SortKey;
                let key = SortKey::ALL[self.rng.gen_range(0..5)];
                let desc = self.rng.gen();
                self.note(format!("sort {key:?} descending {desc}"));
                self.v.set_sort(key, desc);
                self.run(vec![]);
                return;
            }
            63 => {
                // A backup, or one of them back in use: the marks (in the
                // images too) are those of the backup.
                let kept = std::fs::read_dir(self.dir.path().join("backups"));
                let mut backups: Vec<_> = (kept.into_iter().flatten())
                    .map(|entry| entry.unwrap().path())
                    .collect();
                backups.sort();
                if backups.is_empty() || self.rng.gen() {
                    self.note("backup".into());
                    self.v.backup(None);
                } else if !self.v.busy {
                    let path = backups.choose(&mut self.rng).unwrap().clone();
                    let keep = self.rng.gen();
                    self.v.lib.settings.restore_keeps_marks = keep;
                    let name = path.file_name().unwrap();
                    let readable = self.v.persist_allowed;
                    self.note(format!(
                        "restore {name:?}, marks kept {keep}, library readable {readable}"
                    ));
                    let marks = self.v.lib.photos.iter();
                    let marks =
                        marks.filter_map(|(p, m)| Some((p.clone(), crate::ratings::Mark::of(m)?)));
                    // (None of a library that could not be read: the images
                    // tell theirs again.)
                    let known = self.v.persist_allowed;
                    self.keeps = (keep && known).then(|| marks.collect());
                    self.v.restore_backup(path);
                    if !self.v.busy {
                        self.keeps = None;
                    }
                    // (Also if the program is closed before it tells so.)
                    self.restored |= self.v.busy;
                    if !known {
                        *(self
                            .said
                            .entry("(restored over an unreadable library)".into()))
                        .or_default() += 1;
                    }
                }
                self.run(vec![]);
                return;
            }
            64 => {
                let name = ["one", "two"][self.rng.gen_range(0..2)];
                let save = self.rng.gen();
                self.note(format!("profile {name}, saved {save}"));
                if save {
                    self.v.save_profile(name);
                } else {
                    self.v.apply_profile(name);
                }
                self.run(vec![]);
                return;
            }
            59 => {
                self.note("tags".into());
                self.v.toggle_tags();
                self.run(vec![]);
                return;
            }
            65 => {
                let all = self.v.watched_roots(None);
                if all.is_empty() {
                    return;
                }
                let one = all.choose(&mut self.rng).cloned().into_iter().collect();
                let roots: Vec<_> = if self.rng.gen() { all } else { one };
                self.note(format!("watched folders as one list: {}", roots.len()));
                self.v.open_library(roots, None, false);
                self.run(vec![]);
                return;
            }
            66 => {
                let force = self.rng.gen();
                self.note(format!("listed again, index rebuilt: {force}"));
                if force {
                    self.failed = self.rebuild().err();
                } else {
                    self.v.dialog = Some(Dialog::Rescan);
                    self.run(vec![]);
                    self.run(vec![]);
                    self.click_one_of(&["Rescan"]);
                }
                return;
            }
            67..=76 => {
                self.step_on_a_control(None);
                return;
            }
            77..=78 => {
                self.step_with_protected_images();
                return;
            }
            _ => {}
        }
        let what = self.rng.gen_range(0..100);
        match what {
            0..=34 => {
                let texts: Vec<_> = (self.texts.iter())
                    .filter(|(_, t)| !t.is_empty() && !LEFT_ALONE.iter().any(|n| t.contains(n)))
                    .cloned()
                    .collect();
                if let Some((at, text)) = texts.choose(&mut self.rng) {
                    let button = if self.rng.gen_ratio(1, 12) {
                        egui::PointerButton::Secondary
                    } else {
                        egui::PointerButton::Primary
                    };
                    let hold = self.rng.gen_ratio(1, 25);
                    self.note(format!("click {text:?} {button:?} hold {hold}"));
                    self.click(*at, button, hold);
                }
            }
            35..=54 => {
                // The bar at the bottom.
                let at = Pos2::new(self.rng.gen_range(20. ..1260.), 780.);
                let hold = self.rng.gen_ratio(1, 25);
                self.note(format!("bar {:.0} hold {hold}", at.x));
                self.click(at, egui::PointerButton::Primary, hold);
            }
            55..=69 => {
                let at = Pos2::new(
                    self.rng.gen_range(60. ..1220.),
                    self.rng.gen_range(60. ..720.),
                );
                self.note(format!("click {at:?}"));
                self.click(at, egui::PointerButton::Primary, false);
            }
            70..=79 => {
                use egui::Key;
                let keys = [
                    Key::ArrowRight,
                    Key::ArrowLeft,
                    Key::G,
                    Key::T,
                    Key::I,
                    Key::Tab,
                    Key::Delete,
                    Key::Escape,
                    Key::Escape,
                    Key::F11,
                    Key::Space,
                ];
                let key = *keys.choose(&mut self.rng).unwrap();
                self.note(format!("key {key:?}"));
                self.key(key, Default::default());
            }
            80..=81 => {
                self.note("Ctrl+Z".into());
                self.key(egui::Key::Z, egui::Modifiers::COMMAND);
            }
            82..=85 => {
                let y = if self.rng.gen() { -1. } else { 1. };
                self.note(format!("wheel {y}"));
                self.run(vec![egui::Event::MouseWheel {
                    unit: egui::MouseWheelUnit::Line,
                    delta: Vec2::new(0., y),
                    modifiers: Default::default(),
                }]);
            }
            86..=88 if self.rng.gen_ratio(1, 3) => {
                // Made again under its name, by an image generator say.
                // (A marked image of a folder not open is not looked at: the
                // mark would go with the new image when it is moved, N49.)
                let path = (self.some_image())
                    .filter(|p| self.v.files.contains(p) || self.v.lib.mark(p).is_none());
                if let Some(path) = path.filter(|_| !self.v.busy && self.v.move_control.is_none()) {
                    if let Some(id) = self.id(&path) {
                        let new = self.made.len() as u32 + 1;
                        self.note(format!("replaced {id} by {new} {}", path.display()));
                        self.made.insert(id, false);
                        self.replacing.insert(new);
                        self.unprotect();
                        self.make_at(new, &path);
                        // Noticed before anything more is done with it: moved
                        // at once, the mark would go with the new image.
                        let end = Instant::now() + Duration::from_millis(1500);
                        while Instant::now() < end
                            && self.v.files.contains(&path)
                            && self.v.lib.mark(&path).is_some()
                        {
                            self.run(vec![]);
                            std::thread::sleep(Duration::from_millis(5));
                        }
                    }
                }
            }
            86..=88 => {
                let folder = ["photos", "other", "photos/sub"][self.rng.gen_range(0..3)];
                self.note(format!("new image in {folder}: {}", self.made.len() + 1));
                self.slowly = self.rng.gen();
                self.make(folder);
            }
            89 => {
                if let Some(path) = self.some_image() {
                    if let Some(id) = self.id(&path) {
                        self.note(format!("deleted from outside {}", path.display()));
                        // (One deleted between the last look at it and its new
                        // file being put in place comes back: a moment that is
                        // longer on Windows.)
                        let written = cfg!(windows)
                            && (self.v.mark_pending.contains_key(&path)
                                || self.v.tag_pending.contains_key(&path));
                        if std::fs::remove_file(&path).is_ok() {
                            let _ = std::fs::remove_file(metadata::sidecar(&path));
                            self.made.insert(id, false);
                            if self.v.move_control.is_some() || written {
                                self.either.insert(id);
                            }
                        }
                    }
                }
            }
            90 => {
                if let Some(path) = self.some_image() {
                    let name = path.file_name().unwrap().to_string_lossy().into_owned();
                    // On Windows, another letter case is the same file.
                    let to = path.with_file_name(match self.rng.gen_range(0..4) {
                        0 => name.to_uppercase(),
                        1 => name.to_lowercase(),
                        _ => format!("r{name}"),
                    });
                    self.note(format!(
                        "renamed from outside {} to {:?}",
                        path.display(),
                        to.file_name().unwrap()
                    ));
                    let (a, b) = (metadata::sidecar(&path), metadata::sidecar(&to));
                    // (A move under way can have taken it meanwhile.)
                    if std::fs::rename(&path, &to).is_ok() {
                        let _ = std::fs::rename(a, b);
                        if self.v.move_control.is_some() {
                            self.twice.extend(self.id(&to));
                        }
                    }
                }
            }
            91 => {
                let words = BTreeSet::from([format!("w{}", self.rng.gen_range(0..5))]);
                if let Some(path) = self.some_image() {
                    self.note(format!(
                        "keywords from outside {} {words:?}",
                        path.display()
                    ));
                    // (Not at the very moment when it is being moved.)
                    let _turn = metadata::turn(&path);
                    let _ = metadata::write(&path, &words);
                }
            }
            92 => {
                let mark =
                    [None, Some(Mark::Favorite), Some(Mark::Elite)][self.rng.gen_range(0..3)];
                if let Some(path) = self.some_image() {
                    self.note(format!("mark from outside {} {mark:?}", path.display()));
                    let _turn = metadata::turn(&path);
                    let _ = metadata::write_mark(&path, mark);
                }
            }
            93..=94 => {
                let folder = ["photos", "other", "dest", "photos/sub"][self.rng.gen_range(0..4)];
                let path = self.dir.path().join(folder);
                match self.some_image().filter(|_| self.rng.gen_ratio(1, 4)) {
                    Some(image) => {
                        // Now and then one just copied to a folder that is
                        // not open.
                        let image = if self.rng.gen() {
                            let new = self.made.len() as u32 + 1;
                            let to = path.join(format!("new {new}.png"));
                            self.make_at(new, &to);
                            to
                        } else {
                            image
                        };
                        self.note(format!("dropped on the window: {}", image.display()));
                        let free = !self.v.busy && self.v.dialog.is_none();
                        self.v.slideshow = false;
                        self.dropped = Some(image.clone());
                        self.run(vec![]);
                        if free && !self.v.busy {
                            self.failed = self.is_shown(&image, "dropped on the window").err();
                        }
                    }
                    None => {
                        self.note(format!("open {folder}"));
                        self.v.open(path);
                    }
                }
            }
            _ => {
                let n = self.rng.gen_range(1..12);
                self.note(format!("{n} frames"));
                for _ in 0..n {
                    std::thread::sleep(Duration::from_millis(4));
                    self.run(vec![]);
                }
            }
        }
    }
    fn id(&self, path: &Path) -> Option<u32> {
        // By its content: a name taken in the Recycle Bin gets a number added.
        let data = std::fs::read(path).ok()?;
        let told = data.windows(BROKEN.len() + 4).rev();
        if let Some(id) = told.into_iter().find_map(|w| w.strip_prefix(BROKEN)) {
            return Some(u32::from_le_bytes(id.try_into().unwrap()));
        }
        let pixel = image::load_from_memory(&data).ok()?.to_rgb8();
        let pixel = pixel.get_pixel(0, 0);
        // (A JPEG's colours are nearly the ones saved.)
        let same = |id: &&u32| (0..3).all(|i| colour(**id)[i].abs_diff(pixel[i]) <= 2);
        self.made.keys().find(same).copied()
    }
    /// The index rebuilt: what is open stays open, at its image.
    fn rebuild(&mut self) -> Result<(), String> {
        let v = &mut self.v;
        if v.busy || v.pending_open.is_some() || v.view_pending || v.loading {
            return Ok(());
        }
        // (With the setting changed since, the folder opens another way.)
        if v.library.is_none() && v.folder_deep != v.lib.settings.recursive {
            return Ok(());
        }
        let open = |v: &Viewer| (v.folder.clone(), v.library.clone());
        let (before, image) = (open(v), v.current.clone());
        v.slideshow = false;
        v.rebuild_index();
        let end = Instant::now() + Duration::from_secs(25);
        while self.v.pending_open.is_some() || self.v.view_pending || self.v.loading {
            self.run(vec![]);
            std::thread::sleep(Duration::from_millis(3));
            if Instant::now() > end {
                return Err("the index rebuilt: the folder never read".into());
            }
        }
        let v = &self.v;
        let there = image.as_ref().is_some_and(|p| p.is_file());
        if open(v) != before || (there && v.current != image) {
            return Err(format!(
                "the index rebuilt: open was {before:?} at {image:?}, is {:?} at {:?}",
                open(v),
                v.current
            ));
        }
        *self.said.entry("(index rebuilt)".into()).or_default() += 1;
        Ok(())
    }
    /// An image was opened by itself: once its folder is read, it is the one
    /// shown, in the single view.
    fn is_shown(&mut self, image: &Path, how: &str) -> Result<(), String> {
        let end = Instant::now() + Duration::from_secs(25);
        let mut quiet = 0;
        while quiet < 5 {
            self.run(vec![]);
            std::thread::sleep(Duration::from_millis(3));
            let v = &self.v;
            // (Its folder can go meanwhile, or the image itself.)
            if !image.is_file() || v.dialog.is_some() {
                return Ok(());
            }
            let there = !v.files.is_empty() && v.pending_open.is_none() && !v.view_pending;
            // From the first list on screen on, not only once all is read.
            if there && v.current.as_deref() != Some(image) {
                return Err(format!(
                    "{image:?} was {how}, shown is {:?} (list of {}, loading {})",
                    v.current,
                    v.files.len(),
                    v.loading
                ));
            }
            quiet = if there && !v.loading { quiet + 1 } else { 0 };
            if Instant::now() > end {
                return Err(format!("{image:?} was {how}, and its folder never read"));
            }
        }
        if self.v.grid {
            return Err(format!("{image:?} was {how}, and the grid is open"));
        }
        *self.said.entry(format!("({how})")).or_default() += 1;
        Ok(())
    }
    /// Lets everything under way end, then compares with the disk.
    fn check(&mut self) -> Result<(), String> {
        if let Some(failed) = self.failed.take() {
            return Err(failed);
        }
        self.make_room();
        self.unprotect();
        let began = Instant::now();
        let end = began + Duration::from_secs(25);
        // A notice of a change can take its time: tried until it holds.
        let mut last = String::new();
        let mut looked = 0;
        let (mut quiet, mut stopped, mut frames) = (0, 0, 0);
        while Instant::now() < end {
            self.v.dialog = None;
            self.v.slideshow = false;
            if let Some(control) = &self.v.move_control {
                if control.paused.swap(false, Ordering::SeqCst) {
                    *self.said.entry("(a move was paused)".into()).or_default() += 1;
                }
            }
            if self.v.tag_control.paused.load(Ordering::SeqCst) {
                self.v.pause_tag_saving(false);
            }
            self.run(vec![]);
            frames += 1;
            std::thread::sleep(Duration::from_millis(5));
            let v = &self.v;
            let still = v.tag_saving.is_none()
                && v.pending_open.is_none()
                && v.index_progress.is_none()
                // (A folder whose path was damaged is not there.)
                && (v.last_index.is_some_and(|p| !p.stopped())
                    || v.folder.as_ref().is_some_and(|f| !f.exists()))
                && !v.view_pending
                // (Not looked at while the library cannot be saved.)
                && !(v.identity_pending && v.persist_allowed)
                && !v.loading
                && !v.busy;
            quiet = if still { quiet + 1 } else { 0 };
            let unread = v.last_index.is_none_or(|p| p.stopped());
            if quiet == 0 && unread && v.index_progress.is_none() && !v.loading {
                // "Stop indexing" was clicked.
                stopped += 1;
                if stopped == 100 {
                    *self.said.entry("(reading was stopped)".into()).or_default() += 1;
                    self.v.relist();
                }
            }
            let saves = self.v.lib.settings.marks_in_images;
            if quiet >= 20 && saves && std::mem::take(&mut self.cancelled) {
                // As "Save the marks made so far" does.
                let paths = self.v.lib.marks_not_in_images();
                self.v.save_marks(&paths);
                quiet = 0;
            }
            if quiet >= 20 && saves && self.restored {
                let mut paths = self.v.lib.marks_not_in_images();
                let taken = |id: u32| self.replacing.contains(&id) && !is_broken(id);
                paths.retain(|p| self.id(p).is_some_and(taken));
                if !paths.is_empty() {
                    self.v.save_marks(&paths);
                    quiet = 0;
                }
            }
            if quiet >= 20 {
                looked += 1;
                match self.compare() {
                    Ok(()) => return Ok(()),
                    Err(e) => {
                        let at = began.elapsed().as_secs_f32();
                        last = format!("{e} (look {looked}, after {at:.1} s)");
                    }
                }
                quiet = 0;
                std::thread::sleep(Duration::from_millis(100));
            }
        }
        if last.is_empty() {
            let v = &self.v;
            last = format!(
                "not settled in {frames} frames: saving {:?} opening {:?} index {:?} last {} view {} (dirty {} built {} room {} library {}) identity {} loading {} busy {} {}",
                v.tag_saving, v.pending_open, v.index_progress, v.last_index.is_some(),
                v.view_pending, v.view_dirty, v.view_build.is_some(), v.retire.available(),
                v.pending_library.is_some(), v.identity_pending, v.loading, v.busy, v.busy_what
            );
        }
        Err(last)
    }
    /// The single view and every tile show what their files have now.
    fn pictures_are_of_their_files(&mut self) -> Result<(), String> {
        let v = &self.v;
        // (An image opened from the grid is a single view over it.)
        let tiles = v.grid && v.grid_viewer.is_none();
        let shown: Vec<_> = if tiles {
            v.grid_tiles.clone()
        } else {
            (v.image_rect.zip(v.current.clone())).into_iter().collect()
        };
        let mut looked = 0;
        for (place, path) in shown {
            let Some(id) = self.id(&path) else {
                continue;
            };
            let there: Vec<_> = (self.pictures.iter())
                // (An image filling the window goes over its edges.)
                .filter(|(r, _)| !tiles || place.expand(1.).contains_rect(*r))
                .filter(|(r, _)| r.intersect(place).area() > place.area() / 9.)
                .filter_map(|(_, texture)| self.pixels.get(texture))
                .collect();
            if is_broken(id) {
                // Some of it, or a word of why not.
                let key = self.v.images.key(path.clone(), tiles);
                if there.is_empty() && self.v.images.failure(&key).is_none() {
                    return Err(format!("nothing is told of the damaged {path:?}"));
                }
                continue;
            }
            let wanted = colour(id);
            let alike = |pixel: &[u8; 3], colour: image::Rgb<u8>| {
                (0..3).all(|i| pixel[i].abs_diff(colour[i]) <= 6)
            };
            if !there.iter().any(|p| alike(p, wanted)) {
                let other = |p: &&[u8; 3]| (0..200).any(|i| alike(p, colour(i)));
                if self.spoiled && !there.is_empty() && !there.iter().any(other) {
                    continue;
                }
                let v = &self.v;
                let key = v.images.key(path.clone(), tiles);
                let kept = (v.grid_ghosts.as_ref())
                    .map(|g| (g.page.len(), g.deleted.len(), g.waiting, g.start));
                // Whatever is drawn there, the test's own look at it aside.
                let drawn: Vec<_> = (self.pictures.iter())
                    .filter(|(r, _)| r.intersects(place))
                    .map(|(r, texture)| (*r, *texture, self.pixels.get(texture)))
                    .collect();
                let near = |(at, _): &&(Pos2, String)| place.contains(*at);
                let texts: Vec<_> = (self.texts.iter()).filter(near).map(|t| &t.1).collect();
                return Err(format!(
                    "{path:?} is image {id} {wanted:?}, on screen {there:?} (tiles {tiles}, {}, failed {:?}, listed at {:?}, page kept {kept:?}, tile {place:?}, drawn {drawn:?}, texts {texts:?})",
                    v.images.describe(&key),
                    v.images.failure(&key),
                    v.visible.position_of_path(&path),
                ));
            }
            looked += 1;
        }
        let what = if tiles { "tiles" } else { "single view" };
        *self
            .said
            .entry(format!("(pictures right: {what})"))
            .or_default() += looked;
        Ok(())
    }
    fn compare(&mut self) -> Result<(), String> {
        let v = &self.v;
        let open = match (&v.library, &v.folder) {
            (Some(roots), _) => roots.clone(),
            (None, Some(folder)) => vec![(folder.clone(), v.folder_deep)],
            _ => return Err("nothing is open".into()),
        };
        let there: BTreeSet<_> = (open.iter())
            .flat_map(|(folder, deep)| self.images(folder, *deep))
            .collect();
        let listed: BTreeSet<_> = v.files.iter().map(|p| p.to_path_buf()).collect();
        let differ: Vec<_> = there.symmetric_difference(&listed).collect();
        if !differ.is_empty() || listed.len() != v.files.len() {
            return Err(format!(
                "the list of {open:?} (with subfolders or not) differs from the folder, listed {} of {}: {differ:?}",
                v.files.len(),
                there.len()
            ));
        }
        let kept = Default::default();
        for path in &there {
            let Ok(now) = metadata::read_all(path) else {
                continue;
            };
            let meta = v.lib.photos.get(path).unwrap_or(&kept);
            if !(meta.tags.iter()).eq(now.tags.iter()) {
                let shown: Vec<_> = meta.tags.iter().collect();
                return Err(format!(
                    "keywords of {path:?}: {shown:?}, in the file {:?}",
                    now.tags
                ));
            }
            let mark = now.rating.and_then(Mark::from_rating);
            if self.rotted && v.lib.mark(path) != mark && v.lib.ratings.get(path) == mark {
                let text = "(a mark changed on the damaged disk)".into();
                *self.said.entry(text).or_default() += 1;
                continue;
            }
            // (A damaged one may take no marks: they are in the library.)
            let refused = v.lib.mark(path) != mark && self.id(path).is_some_and(is_broken);
            if v.lib.mark(path) != mark && v.lib.settings.marks_in_images && !refused {
                return Err(format!(
                    "mark of {path:?}: {:?}, in the file {:?} (known there {:?}, waiting {:?}, image {:?}, in another's place {:?}, restored {})",
                    v.lib.mark(path),
                    now.rating,
                    v.lib.ratings.get(path),
                    v.mark_pending.get(path),
                    self.id(path),
                    self.replacing,
                    self.restored,
                ));
            }
            if meta.elite && !meta.favorite {
                return Err(format!("{path:?} is Elite but no Favorite"));
            }
        }
        // An image is marked at its own place only, not where it once was:
        // that mark would come back later. (Put right once the library can
        // be saved: a damaged one waits for its restoring.)
        let mut at = std::collections::BTreeMap::<&String, &PathBuf>::new();
        for (path, meta) in v.lib.photos.iter() {
            let own = v.persist_allowed && !self.shared;
            let Some(id) = (meta.identity.as_ref()).filter(|_| meta.favorite && own) else {
                continue;
            };
            if let Some(other) = at.insert(id, path) {
                if there.contains(path) || there.contains(other) {
                    let seen = v.identity_snapshot.as_ref().map(|s| {
                        let at = |p| s.paths.get(p).map(|o| o.identity.as_ref() == Some(id));
                        let serial = v.folders.identity_serial();
                        (at(path), at(other), s.serial, serial)
                    });
                    return Err(format!(
                        "{path:?} is marked at {other:?} too (record {:?}, seen there and there {seen:?}, inflight {}, told {:?})",
                        v.lib.tracked_marks.get(id),
                        v.identity_inflight,
                        self.said.keys().filter(|s| s.contains("dentity")).collect::<Vec<_>>(),
                    ));
                }
            }
        }
        // The images shown: those the filter lets through, in the list's
        // order (the single view's Random and Shuffle go through them).
        let shown = v.visible.all();
        let through: Vec<_> = (v.files.iter())
            .filter(|p| v.filter.matches(v.lib.photos.get(*p).unwrap_or(&kept)))
            .map(|p| p.to_path_buf())
            .collect();
        if !(v.filter.marked || v.filter.chosen || v.filter.trash) && shown != through {
            return Err(format!(
                "shown {} of {} the filter lets through (another order: {})",
                shown.len(),
                through.len(),
                shown.iter().collect::<BTreeSet<_>>() == through.iter().collect()
            ));
        }
        let (key, desc) = (v.lib.settings.sort_key, v.lib.settings.sort_descending);
        if !key.needs_metadata() && !crate::sorting::is_sorted(&v.files, key, desc) {
            return Err(format!("not in order by {key:?}, descending {desc}"));
        }
        if v.sorting {
            return Err("the list is still being sorted".into());
        }
        // By date or size: the files not touched since it was sorted.
        #[cfg(unix)]
        if key.needs_metadata() {
            use std::os::unix::fs::MetadataExt;
            let since = self.sorted.1 - Duration::from_millis(20);
            let since = since.duration_since(SystemTime::UNIX_EPOCH).unwrap();
            let untouched = |p: &&PathBuf| {
                std::fs::metadata(p)
                    .is_ok_and(|m| Duration::new(m.ctime() as u64, m.ctime_nsec() as u32) < since)
            };
            let listed: Vec<PathBuf> = v.files.iter().filter(untouched).cloned().collect();
            let mut right = listed.clone();
            crate::sorting::sort(&mut right, key, desc);
            if listed != right {
                return Err(format!(
                    "not in order by {key:?}, descending {desc}: {listed:?}"
                ));
            }
        }
        for (name, selection) in [
            ("trash", &v.delete_selection),
            ("tags", &v.tag_selection),
            ("move", &v.move_selection),
        ] {
            if let Some(p) = selection.iter().find(|p| !there.contains(*p)) {
                return Err(format!("{name} selection holds {p:?}, not in the folder"));
            }
        }
        if v.tag_mode && v.move_mode {
            return Err("tag mode and move mode at once".into());
        }
        if let Some(p) = v.current.as_ref().filter(|p| !there.contains(*p)) {
            return Err(format!("the image shown is not in the folder: {p:?}"));
        }
        if v.current.is_none() && !v.visible.is_empty() {
            return Err("no image is shown though there are some".into());
        }
        if let Some(p) = (v.current.as_ref()).filter(|p| v.visible.position_of_path(p).is_none()) {
            return Err(format!("the image shown is not let through: {p:?}"));
        }
        // The page in the grid: images there are, each once, and a page's
        // worth of them (the last one can be shorter).
        if v.grid && !v.visible.is_empty() {
            let page = self.v.page_paths().0;
            let shown = self.v.tiles_shown();
            let v = &self.v;
            // What Select all (view) takes is what the tiles show.
            let drawn = |p: &PathBuf| v.grid_tiles.iter().any(|(_, t)| t == p);
            if v.grid_viewer.is_none() && !shown.iter().all(drawn) {
                return Err(format!("the page's {shown:?} on screen {:?}", v.grid_tiles));
            }
            let once: BTreeSet<_> = page.iter().collect();
            if once.len() != page.len() || page.iter().any(|p| !p.is_file()) {
                return Err(format!("the page: {page:?}"));
            }
            if page.is_empty() {
                return Err(format!(
                    "an empty page: start {} count {} of {}",
                    v.grid_start,
                    v.grid_count(),
                    v.visible.len()
                ));
            }
        }
        let v = &self.v;
        let how = format!(
            "(checked: watched {}, as one list {}, filter {}, {:?}, grid {}, pages {:?})",
            v.watch.handle.is_some(),
            v.library.as_ref().map_or(0, Vec::len),
            v.filter.active(),
            v.lib.settings.sort_key,
            v.grid,
            v.lib.settings.grid_page_order
        );
        *self.said.entry(how).or_default() += 1;
        self.pictures_are_of_their_files()?;
        // No image is lost (the Recycle Bin has some), and none is there twice.
        let mut seen = std::collections::BTreeMap::<u32, Vec<PathBuf>>::new();
        let places = self.images(self.dir.path(), true).into_iter();
        // (Windows has a Recycle Bin for the whole drive.)
        #[cfg(windows)]
        let places =
            places.chain(crate::operations::binned_from(self.dir.path()).filter(|p| image_name(p)));
        for path in places {
            if path.starts_with(self.dir.path().join("data")) {
                continue;
            }
            match self.id(&path) {
                Some(id) => seen.entry(id).or_default().push(path),
                None => return Err(format!("{path:?} is no image made here")),
            }
        }
        for (id, kept) in &self.made {
            let places = seen.get(id).map_or(0, Vec::len);
            let known = (places == 1 && self.either.contains(id))
                || (places == 2 && self.twice.contains(id));
            if places != usize::from(*kept) && !known {
                return Err(format!(
                    "image {id} is in {places} places: {:?}",
                    seen.get(id)
                ));
            }
        }
        Ok(())
    }
}
/// Write-protected or not any more; false when it was so already.
#[allow(clippy::permissions_set_readonly_false)]
fn protect(path: &Path, on: bool) -> bool {
    let Ok(now) = std::fs::metadata(path) else {
        return false;
    };
    let mut access = now.permissions();
    if access.readonly() == on {
        return false;
    }
    access.set_readonly(on);
    std::fs::set_permissions(path, access).is_ok()
}
fn marks_of(lib: &Library) -> std::collections::BTreeMap<String, bool> {
    let marks = lib.photos.iter().filter(|(_, m)| m.favorite || m.elite);
    marks
        .map(|(p, m)| (p.display().to_string(), m.elite))
        .collect()
}
/// `NOIRVIEW_FUZZ_MANY`: so many small images more in the folder, to see with
/// `NOIRVIEW_FUZZ_FRAME` what takes long in a large one.
fn many() -> Option<usize> {
    std::env::var("NOIRVIEW_FUZZ_MANY").ok()?.parse().ok()
}
fn use_at_random(settings: bool, damage: bool) {
    let end = Instant::now() + crate::fuzz::seconds();
    let first = crate::fuzz::seed();
    let mut round = 0;
    let standard = serde_json::to_value(crate::model::Settings::default()).unwrap();
    let mut set = std::collections::BTreeMap::<String, BTreeSet<String>>::new();
    let mut errors = std::collections::BTreeMap::<String, usize>::new();
    let mut said = std::collections::BTreeMap::<String, usize>::new();
    // `NOIRVIEW_FUZZ_OLDER`: a folder of what an earlier version left with
    // `NOIRVIEW_FUZZ_KEEP`; each is opened and used.
    let folder = |name: &str| std::env::var_os(name).map(PathBuf::from);
    let (older, keep) = (folder("NOIRVIEW_FUZZ_OLDER"), folder("NOIRVIEW_FUZZ_KEEP"));
    let mut older = older.map(|folder| std::fs::read_dir(folder).unwrap());
    while Instant::now() < end {
        let kept: Option<serde_json::Value> = match &mut older {
            None => None,
            Some(files) => match files.next() {
                Some(file) => {
                    let file = std::fs::read(file.unwrap().path()).unwrap();
                    Some(serde_json::from_slice(&file).unwrap())
                }
                None => break,
            },
        };
        let seed = match &kept {
            Some(kept) => kept["seed"].as_u64().unwrap(),
            None => first.wrapping_add(round),
        };
        round += 1;
        // Files are told of at once, or (every second seed) in a later frame.
        let quick = Duration::from_millis(if seed % 2 == 0 { 30 } else { 0 });
        crate::later::QUICK.set(quick);
        let mut w = World::begun(seed, settings, kept.as_ref());
        w.damage = damage;
        if let Some(kept) = &kept {
            if let Err(error) = w.is_as_kept(kept) {
                panic!("seed {seed}, of an earlier version: {error}");
            }
        }
        if settings && w.rng.gen_ratio(2, 3) {
            while w.v.startup.is_some() || w.v.pending_open.is_some() {
                assert!(w.began.elapsed() < Duration::from_secs(60), "{seed}");
                w.run(vec![]);
            }
            w.turn_settings_about();
        }
        let mut steps = 0;
        while Instant::now() < end && steps < 600 {
            if w.ballast.is_some() && w.rng.gen_bool(0.5) {
                w.fill_the_disk();
            }
            for _ in 0..w.rng.gen_range(5..40) {
                w.step();
                steps += 1;
            }
            // The settings are saved and read back as they are.
            let now = serde_json::to_value(&w.v.lib.settings).unwrap();
            let read: crate::model::Settings = serde_json::from_value(now.clone()).unwrap();
            assert_eq!(serde_json::to_value(&read).unwrap(), now, "seed {seed}");
            for (name, value) in now.as_object().unwrap() {
                if standard.get(name) != Some(value) {
                    let values = set.entry(name.clone()).or_default();
                    values.insert(value.to_string().chars().take(40).collect::<String>());
                }
            }
            let ended = if many().is_some() {
                // (The frames are what is looked at.)
                w.failed.take().map_or(Ok(()), Err)
            } else if w.rng.gen_ratio(if damage { 3 } else { 1 }, 4) {
                w.restart().and_then(|()| w.check())
            } else {
                w.check()
            };
            if let Err(error) = ended {
                // All that touched the image named, and the last steps.
                let name = error
                    .replace("\\\\", "/")
                    .split(['"', '\\'])
                    .find(|p| p.contains('/'))
                    .and_then(|p| p.rsplit('/').next().map(str::to_owned));
                let lines = std::env::var("NOIRVIEW_FUZZ_LINES")
                    .ok()
                    .and_then(|n| n.parse().ok())
                    .unwrap_or(400);
                let last = w.log.len().saturating_sub(lines);
                let (mut step, mut told) = (0, 0);
                for (n, line) in w.log.iter().enumerate() {
                    if !line.starts_with("    ") {
                        step = n;
                    }
                    if n >= last || name.as_ref().is_some_and(|name| line.contains(name)) {
                        // With the steps that led to it.
                        let from = step.saturating_sub(4).max(told);
                        for (before, line) in w.log.iter().enumerate().take(n).skip(from) {
                            if !line.starts_with("    ") {
                                println!("  {before} {line}");
                            }
                        }
                        println!("  {n} {line}");
                        told = n + 1;
                    }
                }
                panic!("seed {seed}, after {steps} steps: {error}");
            }
        }
        for (error, n) in std::mem::take(&mut w.errors) {
            *errors.entry(error).or_default() += n;
        }
        for (text, n) in std::mem::take(&mut w.said) {
            *said.entry(text).or_default() += n;
        }
        println!("seed {seed}: {steps} steps ok");
        if let Some(keep) = &keep {
            w.kept(seed, keep);
        }
    }
    if settings {
        println!(
            "{} of {} settings changed",
            set.len(),
            standard.as_object().unwrap().len()
        );
        for (name, values) in set {
            println!("set {name}: {values:?}");
        }
    }
    for (text, n) in said {
        println!("{n:5} {text}");
    }
    for (error, n) in errors {
        println!("said {n} times: {}", error.replace('\n', " | "));
    }
}
#[test]
#[ignore = "random use, by hand"]
fn random_use_of_the_settings_breaks_nothing() {
    use_at_random(true, false);
}
#[test]
#[ignore = "random use, by hand"]
fn random_use_keeps_images_marks_and_keywords() {
    use_at_random(false, false);
}
#[test]
#[ignore = "random use, by hand"]
fn damage_to_its_own_files_breaks_no_image() {
    use_at_random(false, true);
}
/// How long the window stops when all the images of a large folder are
/// marked, tagged, deleted, restored and moved (`NOIRVIEW_FUZZ_MANY`).
#[test]
#[ignore = "a measurement"]
fn everything_done_to_all_the_images_of_a_large_folder() {
    let mut w = World::new(7, false);
    let photos = w.dir.path().join("photos");
    let stage = |w: &mut World, name: &str, act: &dyn Fn(&mut World)| {
        w.took.clear();
        w.note(name.into());
        let began = Instant::now();
        act(w);
        let acted = began.elapsed().as_millis();
        let (mut quiet, end) = (0, Instant::now() + Duration::from_secs(600));
        while quiet < 10 {
            assert!(Instant::now() < end, "{name}: never ready");
            w.run(vec![]);
            std::thread::sleep(Duration::from_millis(4));
            let v = &w.v;
            let still = v.tag_saving.is_none()
                && v.pending_open.is_none()
                && !(v.view_pending || v.loading || v.busy || v.sorting || v.identity_pending)
                && v.index_progress.is_none();
            quiet = if still { quiet + 1 } else { 0 };
        }
        let mut took = std::mem::take(&mut w.took);
        took.sort_unstable();
        let last = took.iter().rev().take(6).collect::<Vec<_>>();
        println!(
            "{name}: {} ms, the call {acted} ms, {} frames, the longest {last:?} ms; {:?}",
            began.elapsed().as_millis(),
            took.len(),
            w.v.dialog.is_some()
        );
    };
    stage(&mut w, "open", &|w| w.v.open(photos.clone()));
    stage(&mut w, "grid", &|w| w.v.grid = true);
    let all = |w: &World| w.v.visible.all();
    println!("{} images", all(&w).len());
    stage(&mut w, "favorite", &|w| {
        w.v.mark_paths(&all(w), false, true)
    });
    stage(&mut w, "elite", &|w| w.v.mark_paths(&all(w), true, true));
    stage(&mut w, "marks off", &|w| w.v.remove_marks(&all(w)));
    let words = BTreeSet::from(["sky".to_owned()]);
    stage(&mut w, "a keyword", &|w| {
        let entries = all(w).into_iter().map(|p| (p, words.clone())).collect();
        w.v.queue_tag_job(entries, TagChange::Add, false);
    });
    stage(&mut w, "filter", &|w| {
        w.v.filter.tags.insert("sky".into());
        w.v.rebuild();
    });
    stage(&mut w, "no filter", &|w| {
        w.v.filter = Default::default();
        w.v.rebuild();
    });
    stage(&mut w, "keywords off", &|w| {
        w.v.remove_keywords(all(w), BTreeSet::new())
    });
    w.v.lib.settings.confirm_delete = true;
    stage(&mut w, "delete?", &|w| w.v.request_delete(all(w)));
    w.v.dialog = None;
    let half = all(&w).len() / 2;
    stage(&mut w, "delete half", &|w| {
        w.v.delete(all(w)[..half].to_vec())
    });
    stage(&mut w, "restore", &|w| w.v.restore_deleted());
    w.v.lib.settings.move_keep_names = true;
    stage(&mut w, "move?", &|w| {
        w.v.move_mode = true;
        w.v.move_selection = all(w).into_iter().collect();
        w.v.move_clicked();
    });
    stage(&mut w, "move", &|w| {
        let button = w.texts.iter().rfind(|(_, t)| t == "Move images").unwrap().0;
        w.click(button, egui::PointerButton::Primary, false);
    });
    println!("{} images left", all(&w).len());
    stage(&mut w, "move back", &|w| {
        let records = crate::move_history::read(&w.dir.path().join("data"));
        let last = records.into_iter().max_by_key(|r| r.at).unwrap();
        w.v.undo_moves(last.at, last.items);
    });
    println!("{} images", all(&w).len());
}
/// Renamed and marked by other programs while another folder is open, then
/// found while NoirView is closed and started again at any moment.
#[test]
#[ignore = "by hand, for as long as wanted"]
fn marks_changed_elsewhere_after_a_rename_hold() {
    let end = Instant::now() + crate::fuzz::seconds();
    let first = crate::fuzz::seed();
    let mut round = 0;
    while Instant::now() < end {
        let seed = first.wrapping_add(round);
        round += 1;
        let mut w = World::new(seed, false);
        let photos = w.dir.path().join("photos");
        w.v.open(photos.clone());
        let mut result = w.check();
        // (Those that take a mark.)
        let mut images = w.images(&photos, false);
        images.retain(|p| !w.id(p).is_some_and(is_broken));
        for path in &images {
            w.v.set_marks(path, true, true);
        }
        // Closed at once, some of the time.
        result = result.and_then(|()| if w.rng.gen() { w.check() } else { w.restart() });
        w.v.open(w.dir.path().join("other"));
        for _ in 0..w.rng.gen_range(0..30) {
            w.run(vec![]);
            std::thread::sleep(Duration::from_millis(3));
        }
        for path in &images {
            let to =
                path.with_file_name(format!("r{}", path.file_name().unwrap().to_string_lossy()));
            let (a, b) = (metadata::sidecar(path), metadata::sidecar(&to));
            patiently(|| std::fs::rename(path, &to));
            let _ = std::fs::rename(a, b);
            let mark = [None, Some(Mark::Favorite)][w.rng.gen_range(0..2)];
            w.note(format!("renamed {} and marked {mark:?}", to.display()));
            metadata::write_mark(&to, mark).unwrap();
        }
        for _ in 0..w.rng.gen_range(0..3) {
            result = result.and_then(|()| w.restart());
        }
        w.v.open(photos.clone());
        for _ in 0..w.rng.gen_range(0..4) {
            for _ in 0..w.rng.gen_range(0..60) {
                w.run(vec![]);
                std::thread::sleep(Duration::from_millis(3));
            }
            result = result.and_then(|()| w.restart());
        }
        result = result.and_then(|()| w.check());
        if let Err(error) = result {
            for line in &w.log {
                println!("{line}");
            }
            panic!("seed {seed}: {error}");
        }
    }
    println!("{round} rounds");
}

/// A window that is not the one in use (that is `World::v`), with what the
/// test keeps of it.
struct Other {
    name: usize,
    ctx: egui::Context,
    v: Viewer,
    texts: Vec<(Pos2, String)>,
    pixels: std::collections::HashMap<egui::TextureId, [u8; 3]>,
    pictures: Vec<(Rect, egui::TextureId)>,
    seen: std::collections::BTreeMap<PathBuf, String>,
    open: String,
}
/// Several windows of the same images: each is used in its turn.
struct Windows {
    w: World,
    /// The name of the one in use, and how many there have been.
    name: usize,
    count: usize,
    others: Vec<Other>,
    /// The mark each image was last given in each window, since all of them
    /// were last looked at.
    marks: BTreeMap<u32, BTreeMap<usize, Option<Mark>>>,
    words: BTreeMap<u32, BTreeSet<String>>,
    /// Those taken off.
    gone: BTreeMap<u32, BTreeSet<String>>,
    /// Backups are restored too, every fourth time.
    restores: bool,
}
impl Windows {
    fn turn_to(&mut self, which: usize) {
        use std::mem::swap;
        let (w, o) = (&mut self.w, &mut self.others[which]);
        swap(&mut self.name, &mut o.name);
        swap(&mut w.ctx, &mut o.ctx);
        swap(&mut w.v, &mut o.v);
        swap(&mut w.texts, &mut o.texts);
        swap(&mut w.pixels, &mut o.pixels);
        swap(&mut w.pictures, &mut o.pictures);
        swap(&mut w.seen, &mut o.seen);
        swap(&mut w.open, &mut o.open);
        w.sorted.0 = u64::MAX;
        w.log.push_back(format!("  window {}", self.name));
    }
    /// `NOIRVIEW_FUZZ_STOP`: a notice to stop at, to see what led to it.
    fn stopped(&self) -> Result<(), String> {
        let Ok(text) = std::env::var("NOIRVIEW_FUZZ_STOP") else {
            return Ok(());
        };
        let views = std::iter::once((self.name, &self.w.v));
        for (name, v) in views.chain(self.others.iter().map(|o| (o.name, &o.v))) {
            if let Some((said, _)) = v.toast.as_ref().filter(|(said, _)| said.contains(&text)) {
                return Err(format!("window {name} says: {said}"));
            }
        }
        Ok(())
    }
    /// A frame of each.
    fn all_run(&mut self) {
        self.w.run(vec![]);
        for which in 0..self.others.len() {
            self.turn_to(which);
            self.w.run(vec![]);
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    fn open(&mut self, folder: PathBuf) -> Result<(), String> {
        let store = crate::storage::Store {
            path: self.w.dir.path().join("data/library.json"),
            exe_dir: self.w.dir.path().to_path_buf(),
        };
        let startup = Startup::with_reader(
            move || Loaded {
                library: store.load().map_err(|e| format!("{e:#}")),
                store: Some(store),
            },
            || {},
        );
        let ctx = egui::Context::default();
        let v = Viewer::bootstrap(ctx.clone(), "test GPU".into(), Some(folder), startup);
        v.picking.store(true, Ordering::SeqCst);
        self.count += 1;
        self.w.note(format!("window {} opens", self.count));
        self.others.push(Other {
            name: self.count,
            ctx,
            v,
            texts: vec![],
            pixels: Default::default(),
            pictures: vec![],
            seen: Default::default(),
            open: String::new(),
        });
        self.turn_to(self.others.len() - 1);
        let end = Instant::now() + Duration::from_secs(30);
        while self.w.v.startup.is_some() {
            if Instant::now() > end {
                return Err("never started".into());
            }
            self.all_run();
        }
        Ok(())
    }
    /// The window in use closed; another comes in its place.
    fn close(&mut self) -> Result<(), String> {
        self.w.note(format!("window {} closes", self.name));
        let name = self.name;
        let end = Instant::now() + Duration::from_secs(30);
        let mut asked = Instant::now() - Duration::from_secs(9);
        while !self.w.v.close_allowed {
            // Again, should keywords have been on their way to the images.
            if !self.w.v.closing && asked.elapsed() > Duration::from_millis(300) {
                asked = Instant::now();
                self.w.close = true;
            }
            if let Some(Dialog::CloseFailed { message, .. }) = &self.w.v.dialog {
                return Err(format!("window {name} asks as it closes: {message}"));
            }
            if Instant::now() > end {
                let v = &self.w.v;
                return Err(format!(
                    "window {name} never closed: busy {} saving {:?} closing {}",
                    v.busy, v.tag_saving, v.closing
                ));
            }
            self.w.run(vec![]);
            std::thread::sleep(Duration::from_millis(3));
        }
        eframe::App::on_exit(&mut self.w.v, None);
        if !self.others.is_empty() {
            self.turn_to(0);
            self.others.remove(0);
        }
        Ok(())
    }
    /// All of them as the files are, and those as was last asked.
    fn settle(&mut self) -> Result<(), String> {
        self.w.note("settling".into());
        let end = Instant::now() + Duration::from_secs(20);
        let mut quiet = 0;
        while quiet < 40 && Instant::now() < end {
            self.all_run();
            let still = |v: &Viewer| {
                v.tag_saving.is_none() && v.mark_pending.is_empty() && !v.busy && !v.loading
            };
            let all = still(&self.w.v) && self.others.iter().all(|o| still(&o.v));
            quiet = if all { quiet + 1 } else { 0 };
        }
        for which in 0..=self.others.len() {
            if which > 0 {
                self.turn_to(which - 1);
            }
            let name = self.name;
            self.w.shared = !self.others.is_empty();
            (self.w.check()).map_err(|e| format!("window {name}: {e}"))?;
        }
        self.files_are_right()
    }
    fn files_are_right(&mut self) -> Result<(), String> {
        let folder = self.w.dir.path().to_path_buf();
        for path in ["photos", "other", "dest"].map(|f| folder.join(f)) {
            for path in self.w.images(&path, true) {
                let id = self.w.id(&path);
                if id.is_some_and(is_broken) {
                    continue;
                }
                let (Some(id), Ok(now)) = (id, metadata::read_all(&path)) else {
                    return Err(format!("{path:?} cannot be read"));
                };
                let mark = now.rating.and_then(Mark::from_rating);
                let given = self.marks.entry(id).or_default();
                if !given.is_empty() && !given.values().any(|m| *m == mark) {
                    return Err(format!("{path:?} is {mark:?}, was given {given:?}"));
                }
                *given = BTreeMap::from([(0, mark)]);
                let words = self.words.entry(id).or_default();
                if !words.is_subset(&now.tags) {
                    return Err(format!("{path:?} has {:?}, was given {words:?}", now.tags));
                }
                let gone = self.gone.entry(id).or_default();
                if !gone.is_disjoint(&now.tags) {
                    return Err(format!(
                        "{path:?} has {:?}, {gone:?} were taken off",
                        now.tags
                    ));
                }
            }
        }
        Ok(())
    }
    fn step(&mut self) -> Result<(), String> {
        if !self.others.is_empty() {
            let which = self.w.rng.gen_range(0..self.others.len());
            self.turn_to(which);
        }
        let shown: Vec<PathBuf> = self.w.v.files.iter().map(|p| p.to_path_buf()).collect();
        let count = self.w.rng.gen_range(1..5);
        // (A mark that a damaged image does not take is rightly asked about
        // when a window without the library closes.)
        let some: Vec<PathBuf> = (shown.choose_multiple(&mut self.w.rng, count))
            .filter(|p| p.exists() && !self.w.id(p).is_some_and(is_broken))
            .cloned()
            .collect();
        let ids: Vec<u32> = some.iter().filter_map(|p| self.w.id(p)).collect();
        let names: Vec<_> = some.iter().map(|p| p.file_name().unwrap()).collect();
        let ready = !some.is_empty() && !self.w.v.busy && !self.w.v.view_pending;
        // (An image moved in one window as another begins to save a keyword
        // into it is not found, and that is told.)
        let others = || self.others.iter().map(|o| &o.v);
        let moving = others().any(|v| v.busy);
        let saving = others().any(|v| some.iter().any(|p| v.tag_pending.contains_key(p)));
        let marking = others().any(|v| some.iter().any(|p| v.mark_pending.contains_key(p)));
        // (As one deleted while another marks it.)
        let deleting = others().any(|v| v.busy && v.busy_what.contains("Recycle"));
        let mut marked = |w: &mut World, mark: Option<Mark>| {
            w.note(format!(
                "window {} marks {mark:?}: {names:?} {ids:?}",
                self.name
            ));
            // An image that is so already, as this window knows it, may be
            // left as it is, though another has just marked it.
            let ids: Vec<(u32, bool)> = (some.iter())
                .filter_map(|p| {
                    let v = &w.v;
                    let new = v.lib.ratings.get(p) != mark || v.mark_pending.contains_key(p);
                    Some((w.id(p)?, new))
                })
                .collect();
            match mark {
                None => w.v.remove_marks(&some),
                Some(mark) => w.v.mark_paths(&some, mark == Mark::Elite, true),
            }
            for (id, new) in ids {
                // (What it was may stay where another window changes it too.)
                let given = self.marks.entry(id).or_default();
                if new {
                    given.remove(&0);
                }
                given.insert(self.name, mark);
            }
        };
        let mark = [None, Some(Mark::Favorite), Some(Mark::Elite)][self.w.rng.gen_range(0..3)];
        match self.w.rng.gen_range(0..24) {
            0..=4 if ready && !deleting => marked(&mut self.w, mark),
            5 if ready && !moving => {
                let word = format!("w{}", self.w.rng.gen_range(0..4));
                // (One that another window may be taking off just now.)
                let gone = |id| self.gone.get(id).is_some_and(|gone| gone.contains(&word));
                if saving && ids.iter().any(gone) {
                    return Ok(());
                }
                self.w.note(format!(
                    "window {} adds {word}: {names:?} {ids:?}",
                    self.name
                ));
                let words = BTreeSet::from([word.clone()]);
                let entries = some.iter().map(|p| (p.clone(), words.clone())).collect();
                self.w.v.queue_tag_job(entries, TagChange::Add, false);
                for id in ids {
                    self.words.entry(id).or_default().insert(word.clone());
                    self.gone.entry(id).or_default().remove(&word);
                }
            }
            6 if ready && !saving && !deleting => {
                marked(&mut self.w, mark.or(Some(Mark::Favorite)));
                let v = &mut self.w.v;
                (v.grid, v.grid_viewer, v.move_mode, v.tag_mode) = (true, None, true, false);
                v.move_selection = some.into_iter().collect();
                v.move_clicked();
                self.w.run(vec![]);
                self.w.click_one_of(&["Move"]);
            }
            7 if !some.is_empty() => {
                let path = &some[0];
                let to = format!("r{}", path.file_name().unwrap().to_string_lossy());
                // (Nobody renames an image in the few milliseconds that a mark
                // or a keyword takes to go into it.)
                let saving = std::iter::once(&self.w.v)
                    .chain(self.others.iter().map(|o| &o.v))
                    .any(|v| v.mark_pending.contains_key(path) || v.tag_pending.contains_key(path));
                // (A name can be as long as it can be already.)
                if to.len() < 200 && !saving {
                    let to = path.with_file_name(to);
                    let beside = (metadata::sidecar(path), metadata::sidecar(&to));
                    self.w
                        .note(format!("renamed to {:?} {:?}", to.file_name(), ids.first()));
                    if std::fs::rename(path, &to).is_ok() {
                        let _ = std::fs::rename(beside.0, beside.1);
                        // Copied just before by a move: both are kept.
                        if moving || self.w.v.busy {
                            self.w.twice.extend(ids.first());
                        }
                    }
                }
            }
            8 if self.others.len() < 2 => {
                let folder = ["photos", "other"][self.w.rng.gen_range(0..2)];
                self.open(self.w.dir.path().join(folder))?;
            }
            9 if !self.others.is_empty() => self.close()?,
            10 => {
                let folder = ["photos", "other", "dest"][self.w.rng.gen_range(0..3)];
                self.w.note(format!("window {} opens {folder}", self.name));
                let folder = self.w.dir.path().join(folder);
                if !self.w.v.busy && !self.w.images(&folder, false).is_empty() {
                    self.w.v.open(folder);
                }
            }
            11 if ready && !moving && !saving && !marking => {
                self.w
                    .note(format!("window {} deletes: {names:?} {ids:?}", self.name));
                self.w.v.delete(some);
            }
            12 | 13 if self.w.v.restorable() > 0 => {
                self.w.note(format!("window {} restores", self.name));
                self.w.v.restore_deleted();
            }
            14 if !moving => {
                let records = crate::move_history::read(&self.w.dir.path().join("data"));
                if let Some(last) = records.into_iter().max_by_key(|r| r.at) {
                    let busy = |v: &Viewer| {
                        let mut both = last.items.iter().map(|(_, to)| to);
                        both.any(|p| {
                            v.tag_pending.contains_key(p) || v.mark_pending.contains_key(p)
                        })
                    };
                    if !self.others.iter().any(|o| busy(&o.v)) {
                        self.w.note(format!("window {} undoes {last:?}", self.name));
                        self.w.v.undo_moves(last.at, last.items);
                    }
                }
            }
            // Another program: stars, or a keyword more or fewer.
            15 | 16 if !some.is_empty() => {
                let all = std::iter::once(&self.w.v).chain(others());
                let free = |v: &Viewer, p: &PathBuf| {
                    !v.busy && !v.mark_pending.contains_key(p) && !v.tag_pending.contains_key(p)
                };
                let path = &some[0];
                let (id, now) = (ids.first(), metadata::read_all(path));
                if let (Some(id), Ok(now)) = (id, now) {
                    if all.into_iter().all(|v| free(v, path)) {
                        let mut words = now.tags;
                        let _turn = metadata::turn(path);
                        if self.w.rng.gen() {
                            self.w
                                .note(format!("another program: {mark:?} {path:?} [{id}]"));
                            let _ = metadata::write_mark(path, mark);
                            self.marks.insert(*id, BTreeMap::from([(0, mark)]));
                        } else {
                            let word = format!("w{}", self.w.rng.gen_range(0..4));
                            let gone = self.gone.entry(*id).or_default();
                            if words.remove(&word) {
                                gone.insert(word);
                            } else {
                                gone.remove(&word);
                                words.insert(word);
                            }
                            self.w
                                .note(format!("another program: {words:?} {path:?} [{id}]"));
                            let _ = metadata::write(path, &words);
                            self.words.insert(*id, words);
                        }
                    }
                }
            }
            // At its time by the settings: in the window with the library.
            18 if !self.w.v.busy => {
                self.w.note(format!(
                    "window {} backs up (waits for the library: {})",
                    self.name, self.w.v.library_held
                ));
                self.w.v.backup(Some("2026-11-07T20:00".into()));
            }
            19 if self.restores && !self.w.v.busy && !moving && !saving && !marking => {
                let kept = std::fs::read_dir(self.w.dir.path().join("backups"));
                let mut backups: Vec<_> = (kept.into_iter().flatten())
                    .map(|entry| entry.unwrap().path())
                    .collect();
                backups.sort();
                let still = self.w.v.tag_saving.is_none() && !self.w.v.library_held;
                if let Some(path) = backups.choose(&mut self.w.rng).filter(|_| still) {
                    self.w
                        .note(format!("window {} restores {path:?}", self.name));
                    self.w.v.restore_backup(path.clone());
                    // From here on each image has the mark it had then, or
                    // one given since (or on its way from another window).
                    self.w.restored = true;
                    self.marks.clear();
                    for other in &self.others {
                        for path in other.v.mark_pending.keys() {
                            if let Some(id) = self.w.id(path) {
                                let given = self.marks.entry(id).or_default();
                                given.insert(other.name, other.v.lib.mark(path));
                            }
                        }
                    }
                    while self.w.v.busy {
                        self.w.run(vec![]);
                        std::thread::sleep(Duration::from_millis(3));
                    }
                }
            }
            17 if ready && !moving && !saving => {
                let word = format!("w{}", self.w.rng.gen_range(0..4));
                self.w.note(format!(
                    "window {} removes {word}: {names:?} {ids:?}",
                    self.name
                ));
                let words = BTreeSet::from([word.clone()]);
                let entries = some.iter().map(|p| (p.clone(), words.clone())).collect();
                self.w.v.queue_tag_job(entries, TagChange::Remove, false);
                for id in ids {
                    self.words.entry(id).or_default().remove(&word);
                    self.gone.entry(id).or_default().insert(word.clone());
                }
            }
            _ => {
                for _ in 0..self.w.rng.gen_range(0..80) {
                    self.all_run();
                }
            }
        }
        for _ in 0..self.w.rng.gen_range(0..6) {
            self.all_run();
        }
        self.stopped()
    }
    fn used(&mut self) -> Result<(), String> {
        // (The library on the disk, for the others to read.)
        // (A setting changed in one that cannot save it asks as it closes.)
        self.w.v.lib.settings.restore_keeps_marks = self.w.rng.gen();
        self.w.v.open(self.w.dir.path().join("photos"));
        self.w.check()?;
        self.w.restart()?;
        self.open(self.w.dir.path().join("photos"))?;
        for _ in 0..3 {
            for _ in 0..self.w.rng.gen_range(5..25) {
                self.step()?;
            }
            self.settle()?;
        }
        for _ in 0..self.w.rng.gen_range(0..4) {
            self.step()?;
        }
        while !self.others.is_empty() {
            self.close()?;
        }
        self.settle()?;
        self.w.restart()?;
        self.settle()
    }
}
/// Two or three windows used at once: what is done to an image in any of
/// them is in the image, and all of them show it.
#[test]
#[ignore = "by hand, for as long as wanted"]
fn several_windows_used_at_once() {
    let end = Instant::now() + crate::fuzz::seconds();
    let first = crate::fuzz::seed();
    let mut round = 0;
    let mut said = std::collections::BTreeMap::<String, usize>::new();
    while Instant::now() < end {
        let seed = first.wrapping_add(round);
        round += 1;
        let mut windows = Windows {
            w: World::new(seed, false),
            name: 1,
            count: 1,
            others: vec![],
            marks: Default::default(),
            words: Default::default(),
            gone: Default::default(),
            restores: seed.is_multiple_of(4),
        };
        if let Err(error) = windows.used() {
            for line in &windows.w.log {
                println!("{line}");
            }
            panic!("seed {seed}: {error}");
        }
        for (text, n) in std::mem::take(&mut windows.w.said) {
            *said.entry(text).or_default() += n;
        }
        for (text, n) in std::mem::take(&mut windows.w.errors) {
            *said
                .entry(format!("ERROR (seed {seed}) {text}"))
                .or_default() += n;
        }
    }
    for (text, n) in said {
        println!("{n:5} {text}");
    }
    println!("{round} rounds");
}
