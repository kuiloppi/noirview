//! Background folder watcher: keeps the grid thumbnails and the keyword index
//! of the watched folders up to date, inside the open program or, while it is
//! closed, as a separate `noirview --watch` process (see `control`). One owner
//! at a time holds the control lock, so two writers never share the caches.
pub mod control;
pub mod journal;
#[cfg(test)]
mod random;
pub mod source;

use crate::{
    keyword_index::{self, CachedKeywords, Fingerprint, KeywordIndex},
    model::{Settings, WatchedFolder},
    pregen::Outcome,
    thumbnail_cache::ThumbnailCache,
};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use source::{root_fact, CatchUp, Change, ChangeSource, StateDb};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    thread::JoinHandle,
    time::{Duration, Instant},
};

/// A full listing of every folder at most this often (the folder-time check
/// does not see a file edited in place).
const DEEP_EVERY_SECS: u64 = 24 * 60 * 60;
/// An interrupted full pass goes on at the next start for this long; then it
/// begins again.
const RESUME_SECS: u64 = 7 * 24 * 60 * 60;
/// Keyword rows are written in batches.
const BATCH: usize = 64;
const fn wait_for_test(real: Duration, test_ms: u64) -> Duration {
    if cfg!(test) {
        Duration::from_millis(test_ms)
    } else {
        real
    }
}
/// How often it is asked whether a watched folder is due for a full pass.
const DUE_EVERY: Duration = wait_for_test(Duration::from_secs(5), 40);
/// A watched folder that was away or could not be checked whole is looked at
/// again after this long, and then after twice as long each time.
const MISSED_RETRY: Duration = wait_for_test(Duration::from_secs(60), 200);
const MISSED_RETRY_MAX: Duration = Duration::from_secs(60 * 60);
/// Images left without room are tried again at most this often in a run.
const SHORT_RETRY: Duration = wait_for_test(Duration::from_secs(10 * 60), 200);
/// An image that could not be read is tried again after these (another
/// program held it, a network share stumbled).
const FAILED_RETRY: [Duration; 2] = [
    wait_for_test(Duration::from_secs(60), 200),
    wait_for_test(Duration::from_secs(10 * 60), 400),
];

/// One stretch of work, from the first queued image until the queue is empty
/// (pauses included).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Batch {
    pub images: u64,
    pub thumbnails: u64,
    pub keywords: u64,
    pub first_views: u64,
    /// Images that had their first view already.
    pub first_views_there: u64,
    /// Watched folders these images are in.
    pub folders: u64,
    pub secs: u64,
}
impl Batch {
    pub fn describe(&self) -> String {
        let time = if self.secs >= 60 {
            format!("{} min {} s", self.secs / 60, self.secs % 60)
        } else {
            format!("{} s", self.secs)
        };
        let made = self.thumbnails.max(self.keywords);
        let rate = if self.secs > 0 && made > 0 {
            format!(" ({:.1} images/s)", made as f64 / self.secs as f64)
        } else {
            String::new()
        };
        let first_views = match (self.first_views, self.first_views_there) {
            (0, 0) => String::new(),
            (made, 0) => format!(", {made} first views made"),
            (made, there) => format!(", {made} first views made ({there} already there)"),
        };
        let folders = if self.folders > 0 {
            format!(" in {} watched folder(s)", self.folders)
        } else {
            String::new()
        };
        format!(
            "{} image(s) checked{folders}, {} thumbnails made{first_views}, {} keywords read in {time}{rate}",
            self.images, self.thumbnails, self.keywords
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Status {
    /// "starting", "checking", "working", "watching", "paused", "stopped".
    pub state: String,
    /// "NoirView" (inside the open program) or "background".
    pub owner: String,
    pub pid: u32,
    pub version: String,
    pub folders: usize,
    /// Images waiting (live ones and the rest of the current folder).
    pub queue: usize,
    /// Folders waiting to be checked after those.
    pub folders_waiting: usize,
    pub checked: u64,
    pub thumbnails: u64,
    pub keywords: u64,
    pub first_views: u64,
    /// Images checked that had their first view already (made by the open
    /// folder's own pass, or earlier).
    pub first_views_there: u64,
    /// Images whose keywords the folder listing showed current (no check of
    /// their own).
    pub current_from_listing: u64,
    /// New or changed files reported live by the change source.
    pub noticed: u64,
    /// First views wanted but not made (no room in their cache).
    pub first_views_missing: u64,
    pub failed: u64,
    pub cache_full: bool,
    /// The watched folder whose images are being checked.
    pub at: Option<PathBuf>,
    /// The work in progress, and the last finished one.
    pub batch: Option<Batch>,
    pub last_batch: Option<Batch>,
    pub last_check: Option<CatchUp>,
    /// Unix seconds of the last completed check.
    pub last_check_at: u64,
    pub warnings: Vec<String>,
    pub error: Option<String>,
    pub updated: u64,
}
impl Status {
    pub fn summary(&self) -> String {
        let mut text = format!(
            "{} · {} folder(s) · queue {} image(s) + {} folder(s) · thumbnails made {} · first views made {} · keywords read {}",
            self.state,
            self.folders,
            self.queue,
            self.folders_waiting,
            self.thumbnails,
            self.first_views,
            self.keywords
        );
        text.push_str(&format!(" · new or changed files noticed {}", self.noticed));
        if self.first_views_missing > 0 {
            text.push_str(&format!(
                " · {} first views not made (first-view cache full)",
                self.first_views_missing
            ));
        }
        if self.failed > 0 {
            text.push_str(&format!(" · {} unreadable", self.failed));
        }
        if let Some(b) = &self.batch {
            text.push_str(&format!("\nWorking: {} so far", b.describe()));
            if let Some(at) = &self.at {
                text.push_str(&format!(" · now in {}", crate::model::shown_path(at)));
            }
        }
        if let Some(b) = &self.last_batch {
            text.push_str(&format!("\nLast batch: {}", b.describe()));
        }
        if let Some(c) = &self.last_check {
            text.push_str(&format!(
                "\nLast change check{}: {} folder(s), {} changed, in {} ms",
                if c.deep { " (full)" } else { "" },
                c.folders,
                c.changed,
                c.ms
            ));
            if c.journal > 0 {
                text.push_str(&format!(
                    " · {} watched folder(s) from the change journal",
                    c.journal
                ));
            }
        }
        text
    }
}

/// What a full pass prepares, and in which caches: a change of any of it
/// (a cache emptied or put elsewhere, first views for more folders, another
/// thumbnail size) makes a new full pass due.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Prepared {
    thumbnails: i64,
    first_views: i64,
    rest: String,
}
impl Prepared {
    fn parse(text: &str) -> Option<Self> {
        let mut parts = text.splitn(3, ' ');
        Some(Self {
            thumbnails: parts.next()?.parse().ok()?,
            first_views: parts.next()?.parse().ok()?,
            rest: parts.next()?.into(),
        })
    }
    fn text(&self) -> String {
        format!("{} {} {}", self.thumbnails, self.first_views, self.rest)
    }
    /// Still what a pass prepared (a cache without a file then lost nothing
    /// since).
    fn goes_on_from(&self, start: &Self) -> bool {
        let same = |now: i64, then: i64| now == then || then == 0;
        self.rest == start.rest
            && same(self.thumbnails, start.thumbnails)
            && same(self.first_views, start.first_views)
    }
}
/// A full pass of one watched folder going on.
struct Pass {
    /// Its number: the second it began.
    id: u64,
    prepared: Prepared,
}
/// How a watched folder is checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Check {
    /// What changed since the last time.
    Changes,
    /// Every image, going on with an interrupted full pass.
    Full,
    /// Every image from the beginning.
    FullAgain,
}
/// A watched folder that was away, or part of which could not be checked.
struct Missed {
    /// When it is looked at next (`None`: being checked now).
    next: Option<Instant>,
    wait: Duration,
}
/// An image to be read once more.
struct Again {
    due: Instant,
    root: usize,
    path: PathBuf,
}
/// What the caches made of the images given to them since last asked.
#[derive(Clone, Copy, Debug, Default)]
struct Kept {
    /// Something could not be stored: it is to be made again.
    lost: bool,
    /// Thumbnails, first views had no room.
    short: [bool; 2],
}

/// What the engine needs, independent of where it runs.
pub struct Setup {
    pub folders: Vec<WatchedFolder>,
    pub settings: Settings,
    pub cache: Arc<ThumbnailCache>,
    /// The first-view cache, when first views are prepared for all images.
    pub proxies: Option<Arc<ThumbnailCache>>,
    pub keyword_db: Option<PathBuf>,
    pub state_db: PathBuf,
    pub owner: &'static str,
    /// Background work may run now (the open program yields to the user).
    pub gate: Arc<dyn Fn() -> bool + Send + Sync>,
    /// Additional stop condition (a stop request for the background process).
    pub stop_requested: Arc<dyn Fn() -> bool + Send + Sync>,
}

/// One folder whose images are being checked.
struct FolderWork {
    root: usize,
    dir: PathBuf,
    stamp: String,
    subdirs: Vec<PathBuf>,
    files: Option<VecDeque<PathBuf>>,
    /// The full pass going on when its images were listed (0: none).
    pass: u64,
}

pub struct Engine {
    setup: Setup,
    source: Box<dyn ChangeSource>,
    state: StateDb,
    index: Option<KeywordIndex>,
    status: Arc<Mutex<Status>>,
    stop: Arc<AtomicBool>,
    check_now: Arc<AtomicBool>,
    live: VecDeque<(usize, PathBuf)>,
    queued: HashSet<PathBuf>,
    /// Listed images whose keywords are current (from `next`).
    listed_current: HashSet<PathBuf>,
    /// Source warnings shown in the status: those the source drops (the
    /// journal answers again) leave the status too.
    warned: Vec<String>,
    /// Full passes going on; done once the queue is empty.
    passes: HashMap<usize, Pass>,
    /// Watched folders to look at again.
    missed: HashMap<usize, Missed>,
    /// Their warnings in the status.
    away: HashMap<usize, String>,
    /// When a folder's images left without room were last tried again.
    short_tried: HashMap<usize, Instant>,
    due_asked: Option<Instant>,
    /// Images that could not be read: how often they were tried again, and
    /// those to try once more.
    failed: HashMap<PathBuf, usize>,
    again: Vec<Again>,
    /// The caches' counters when last asked (`kept`).
    counters: [u64; 4],
    /// Folders of images checked one by one since then.
    loose: HashSet<(usize, PathBuf)>,
    /// An image was gone when its turn came (deleted, or the drive is).
    vanished: bool,
    /// Folders of images whose turn came while the watched folder was away:
    /// listed again once it is back.
    unseen: HashSet<(usize, PathBuf)>,
    folders: VecDeque<FolderWork>,
    /// The folders in `folders` whose images are not listed yet.
    waiting: HashSet<PathBuf>,
    writes: Vec<Vec<(Vec<u8>, CachedKeywords)>>,
    last_flush: Instant,
    /// Start of the current batch and the counters then.
    batch: Option<(Instant, [u64; 5])>,
    /// The watched folders of the batch in progress.
    batch_roots: HashSet<usize>,
}

impl Engine {
    pub fn new(
        setup: Setup,
        source: Box<dyn ChangeSource>,
        status: Arc<Mutex<Status>>,
        stop: Arc<AtomicBool>,
        check_now: Arc<AtomicBool>,
    ) -> Result<Self> {
        let state = StateDb::open(&setup.state_db)?;
        let mut warnings = vec![];
        let index = match setup.keyword_db.as_deref().map(KeywordIndex::open) {
            Some(Ok(index)) => Some(index),
            Some(Err(e)) => {
                warnings.push(format!("Keyword index unavailable: {e:#}"));
                None
            }
            None => None,
        };
        {
            let mut s = status.lock().unwrap();
            *s = Status {
                state: "starting".into(),
                owner: setup.owner.into(),
                pid: std::process::id(),
                version: env!("CARGO_PKG_VERSION").into(),
                folders: setup.folders.len(),
                warnings,
                ..Default::default()
            };
        }
        let roots = setup.folders.len();
        Ok(Self {
            setup,
            source,
            state,
            index,
            status,
            stop,
            check_now,
            live: VecDeque::new(),
            queued: HashSet::new(),
            listed_current: HashSet::new(),
            warned: Vec::new(),
            passes: HashMap::new(),
            missed: HashMap::new(),
            away: HashMap::new(),
            short_tried: HashMap::new(),
            due_asked: None,
            failed: HashMap::new(),
            again: Vec::new(),
            counters: [0; 4],
            loose: HashSet::new(),
            vanished: false,
            unseen: HashSet::new(),
            folders: VecDeque::new(),
            waiting: HashSet::new(),
            writes: vec![vec![]; roots],
            last_flush: Instant::now(),
            batch: None,
            batch_roots: HashSet::new(),
        })
    }
    fn stopping(&self) -> bool {
        self.stop.load(Ordering::Relaxed) || (self.setup.stop_requested)()
    }
    /// The source's warnings into the status: new ones added, ones it no
    /// longer has removed.
    fn sync_source_warnings(&mut self) {
        let now = self.source.warnings();
        if now == self.warned {
            return;
        }
        let old = std::mem::replace(&mut self.warned, now.clone());
        self.update(|s| merge_source_warnings(&mut s.warnings, &old, &now));
    }
    fn update(&self, f: impl FnOnce(&mut Status)) {
        let mut s = self.status.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut s);
        // Constant time: called after every image.
        let current = self.folders.front().and_then(|w| w.files.as_ref());
        s.queue = self.live.len() + current.map_or(0, VecDeque::len);
        s.folders_waiting = self.folders.len() - usize::from(current.is_some());
        s.updated = source::now_secs();
    }
    /// What a full pass prepares now; `None` when a cache cannot be asked
    /// (busy in another process).
    fn prepared(&self) -> Option<Prepared> {
        let s = &self.setup.settings;
        Some(Prepared {
            thumbnails: self.setup.cache.id()?,
            first_views: self.setup.proxies.as_ref().map_or(Some(0), |p| p.id())?,
            rest: self.prepared_rest(s),
        })
    }
    fn prepared_rest(&self, s: &Settings) -> String {
        let scope = match self.setup.proxies {
            Some(_) => s.first_view_scope_key().to_string(),
            None => "-".into(),
        };
        format!("{scope} {} {}", s.colour_manage, s.thumbnail_side())
    }
    /// Whether every image of a watched folder is to be gone through: it was
    /// not since what is prepared changed, not within a day (the source may
    /// not need that), or images were left without room there is now.
    fn full_due(&self, root: usize) -> bool {
        let folder = &self.setup.folders[root];
        let Some(now) = self.prepared() else {
            return false;
        };
        if let Some(pass) = self.passes.get(&root) {
            return !now.goes_on_from(&pass.prepared)
                || (self.missed.contains_key(&root)
                    && source::now_secs().saturating_sub(pass.id) >= DEEP_EVERY_SECS);
        }
        // Not there: looked at again by `look_again`.
        if self.missed.contains_key(&root) {
            return false;
        }
        if self.state.pass(folder).is_some() {
            return true;
        }
        let done = self.state.fact(&root_fact("full", folder)).and_then(|v| {
            let (at, prepared) = v.split_once('|')?;
            Some((at.parse::<u64>().ok()?, Prepared::parse(prepared)?))
        });
        let Some((at, prepared)) = done else {
            return true;
        };
        !now.goes_on_from(&prepared)
            || (source::now_secs().saturating_sub(at) >= DEEP_EVERY_SECS
                && self.source.daily_deep(folder, &self.state))
            || (self
                .short_tried
                .get(&root)
                .is_none_or(|at| at.elapsed() >= SHORT_RETRY)
                && self.room_again(folder))
    }
    /// Images of a watched folder were left without room in a cache
    /// (`set_short`), and it has some again.
    fn room_again(&self, folder: &WatchedFolder) -> bool {
        self.state
            .fact(&root_fact("short", folder))
            .is_some_and(|short| {
                (short.contains('t') && self.setup.cache.has_room_again(&folder.path))
                    || (short.contains('f')
                        && self
                            .setup
                            .proxies
                            .as_ref()
                            .is_some_and(|p| p.has_room_again(&folder.path)))
            })
    }
    /// A full pass of a watched folder begins, or goes on.
    fn begin_pass(&mut self, root: usize, again: bool) {
        let folder = self.setup.folders[root].clone();
        let prepared = self.prepared().unwrap_or_else(|| Prepared {
            thumbnails: 0,
            first_views: 0,
            rest: self.prepared_rest(&self.setup.settings),
        });
        let name = root_fact("pass", &folder);
        let before = self.state.fact(&name).and_then(|v| {
            let (id, prepared) = v.split_once('|')?;
            Some((id.parse::<u64>().ok()?, Prepared::parse(prepared)?))
        });
        let now = source::now_secs();
        let (id, prepared) = match before {
            Some((id, start))
                if !again
                    && prepared.goes_on_from(&start)
                    && now.saturating_sub(id) < RESUME_SECS =>
            {
                (id, start)
            }
            // The number tells passes apart (also from the last one done).
            before => {
                let done = self
                    .state
                    .fact(&root_fact("full", &folder))
                    .and_then(|v| v.split('|').next()?.parse::<u64>().ok());
                let last = before.map(|(id, _)| id).max(done);
                let _ = self.state.remove_fact(&root_fact("short", &folder));
                (now.max(last.map_or(0, |id| id + 1)), prepared)
            }
        };
        let _ = self
            .state
            .set_fact(&name, &format!("{id}|{}", prepared.text()));
        self.short_tried.insert(root, Instant::now());
        self.passes.insert(root, Pass { id, prepared });
    }
    /// The queue is empty: the full passes that went through every image are
    /// done, and what the folder's shares still hold for a missing image, or
    /// without an image, goes.
    fn end_passes(&mut self) {
        let done: Vec<usize> = self
            .passes
            .keys()
            .filter(|root| !self.missed.contains_key(root))
            .copied()
            .collect();
        if done.is_empty() {
            return;
        }
        let Some(now) = self.prepared() else {
            return; // Asked again on the next turn.
        };
        for root in done {
            let pass = self.passes.remove(&root).unwrap();
            let folder = self.setup.folders[root].clone();
            if !now.goes_on_from(&pass.prepared) {
                continue; // Changed meanwhile: due again.
            }
            let _ = self.state.set_fact(
                &root_fact("full", &folder),
                &format!("{}|{}", pass.id, now.text()),
            );
            let _ = self.state.remove_fact(&root_fact("pass", &folder));
            self.setup.cache.sweep(&folder.path, true);
            if let Some(proxies) = &self.setup.proxies {
                proxies.sweep(&folder.path, true);
            }
        }
    }
    /// A watched folder could not be checked whole: looked at again later,
    /// or at the next start.
    fn miss(&mut self, root: usize) {
        self.source.missed(root, &self.state);
        let missed = self.missed.entry(root).or_insert(Missed {
            next: None,
            wait: MISSED_RETRY,
        });
        if missed.next.is_none() {
            missed.next = Some(Instant::now() + missed.wait);
            missed.wait = (missed.wait * 2).min(MISSED_RETRY_MAX);
        }
    }
    /// Watched folders missed before, now due.
    fn look_again(&mut self) {
        let due: Vec<usize> = self
            .missed
            .iter()
            .filter(|(_, m)| m.next.is_some_and(|at| Instant::now() >= at))
            .map(|(root, _)| *root)
            .collect();
        for root in due {
            let folder = self.setup.folders[root].clone();
            let asked = Instant::now();
            let there = source::folder_stamp(&folder.path).is_some();
            let missed = self.missed.get_mut(&root).unwrap();
            if !there {
                // Away: asking again costs little (but an unreachable
                // network share may take long to say so).
                missed.wait = MISSED_RETRY;
                missed.next = Some(Instant::now() + MISSED_RETRY.max(asked.elapsed() * 10));
                continue;
            }
            missed.next = None;
            self.unseen.retain(|(of, _)| *of != root);
            // Its notifications ended when it went away.
            self.source.rewatch(root);
            let check = if self.passes.contains_key(&root)
                || self.state.pass(&folder).is_some()
                || self.state.fact(&root_fact("full", &folder)).is_none()
            {
                Check::Full
            } else {
                Check::Changes
            };
            self.check(&[(root, check)]);
        }
    }
    /// The caches have written what was made: whether all of it was stored.
    fn kept(&mut self) -> Kept {
        let limit = Duration::from_secs(if self.stopping() { 5 } else { 30 });
        let mut waited = self.setup.cache.wait_idle(limit).is_ok();
        if let Some(proxies) = &self.setup.proxies {
            waited &= proxies.wait_idle(limit).is_ok();
        }
        let views = self.setup.proxies.as_ref();
        let now = [
            self.setup.cache.lost(),
            self.setup.cache.refused(),
            views.map_or(0, |p| p.lost()),
            views.map_or(0, |p| p.refused()),
        ];
        let new: Vec<u64> = now
            .iter()
            .zip(self.counters)
            .map(|(now, then)| now.saturating_sub(then))
            .collect();
        self.counters = now;
        if new.iter().any(|n| *n > 0) {
            // Made but not stored: not counted as made.
            self.update(|s| {
                s.thumbnails = s.thumbnails.saturating_sub(new[0] + new[1]);
                s.first_views = s.first_views.saturating_sub(new[2] + new[3]);
            });
        }
        Kept {
            lost: !waited || new[0] + new[2] > 0,
            short: [new[1] > 0, new[3] > 0],
        }
    }
    /// Images of a watched folder were left without a thumbnail, a first
    /// view for want of room: gone through again once there is some.
    fn set_short(&self, root: usize, [thumbnails, first_views]: [bool; 2]) {
        let name = root_fact("short", &self.setup.folders[root]);
        let before = self.state.fact(&name).unwrap_or_default();
        let mut now = before.clone();
        for (short, mark) in [(thumbnails, 't'), (first_views, 'f')] {
            if short && !now.contains(mark) {
                now.push(mark);
            }
        }
        if now != before {
            let _ = self.state.set_fact(&name, &now);
        }
    }
    /// Images checked one by one (live changes): their folder is checked
    /// again if what was made of them could not be stored.
    fn settle_loose(&mut self) {
        if self.loose.is_empty() {
            return;
        }
        let kept = self.kept();
        for (root, dir) in std::mem::take(&mut self.loose) {
            self.set_short(root, kept.short);
            if kept.lost {
                let _ = self.state.forget_folder(&self.setup.folders[root], &dir);
                self.miss(root);
            }
        }
    }
    /// An image was checked: one that could not be read is tried again
    /// later (counted once).
    fn note_result(&mut self, root: usize, path: &Path, failed: bool) {
        if !failed {
            if self.failed.remove(path).is_some() {
                self.update(|s| s.failed = s.failed.saturating_sub(1));
            }
            return;
        }
        let first = !self.failed.contains_key(path);
        let tried = self.failed.entry(path.to_path_buf()).or_insert(0);
        if let Some(wait) = FAILED_RETRY.get(*tried) {
            *tried += 1;
            self.again.push(Again {
                due: Instant::now() + *wait,
                root,
                path: path.to_path_buf(),
            });
        }
        if first {
            self.update(|s| s.failed += 1);
        }
    }
    /// Whether an image is gone because its watched folder is (a drive not
    /// there): then it is looked at when that is back.
    fn gone_with_its_folder(&mut self, root: usize, path: &Path) -> bool {
        let folder = &self.setup.folders[root];
        if folder.path.exists() {
            return false;
        }
        if let Some(dir) = path.parent() {
            if self.unseen.insert((root, dir.to_path_buf())) {
                let _ = self.state.forget_folder(folder, dir);
                self.miss(root);
            }
        }
        true
    }
    /// Images that could not be read, now due.
    fn try_again(&mut self) {
        let now = Instant::now();
        let mut i = 0;
        while i < self.again.len() {
            if self.again[i].due > now {
                i += 1;
                continue;
            }
            let again = self.again.swap_remove(i);
            if self.queued.insert(again.path.clone()) {
                self.live.push_back((again.root, again.path));
            }
        }
    }
    /// Finds what is to be done in the watched folders given.
    fn check(&mut self, roots: &[(usize, Check)]) {
        self.update(|s| s.state = "checking".into());
        let mut total = CatchUp {
            deep: roots.iter().any(|(_, check)| *check != Check::Changes),
            ..Default::default()
        };
        for &(i, check) in roots {
            if self.stopping() {
                break;
            }
            let folder = self.setup.folders[i].clone();
            let deep = check != Check::Changes;
            if deep {
                self.begin_pass(i, check == Check::FullAgain);
            }
            let mut out = vec![];
            let warning = match self
                .source
                .catch_up(i, &folder, deep, &self.state, &mut out)
            {
                Ok(stats) => {
                    total.folders += stats.folders;
                    total.changed += stats.changed;
                    total.ms += stats.ms;
                    total.journal += stats.journal;
                    total.missed += stats.missed;
                    if stats.missed > 0 {
                        self.miss(i);
                    }
                    None
                }
                Err(e) => {
                    self.miss(i);
                    Some(format!("{e:#}"))
                }
            };
            let old = match &warning {
                Some(text) => self.away.insert(i, text.clone()),
                None => self.away.remove(&i),
            };
            self.update(|s| {
                s.warnings.retain(|w| Some(w) != old.as_ref());
                s.warnings.extend(warning);
            });
            for change in out {
                self.accept(change);
            }
        }
        self.sync_source_warnings();
        self.update(|s| {
            s.last_check = Some(total);
            s.last_check_at = source::now_secs();
        });
    }
    fn accept(&mut self, change: Change) {
        match change {
            Change::Folder {
                root,
                dir,
                stamp,
                subdirs,
            } => {
                if !self.unseen.is_empty() {
                    self.unseen.remove(&(root, dir.clone()));
                }
                // Not twice in the queue (one whose images are being
                // checked now is checked once more).
                if self.waiting.insert(dir.clone()) {
                    self.folders.push_back(FolderWork {
                        root,
                        dir,
                        stamp,
                        subdirs,
                        files: None,
                        pass: 0,
                    });
                }
            }
            Change::File { root, path } => {
                // Changed since its folder was listed.
                self.listed_current.remove(&path);
                // Tried again as new (but counted once) if it cannot be read.
                if let Some(tried) = self.failed.get_mut(&path) {
                    *tried = 0;
                    self.again.retain(|a| a.path != path);
                }
                if self.queued.insert(path.clone()) {
                    self.live.push_back((root, path));
                }
            }
            Change::Removed { root, path } => {
                if self.gone_with_its_folder(root, &path) {
                    return;
                }
                if self.failed.remove(&path).is_some() {
                    self.again.retain(|a| a.path != path);
                    self.update(|s| s.failed = s.failed.saturating_sub(1));
                }
                if let Some(index) = &self.index {
                    let folder = &self.setup.folders[root];
                    let _ = index.remove(&folder.path, folder.subfolders, &path);
                }
                // Its thumbnails and first views are of no use any more.
                self.setup.cache.forget(&path);
                if let Some(proxies) = &self.setup.proxies {
                    proxies.forget(&path);
                }
            }
            Change::Rescan { root } => self.check(&[(root, Check::Changes)]),
        }
    }
    /// Checks one image; returns whether real work (a read) was done.
    fn process(&mut self, root: usize, path: &Path) -> bool {
        // (Asked again: the folder may have come back in between.)
        if !path.is_file() && (self.gone_with_its_folder(root, path) || !path.is_file()) {
            self.vanished |= std::fs::symlink_metadata(path).is_err();
            self.note_result(root, path, false);
            return false;
        }
        let mut worked = false;
        let mut failed = false;
        if let Some(index) = &self.index {
            // The folder's listing already showed it current: no system call.
            let listed = self.listed_current.remove(path);
            let result = (|| -> Result<bool> {
                if listed {
                    return Ok(false);
                }
                let stamp = Fingerprint::capture(path)?;
                // A current row from any scope (the viewer's own, too) will do.
                if stamp.reusable() && index.get_any(path, &stamp)?.is_some() {
                    return Ok(false);
                }
                if let Some(row) =
                    keyword_index::read_verified(path, stamp, crate::metadata::read_all)?
                {
                    self.writes[root].push((keyword_index::key(path), row));
                }
                Ok(true)
            })();
            if listed {
                self.update(|s| s.current_from_listing += 1);
            }
            match result {
                Ok(read) => {
                    crate::failures::resolved(path, crate::failures::What::Keywords);
                    worked |= read;
                    if read {
                        self.update(|s| s.keywords += 1);
                    }
                }
                Err(e) => {
                    crate::failures::record(
                        crate::failures::What::Keywords,
                        path,
                        format!("{e:#}"),
                    );
                    failed = true;
                }
            }
        }
        // A full cache makes nothing new, but each image is still asked:
        // first views have a cache of their own, and room comes back.
        let step = crate::imaging::generate_cached(
            &self.setup.cache,
            self.setup.proxies.as_ref(),
            path,
            &self.setup.settings,
        );
        if matches!(step.outcome, Outcome::Generated | Outcome::Cached) {
            crate::failures::resolved(path, crate::failures::What::Thumbnail);
        }
        if matches!(
            step.first_view,
            crate::pregen::FirstView::Made | crate::pregen::FirstView::Present
        ) {
            crate::failures::resolved(path, crate::failures::What::FirstView);
        }
        worked |= step.decoded;
        match step.outcome {
            Outcome::Generated => self.update(|s| s.thumbnails += 1),
            Outcome::Full => {
                self.set_short(root, [true, false]);
                self.update(|s| s.cache_full = true)
            }
            Outcome::Failed => failed = true,
            Outcome::Cached => {}
        }
        match step.first_view {
            crate::pregen::FirstView::Made => self.update(|s| s.first_views += 1),
            crate::pregen::FirstView::Present => self.update(|s| s.first_views_there += 1),
            crate::pregen::FirstView::Missing if step.outcome != Outcome::Failed => {
                self.set_short(root, [false, true]);
                self.update(|s| s.first_views_missing += 1)
            }
            _ => {}
        }
        self.update(|s| s.checked += 1);
        self.note_result(root, path, failed);
        worked
    }
    /// Stores the keywords read; `false` when they could not be.
    fn flush(&mut self, force: bool) -> bool {
        let pending: usize = self.writes.iter().map(Vec::len).sum();
        if pending == 0
            || (!force && pending < BATCH && self.last_flush.elapsed() < Duration::from_secs(2))
        {
            return true;
        }
        let mut stored = true;
        if let Some(index) = &mut self.index {
            for (root, rows) in self.writes.iter_mut().enumerate() {
                if rows.is_empty() {
                    continue;
                }
                let folder = &self.setup.folders[root];
                if let Err(e) = index.store(&folder.path, folder.subfolders, rows) {
                    stored = false;
                    let warning = format!("Keyword index could not be saved: {e:#}");
                    let mut s = self.status.lock().unwrap();
                    if !s.warnings.contains(&warning) {
                        s.warnings.push(warning);
                    }
                }
                rows.clear();
            }
            // Written now (this already gathers its rows), so the viewer sees them.
            if let Err(e) = index.write_pending() {
                stored = false;
                let warning = format!("Keyword index could not be saved: {e:#}");
                let mut s = self.status.lock().unwrap();
                if !s.warnings.contains(&warning) {
                    s.warnings.push(warning);
                }
            }
        }
        self.last_flush = Instant::now();
        stored
    }
    /// The next image to check, or None when idle.
    fn next(&mut self) -> Option<(usize, PathBuf)> {
        if let Some((root, path)) = self.live.pop_front() {
            self.queued.remove(&path);
            if let Some(dir) = path.parent() {
                self.loose.insert((root, dir.to_path_buf()));
            }
            return Some((root, path));
        }
        loop {
            if self.folders.front()?.files.is_none() {
                self.settle_loose();
                self.vanished = false;
            }
            let work = self.folders.front_mut()?;
            if work.files.is_none() {
                self.waiting.remove(&work.dir);
                work.pass = self.passes.get(&work.root).map_or(0, |p| p.id);
                // One listing with file states and one catalog load for the
                // folder: images whose keywords are current skip their own
                // checks (thumbnails are still asked one by one).
                let files = match (&self.index, crate::model::scan(&work.dir, false)) {
                    (Some(index), Ok(scanned)) if scanned.skipped == 0 => {
                        // Another image in place of one (seen by its creation
                        // time) is read, though size and date are the same.
                        let _ = index.reconcile(
                            &work.dir,
                            false,
                            &scanned.paths,
                            &scanned.listed,
                            &scanned.created,
                        );
                        let rows = index.load(&work.dir, false).unwrap_or_default();
                        for path in &scanned.paths {
                            let row = rows.get(&keyword_index::key(path));
                            if keyword_index::listed_current(scanned.listed.get(path), row) {
                                self.listed_current.insert(path.clone());
                            }
                        }
                        Some(scanned.paths)
                    }
                    _ => source::list(&work.dir).ok().map(|(files, _)| files),
                };
                let Some(files) = files else {
                    // Not listed (its drive went away, a network fault):
                    // checked again later, if it is still there.
                    let work = self.folders.pop_front().unwrap();
                    let root = self.setup.folders[work.root].clone();
                    if work.dir.exists() || !root.path.exists() {
                        let _ = self.state.forget_folder(&root, &work.dir);
                        self.miss(work.root);
                    }
                    continue;
                };
                work.files = Some(files.into());
            }
            let files = work.files.as_mut().unwrap();
            if let Some(path) = files.pop_front() {
                return Some((work.root, path));
            }
            // Every image of the folder was checked: remember it as done,
            // once what was made of them is stored.
            let work = self.folders.pop_front().unwrap();
            let stored = self.flush(true);
            let kept = self.kept();
            self.set_short(work.root, kept.short);
            let root = self.setup.folders[work.root].clone();
            // Images gone although nothing left the folder: its drive did.
            let stamp = source::folder_stamp(&work.dir);
            let away = stamp.is_none()
                || (std::mem::take(&mut self.vanished) && stamp.as_ref() == Some(&work.stamp));
            if !stored || kept.lost || away {
                let _ = self.state.forget_folder(&root, &work.dir);
                if stamp.is_some() || !root.path.exists() {
                    self.miss(work.root);
                }
                continue;
            }
            let _ = self
                .state
                .set_folder(&root, &work.dir, &work.stamp, &work.subdirs, work.pass);
        }
    }
    fn batch_progress(&self) -> Option<Batch> {
        let (started, [checked, thumbnails, keywords, first_views, there]) = self.batch?;
        let s = self.status.lock().unwrap();
        Some(Batch {
            images: s.checked - checked,
            thumbnails: s.thumbnails - thumbnails,
            keywords: s.keywords - keywords,
            first_views: s.first_views - first_views,
            first_views_there: s.first_views_there - there,
            folders: self.batch_roots.len() as u64,
            secs: started.elapsed().as_secs(),
        })
    }
    pub fn run(mut self) {
        // What the caches hold is counted first (their shares' room).
        self.kept();
        self.counters = [
            self.setup.cache.lost(),
            self.setup.cache.refused(),
            self.setup.proxies.as_ref().map_or(0, |p| p.lost()),
            self.setup.proxies.as_ref().map_or(0, |p| p.refused()),
        ];
        let roots = 0..self.setup.folders.len();
        let checks: Vec<(usize, Check)> = roots
            .clone()
            .map(|root| {
                (
                    root,
                    if self.full_due(root) {
                        Check::Full
                    } else {
                        Check::Changes
                    },
                )
            })
            .collect();
        self.check(&checks);
        loop {
            if self.stopping() {
                break;
            }
            for change in self.source.take_live() {
                if matches!(change, Change::File { .. }) {
                    self.update(|s| s.noticed += 1);
                }
                self.accept(change);
            }
            // Warnings from live watching (e.g. the journal became unreadable)
            // show at once, not only after the next change check.
            self.sync_source_warnings();
            if self.check_now.swap(false, Ordering::Relaxed) {
                let all: Vec<_> = roots.clone().map(|r| (r, Check::FullAgain)).collect();
                self.check(&all);
            } else if self.due_asked.is_none_or(|at| at.elapsed() >= DUE_EVERY) {
                self.due_asked = Some(Instant::now());
                let due: Vec<_> = roots
                    .clone()
                    .filter(|root| self.full_due(*root))
                    .map(|root| {
                        // One going on is for something else by now.
                        let going = self.passes.contains_key(&root);
                        (root, if going { Check::FullAgain } else { Check::Full })
                    })
                    .collect();
                if !due.is_empty() {
                    self.check(&due);
                }
                self.look_again();
                self.try_again();
            }
            let busy = !self.live.is_empty() || !self.folders.is_empty();
            if busy && !(self.setup.gate)() {
                self.update(|s| s.state = "paused".into());
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            if let Some((root, path)) = self.next() {
                if self.batch.is_none() {
                    let s = self.status.lock().unwrap();
                    self.batch = Some((
                        Instant::now(),
                        [
                            s.checked,
                            s.thumbnails,
                            s.keywords,
                            s.first_views,
                            s.first_views_there,
                        ],
                    ));
                    self.batch_roots.clear();
                }
                self.batch_roots.insert(root);
                let at = &self.setup.folders[root].path;
                self.update(|s| {
                    s.state = "working".into();
                    if s.at.as_ref() != Some(at) {
                        s.at = Some(at.clone());
                    }
                });
                let started = Instant::now();
                // A malformed file must not end the watcher (decoders and
                // metadata readers can panic): it counts as unreadable.
                let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    self.process(root, &path)
                }));
                match outcome {
                    Ok(true) => std::thread::sleep(crate::pregen::rest_at(
                        started.elapsed(),
                        self.setup.settings.watch_pace,
                    )),
                    Ok(false) => {}
                    Err(_) => {
                        let warning = format!("Could not process {}", path.display());
                        self.note_result(root, &path, true);
                        self.update(|s| {
                            if s.warnings.len() < 20 && !s.warnings.contains(&warning) {
                                s.warnings.push(warning);
                            }
                        });
                    }
                }
                let progress = self.batch_progress();
                self.update(|s| s.batch = progress);
                self.flush(false);
                continue;
            }
            if let Some(done) = self.batch_progress() {
                self.batch = None;
                self.update(|s| {
                    s.batch = None;
                    s.last_batch = Some(done);
                });
            }
            self.flush(true);
            self.settle_loose();
            // Those looked at again without a new fault are in order.
            self.missed.retain(|_, m| m.next.is_some());
            self.end_passes();
            self.source.idle(&self.state);
            self.update(|s| s.state = "watching".into());
            self.source.wait(Duration::from_millis(500));
        }
        self.flush(true);
        self.settle_loose();
        // Images whose turn did not come: their folders at the next start (one
        // changed in place does not change its folder).
        let mut left = self.source.unsettled();
        left.extend(self.live.drain(..));
        let left: HashSet<_> = (left.iter())
            .filter_map(|(root, path)| Some((*root, path.parent()?)))
            .collect();
        for (root, dir) in left {
            let _ = self.state.forget_folder(&self.setup.folders[root], dir);
        }
        // Images still to be tried again: their folders at the next start.
        for again in std::mem::take(&mut self.again) {
            if let Some(dir) = again.path.parent() {
                let folder = &self.setup.folders[again.root];
                let _ = self.state.forget_folder(folder, dir);
                self.source.missed(again.root, &self.state);
            }
        }
        self.update(|s| s.state = "stopped".into());
    }
}

/// `shown` keeps its other warnings; of the source's, those in `now`.
fn merge_source_warnings(shown: &mut Vec<String>, old: &[String], now: &[String]) {
    shown.retain(|w| !old.contains(w) || now.contains(w));
    for w in now {
        if !shown.contains(w) {
            shown.push(w.clone());
        }
    }
}
/// The change journal is used when the setting allows it and the USN
/// service is running (a stopped service: folders are listed, and Settings
/// says the service is not running).
pub fn journal_wanted(settings: &Settings) -> bool {
    settings.watch_use_journal && crate::usn::state() == crate::usn::State::Running
}
/// The change source for the settings: the journal with the folder-time
/// source as its fallback, or the folder-time source alone.
pub fn source_for(
    folders: &[WatchedFolder],
    settings: &Settings,
) -> (Box<dyn ChangeSource>, Vec<String>) {
    if journal_wanted(settings) {
        let source = journal::HybridSource::new(folders, Box::new(journal::PipeJournal));
        let warnings = source.warnings.clone();
        (Box::new(source), warnings)
    } else {
        let source = source::DirectorySource::new(folders);
        let warnings = source.warnings.clone();
        (Box::new(source), warnings)
    }
}
/// A running engine thread.
pub struct Handle {
    pub folders: Vec<WatchedFolder>,
    pub pace: crate::model::WatchPace,
    /// Started with the change-journal source.
    pub journal: bool,
    /// Prepares first views as well as thumbnails: the folders they are made
    /// in (`Settings::first_view_scope_key`).
    pub first_views: Option<u64>,
    /// The longer side thumbnails are made at.
    pub thumbnail_side: u32,
    /// The images made are colour-managed.
    pub colour: bool,
    pub status: Arc<Mutex<Status>>,
    stop: Arc<AtomicBool>,
    check_now: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}
impl Handle {
    pub fn start(setup: Setup, source: Box<dyn ChangeSource>) -> Result<Self> {
        Self::start_with(setup, move |_| (source, vec![]))
    }
    /// `source` (and its warnings) is made on the engine's thread: watching a
    /// folder asks its drive, which may be asleep or away.
    pub fn start_with(
        setup: Setup,
        source: impl FnOnce(&Setup) -> (Box<dyn ChangeSource>, Vec<String>) + Send + 'static,
    ) -> Result<Self> {
        let status = Arc::new(Mutex::new(Status::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let check_now = Arc::new(AtomicBool::new(false));
        let folders = setup.folders.clone();
        let pace = setup.settings.watch_pace;
        let journal = journal_wanted(&setup.settings);
        let thumbnail_side = setup.settings.thumbnail_side();
        let colour = setup.settings.colour_manage;
        let first_views = setup
            .proxies
            .is_some()
            .then(|| setup.settings.first_view_scope_key());
        let mut engine = Engine::new(
            setup,
            Box::new(source::DirectorySource::new(&[])),
            status.clone(),
            stop.clone(),
            check_now.clone(),
        )?;
        let thread = std::thread::Builder::new()
            .name("folder watcher".into())
            .spawn(move || {
                if !cfg!(test) {
                    crate::sysinfo::enter_background_mode();
                }
                crate::disk::set_background_reader();
                let (source, warnings) = source(&engine.setup);
                engine.source = source;
                let mut status = engine.status.lock().unwrap_or_else(|e| e.into_inner());
                status.warnings.extend(warnings);
                drop(status);
                engine.run()
            })?;
        Ok(Self {
            folders,
            pace,
            journal,
            first_views,
            thumbnail_side,
            colour,
            status,
            stop,
            check_now,
            thread: Some(thread),
        })
    }
    pub fn status(&self) -> Status {
        self.status
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    pub fn check_now(&self) {
        self.check_now.store(true, Ordering::Relaxed);
    }
    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }
    /// Stops the engine and waits for it (it finishes the current image).
    pub fn stop(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
impl Drop for Handle {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_warning_the_source_drops_leaves_the_status() {
        let lost = "Live changes from the change journal unavailable (x)".to_string();
        let other = "Keyword index unavailable: y".to_string();
        let mut shown = vec![other.clone()];
        merge_source_warnings(&mut shown, &[], std::slice::from_ref(&lost));
        assert_eq!(shown, vec![other.clone(), lost.clone()]);
        // The journal answers again: only the source's warning goes.
        merge_source_warnings(&mut shown, std::slice::from_ref(&lost), &[]);
        assert_eq!(shown, vec![other]);
    }
    use source::DirectorySource;

    fn jpeg(path: &Path, shade: u8) {
        let image = image::RgbImage::from_pixel(64, 48, image::Rgb([shade, 90, 160]));
        image.save(path).unwrap();
    }
    fn wait_for(
        status: &Arc<Mutex<Status>>,
        what: &str,
        until: impl Fn(&Status) -> bool,
    ) -> Status {
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let s = status.lock().unwrap().clone();
            if until(&s) {
                return s;
            }
            assert!(Instant::now() < deadline, "{what}: {s:?}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    fn setup(tmp: &Path, folders: Vec<WatchedFolder>, cache: Arc<ThumbnailCache>) -> Setup {
        Setup {
            folders,
            settings: Settings::default(),
            cache,
            proxies: None,
            keyword_db: Some(tmp.join("data/keyword-index.sqlite3")),
            state_db: tmp.join("data/watch-state.sqlite3"),
            owner: "test",
            gate: Arc::new(|| true),
            stop_requested: Arc::new(|| false),
        }
    }

    #[test]
    fn engine_fills_caches_skips_done_work_and_follows_new_files() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        std::fs::create_dir_all(root.join("sub")).unwrap();
        for i in 0..3 {
            jpeg(&root.join(format!("{i}.jpg")), i * 40);
        }
        jpeg(&root.join("sub/deep.jpg"), 200);
        let folders = vec![WatchedFolder {
            path: root.clone(),
            subfolders: true,
            ..Default::default()
        }];
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let handle = Handle::start(
            setup(tmp.path(), folders.clone(), cache.clone()),
            Box::new(DirectorySource::with_settle(
                &folders,
                Duration::from_millis(200),
            )),
        )
        .unwrap();
        let s = wait_for(&handle.status, "first pass", |s| {
            s.state == "watching" && s.thumbnails == 4
        });
        assert_eq!((s.keywords, s.failed), (4, 0));
        // (Windows can tell of images just made once more: looked at again.)
        assert!(s.checked >= 4, "{s:?}");
        if s.checked == 4 {
            let batch = s.last_batch.unwrap();
            assert_eq!((batch.images, batch.thumbnails, batch.keywords), (4, 4, 4));
            assert_eq!(batch.folders, 1);
        }
        assert!(s.batch.is_none());
        assert_eq!(s.last_check.unwrap().changed, 2);
        // Keyword rows are under the watched folder, as the viewer opens it.
        let index = KeywordIndex::open(&tmp.path().join("data/keyword-index.sqlite3")).unwrap();
        assert_eq!(index.load(&root, true).unwrap().len(), 4);
        // A new image is picked up live.
        jpeg(&root.join("new.jpg"), 10);
        let s = wait_for(&handle.status, "live file", |s| {
            s.thumbnails == 5 && s.keywords == 5
        });
        assert!(s.noticed >= 1);
        handle.stop();
        cache.flush();
        // A restart lists only the folder that got the live file (`sub` is
        // skipped) and reads nothing again.
        let handle = Handle::start(
            setup(tmp.path(), folders.clone(), cache.clone()),
            Box::new(DirectorySource::with_settle(
                &folders,
                Duration::from_millis(200),
            )),
        )
        .unwrap();
        let s = wait_for(&handle.status, "restart", |s| s.state == "watching");
        assert_eq!((s.thumbnails, s.keywords), (0, 0));
        let check = s.last_check.unwrap();
        assert!(!check.deep);
        assert_eq!((check.folders, check.changed), (2, 1));
        handle.stop();
        // Added while nobody watched: found by the catch-up.
        std::thread::sleep(Duration::from_millis(30));
        jpeg(&root.join("sub/offline.jpg"), 99);
        let handle = Handle::start(
            setup(tmp.path(), folders.clone(), cache.clone()),
            Box::new(DirectorySource::with_settle(
                &folders,
                Duration::from_millis(200),
            )),
        )
        .unwrap();
        let s = wait_for(&handle.status, "offline file", |s| {
            s.state == "watching" && s.thumbnails == 1
        });
        assert_eq!(s.last_check.unwrap().changed, 1);
        // Check now lists everything but makes nothing that exists; the
        // listing shows every keyword row current (no check of their own).
        handle.check_now();
        let s = wait_for(&handle.status, "full check", |s| {
            s.last_check.is_some_and(|c| c.deep) && s.state == "watching"
        });
        assert_eq!((s.thumbnails, s.keywords), (1, 1));
        assert!(s.current_from_listing >= 5, "{s:?}");
        handle.stop();
    }

    fn folders_at(root: &Path) -> Vec<WatchedFolder> {
        vec![WatchedFolder {
            path: root.to_path_buf(),
            subfolders: true,
            ..Default::default()
        }]
    }
    fn start(tmp: &Path, folders: &[WatchedFolder], cache: &Arc<ThumbnailCache>) -> Handle {
        Handle::start(
            setup(tmp, folders.to_vec(), cache.clone()),
            Box::new(DirectorySource::with_settle(
                folders,
                Duration::from_millis(100),
            )),
        )
        .unwrap()
    }
    #[test]
    fn a_folder_that_was_away_is_checked_and_watched_when_it_comes() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("drive/photos");
        let folders = folders_at(&root);
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let handle = start(tmp.path(), &folders, &cache);
        let s = wait_for(&handle.status, "away", |s| s.state == "watching");
        assert!(
            s.warnings.iter().any(|w| w.contains("is not available")),
            "{s:?}"
        );
        // The drive is plugged in.
        let aside = tmp.path().join("aside/photos");
        std::fs::create_dir_all(&aside).unwrap();
        jpeg(&aside.join("a.jpg"), 1);
        std::fs::rename(tmp.path().join("aside"), tmp.path().join("drive")).unwrap();
        let s = wait_for(&handle.status, "back", |s| {
            s.state == "watching" && s.thumbnails == 1
        });
        assert!(
            !s.warnings.iter().any(|w| w.contains("not available")),
            "{s:?}"
        );
        // Its live changes too.
        jpeg(&root.join("b.jpg"), 2);
        wait_for(&handle.status, "live", |s| s.thumbnails == 2);
        handle.stop();
    }
    /// Another program can remove a watched folder and make it anew at once.
    #[test]
    fn a_watched_folder_made_anew_is_watched() {
        if crate::model::under_wine() {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        std::fs::create_dir(&root).unwrap();
        jpeg(&root.join("a.jpg"), 1);
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let handle = start(tmp.path(), &folders_at(&root), &cache);
        wait_for(&handle.status, "first pass", |s| {
            s.state == "watching" && s.thumbnails == 1
        });
        crate::folder::tests::make_anew(&root);
        jpeg(&root.join("b.jpg"), 2);
        wait_for(&handle.status, "made anew", |s| s.thumbnails == 2);
        std::thread::sleep(Duration::from_millis(600));
        jpeg(&root.join("c.jpg"), 3);
        let s = wait_for(&handle.status, "live", |s| s.thumbnails == 3);
        assert_eq!(s.warnings, [""; 0]);
        handle.stop();
    }
    /// A folder that comes with a name like an image's.
    #[test]
    fn the_images_of_a_folder_named_like_an_image_are_found() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        let away = tmp.path().join("away");
        for folder in [&root, &away] {
            std::fs::create_dir(folder).unwrap();
        }
        jpeg(&root.join("a.jpg"), 1);
        jpeg(&away.join("b.jpg"), 2);
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let handle = start(tmp.path(), &folders_at(&root), &cache);
        wait_for(&handle.status, "first pass", |s| {
            s.state == "watching" && s.thumbnails == 1
        });
        std::fs::rename(&away, root.join("album.jpg")).unwrap();
        let s = wait_for(&handle.status, "folder", |s| s.thumbnails == 2);
        assert_eq!(s.failed, 0);
        // Its own images are watched from now on.
        jpeg(&root.join("album.jpg/c.jpg"), 3);
        wait_for(&handle.status, "in the folder", |s| s.thumbnails == 3);
        handle.stop();
    }
    /// NoirView's own save goes by a staging file: only the image itself is
    /// looked at, not all of its folder.
    #[test]
    fn a_keyword_save_does_not_have_the_folder_listed_again() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        std::fs::create_dir(&root).unwrap();
        for i in 0..4 {
            jpeg(&root.join(format!("{i}.jpg")), i * 40);
        }
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let handle = start(tmp.path(), &folders_at(&root), &cache);
        wait_for(&handle.status, "first pass", |s| {
            s.state == "watching" && s.keywords == 4
        });
        // (Images just made may be told of once more.)
        std::thread::sleep(Duration::from_millis(400));
        let before = wait_for(&handle.status, "quiet", |s| s.state == "watching");
        let words = std::collections::BTreeSet::from(["sky".to_string()]);
        crate::metadata::write(&root.join("1.jpg"), &words).unwrap();
        wait_for(&handle.status, "the save", |s| s.keywords == 5);
        std::thread::sleep(Duration::from_millis(400));
        let s = wait_for(&handle.status, "quiet again", |s| s.state == "watching");
        assert_eq!(s.current_from_listing, before.current_from_listing, "{s:?}");
        assert_eq!(s.keywords, 5);
        assert!(s.checked <= before.checked + 2, "{s:?}");
        handle.stop();
    }
    #[test]
    fn an_emptied_cache_is_filled_again() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..3 {
            jpeg(&root.join(format!("{i}.jpg")), i * 40);
        }
        let folders = folders_at(&root);
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let handle = start(tmp.path(), &folders, &cache);
        wait_for(&handle.status, "first pass", |s| {
            s.state == "watching" && s.thumbnails == 3
        });
        cache.clear().unwrap();
        wait_for(&handle.status, "again", |s| {
            s.state == "watching" && s.thumbnails == 6
        });
        handle.stop();
        // Emptied while nothing watched: seen at the next start.
        cache.clear().unwrap();
        let handle = start(tmp.path(), &folders, &cache);
        let s = wait_for(&handle.status, "after a start", |s| {
            s.state == "watching" && s.thumbnails == 3
        });
        assert!(s.last_check.unwrap().deep);
        handle.stop();
        // Nothing changed: no full pass at the start after that.
        let handle = start(tmp.path(), &folders, &cache);
        let s = wait_for(&handle.status, "quiet start", |s| s.state == "watching");
        assert!(!s.last_check.unwrap().deep);
        assert_eq!((s.checked, s.thumbnails), (0, 0));
        handle.stop();
    }
    #[test]
    fn images_without_room_are_made_once_there_is_some() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        std::fs::create_dir_all(&root).unwrap();
        for i in 0..4 {
            jpeg(&root.join(format!("{i}.jpg")), i * 40);
        }
        let folders = folders_at(&root);
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let share = |budget| {
            let mut pool = crate::thumbnail_cache::Pool::new(&root, true, 64, false);
            pool.budget = budget;
            cache.set_pools(vec![pool]);
        };
        share(1500);
        let handle = start(tmp.path(), &folders, &cache);
        let s = wait_for(&handle.status, "a full share", |s| {
            s.state == "watching" && s.checked >= 4
        });
        // Only those stored count as made.
        let kept = cache.pool_usage(&root).1;
        assert!(kept < 4 && s.thumbnails == kept, "{kept} {s:?}");
        share(1 << 20);
        wait_for(&handle.status, "room", |s| {
            s.state == "watching" && s.thumbnails == 4
        });
        assert_eq!(cache.pool_usage(&root).1, 4);
        handle.stop();
    }
    #[test]
    fn an_image_that_could_not_be_read_is_tried_again() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        std::fs::create_dir_all(&root).unwrap();
        let path = root.join("a.jpg");
        std::fs::write(&path, b"held by another program").unwrap();
        let folders = folders_at(&root);
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        // No live notifications: only the watcher's own retry finds it.
        let handle = Handle::start(
            setup(tmp.path(), folders.clone(), cache.clone()),
            Box::new(DirectorySource::new(&[])),
        )
        .unwrap();
        wait_for(&handle.status, "unreadable", |s| {
            s.state == "watching" && s.failed == 1
        });
        jpeg(&path, 7);
        let s = wait_for(&handle.status, "readable", |s| s.thumbnails == 1);
        assert_eq!(s.failed, 0);
        handle.stop();
    }
    #[test]
    fn new_images_get_first_views_even_when_the_thumbnail_cache_is_full() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        std::fs::create_dir_all(&root).unwrap();
        let large = |path: &Path, shade: u8| {
            image::RgbImage::from_pixel(900, 600, image::Rgb([shade, 90, 160]))
                .save(path)
                .unwrap();
        };
        large(&root.join("a.png"), 1);
        jpeg(&root.join("small.jpg"), 2);
        let folders = vec![WatchedFolder {
            path: root.clone(),
            subfolders: true,
            ..Default::default()
        }];
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let proxies = Arc::new(ThumbnailCache::new(Some(tmp.path().join("proxies")), 64));
        let mut setup = setup(tmp.path(), folders.clone(), cache.clone());
        setup.settings.loading_mode = crate::model::LoadingMode::Aggressive;
        setup.settings.first_views_for_all = true;
        setup.proxies = Some(proxies.clone());
        let handle = Handle::start(
            setup,
            Box::new(DirectorySource::with_settle(
                &folders,
                Duration::from_millis(200),
            )),
        )
        .unwrap();
        let s = wait_for(&handle.status, "first pass", |s| {
            s.state == "watching" && s.thumbnails == 2
        });
        // The small image needs none.
        assert_eq!(s.first_views, 1);
        // The first views deleted: they are made again, and only they count.
        proxies.clear().unwrap();
        let s = wait_for(&handle.status, "first views again", |s| {
            s.state == "watching" && s.first_views == 2
        });
        assert_eq!(s.thumbnails, 2);
        assert_eq!(s.at.as_ref(), Some(&root));
        // The thumbnail cache counts as full from now on; first views go on.
        cache.core_budget_for_test(1);
        large(&root.join("new.png"), 3);
        let s = wait_for(&handle.status, "live file", |s| s.first_views == 3);
        assert!(s.cache_full || s.thumbnails == 3);
        handle.stop();
        proxies.flush();
        let token = proxies.token(&root.join("new.png"), crate::thumbnail_cache::Kind::Proxy);
        assert!(proxies.contains(&token.unwrap()));
    }

    #[test]
    fn a_batch_tells_what_was_there_already() {
        let mut batch = Batch {
            images: 1077,
            folders: 3,
            first_views: 15,
            first_views_there: 4,
            secs: 4,
            ..Default::default()
        };
        assert_eq!(
            batch.describe(),
            "1077 image(s) checked in 3 watched folder(s), 0 thumbnails made, 15 first views made (4 already there), 0 keywords read in 4 s"
        );
        batch.first_views_there = 0;
        assert!(batch
            .describe()
            .contains(", 15 first views made, 0 keywords"));
        batch.first_views = 0;
        assert!(!batch.describe().contains("first views"));
        // Written by an earlier version: without the new figures.
        let old: Batch = serde_json::from_str(r#"{"images":2,"thumbnails":1}"#).unwrap();
        assert!(old.describe().starts_with("2 image(s) checked, 1 thumb"));
    }

    #[test]
    fn an_image_changed_just_before_the_end_is_looked_at_by_the_next_start() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        std::fs::create_dir(&root).unwrap();
        jpeg(&root.join("a.jpg"), 1);
        let folders = folders_at(&root);
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let start = |settle| {
            let source = DirectorySource::with_settle(&folders, Duration::from_millis(settle));
            let setup = setup(tmp.path(), folders.clone(), cache.clone());
            Handle::start(setup, Box::new(source)).unwrap()
        };
        let handle = start(60_000);
        wait_for(&handle.status, "first pass", |s| {
            s.state == "watching" && s.thumbnails == 1
        });
        jpeg(&root.join("a.jpg"), 200);
        // (The notice comes on another thread.)
        std::thread::sleep(Duration::from_millis(300));
        handle.stop();
        let handle = start(60);
        wait_for(&handle.status, "next start", |s| s.thumbnails == 1);
        handle.stop();
    }
    /// A drive goes away between an image's change and its turn.
    #[test]
    fn an_image_changed_just_before_its_folder_went_away_is_looked_at_later() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("photos");
        std::fs::create_dir(&root).unwrap();
        jpeg(&root.join("a.jpg"), 1);
        let folders = folders_at(&root);
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let open = Arc::new(AtomicBool::new(true));
        let gate = open.clone();
        let mut s = setup(tmp.path(), folders.clone(), cache);
        s.gate = Arc::new(move || gate.load(Ordering::Relaxed));
        let source = DirectorySource::with_settle(&folders, Duration::from_millis(60));
        let handle = Handle::start(s, Box::new(source)).unwrap();
        wait_for(&handle.status, "first pass", |s| {
            s.state == "watching" && s.thumbnails == 1
        });
        open.store(false, Ordering::Relaxed);
        // In place: the folder itself does not tell of it.
        jpeg(&root.join("a.jpg"), 200);
        wait_for(&handle.status, "noticed", |s| s.state == "paused");
        std::fs::rename(&root, tmp.path().join("away")).unwrap();
        open.store(true, Ordering::Relaxed);
        wait_for(&handle.status, "away", |s| s.state == "watching");
        std::fs::rename(tmp.path().join("away"), &root).unwrap();
        wait_for(&handle.status, "back", |s| s.thumbnails == 2);
        handle.stop();
    }
    #[test]
    fn a_closed_gate_pauses_the_work_and_stop_ends_it() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("p");
        std::fs::create_dir_all(&root).unwrap();
        jpeg(&root.join("a.jpg"), 1);
        let folders = vec![WatchedFolder {
            path: root,
            subfolders: false,
            ..Default::default()
        }];
        let cache = Arc::new(ThumbnailCache::new(Some(tmp.path().join("thumbs")), 64));
        let open = Arc::new(AtomicBool::new(false));
        let gate = open.clone();
        let mut s = setup(tmp.path(), folders.clone(), cache);
        s.gate = Arc::new(move || gate.load(Ordering::Relaxed));
        let handle = Handle::start(s, Box::new(DirectorySource::new(&folders))).unwrap();
        wait_for(&handle.status, "paused", |s| s.state == "paused");
        assert_eq!(handle.status().thumbnails, 0);
        open.store(true, Ordering::Relaxed);
        wait_for(&handle.status, "resumed", |s| s.thumbnails == 1);
        handle.stop();
    }
}
